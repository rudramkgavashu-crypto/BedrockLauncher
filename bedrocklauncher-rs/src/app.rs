//! The application runtime: settings, profiles, catalogues and the launch pipeline.
//!
//! This is the Rust counterpart of `MainDataModel` + the WPF `MainViewModel`: one object that
//! owns the state the UI binds to, plus the operations (launch, install, refresh) that UI actions
//! invoke. It is deliberately UI-agnostic so the same pipeline drives the CLI and the window.

use std::path::PathBuf;

use crate::config::{LauncherPaths, Settings};
use crate::error::{Error, Result};
use crate::launcher::package::PackageManager;
use crate::launcher::versions::{RefreshReport, VersionService};
use crate::model::installation::launch_error_message;
use crate::model::{Installation, PackageType, ProfileStore, Version, VersionType};
use crate::net::http::Transport;
use crate::net::RemoteCache;
use crate::system::process::CommandRunner;
use crate::system::windows::{self, supports_editor, PackageDeployer};
use crate::util::{fs, Timestamp};

/// Outcome of a successful launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchReport {
    pub profile_uuid: String,
    pub profile_name: String,
    pub installation_uuid: String,
    pub installation_name: String,
    pub version: Version,
    pub editor: bool,
    pub uri: String,
    pub registered: bool,
    pub message: String,
}

/// The launcher state used by both front ends.
#[allow(missing_debug_implementations)] // holds trait objects (runner, transport)
pub struct App<'a> {
    paths: LauncherPaths,
    settings: Settings,
    profiles: ProfileStore,
    versions: VersionService,
    runner: &'a dyn CommandRunner,
    transport: Option<&'a dyn Transport>,
    cache: RemoteCache,
}

impl<'a> App<'a> {
    /// Builds an app around already-resolved components (used by the CLI and the tests).
    pub fn new(
        paths: LauncherPaths,
        settings: Settings,
        profiles: ProfileStore,
        versions: VersionService,
        runner: &'a dyn CommandRunner,
        transport: Option<&'a dyn Transport>,
    ) -> App<'a> {
        let cache = RemoteCache::new(paths.data_root().join("cache"));
        App {
            paths,
            settings,
            profiles,
            versions,
            runner,
            transport,
            cache,
        }
    }

    /// Loads settings, profiles and catalogues from disk and prepares the folders.
    ///
    /// The profile/installation selected last time is restored from `settings.json`; a stale
    /// selection falls back to the first profile and its first installation.
    pub fn load(
        executable_dir: impl Into<PathBuf>,
        runner: &'a dyn CommandRunner,
        transport: Option<&'a dyn Transport>,
    ) -> Result<App<'a>> {
        let executable_dir = executable_dir.into();
        // A portable copy keeps `settings.json` in `<exe>/data`; that has to win, otherwise a
        // portable launcher would read the per-user settings and immediately leave portable mode.
        let portable_probe = LauncherPaths::new(&executable_dir, true, "", None);
        let probe = LauncherPaths::new(
            &executable_dir,
            false,
            "",
            LauncherPaths::appdata_directory(),
        );
        let settings = match Settings::load(&portable_probe.settings_file()) {
            Ok(settings) if portable_probe.settings_file().exists() => settings,
            _ => Settings::load(&probe.settings_file())?,
        };

        let paths = LauncherPaths::new(
            &executable_dir,
            settings.portable_mode,
            &settings.fixed_directory,
            LauncherPaths::appdata_directory(),
        );
        paths.prepare()?;

        let profiles = ProfileStore::load_with_selection(
            &paths.profiles_file(),
            Some(settings.current_profile_uuid.as_str()),
            Some(settings.current_installation_uuid.as_str()),
        )?;
        let mut versions = VersionService::new(paths.clone());
        versions.load()?;

        let mut app = App::new(paths, settings, profiles, versions, runner, transport);
        app.repair_selection();
        Ok(app)
    }

    pub fn paths(&self) -> &LauncherPaths {
        &self.paths
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn settings_mut(&mut self) -> &mut Settings {
        &mut self.settings
    }

    pub fn profiles(&self) -> &ProfileStore {
        &self.profiles
    }

    pub fn profiles_mut(&mut self) -> &mut ProfileStore {
        &mut self.profiles
    }

    pub fn versions(&self) -> &VersionService {
        &self.versions
    }

    pub fn versions_mut(&mut self) -> &mut VersionService {
        &mut self.versions
    }

    pub fn cache(&self) -> &RemoteCache {
        &self.cache
    }

    pub fn package_manager(&self) -> PackageManager<'a> {
        PackageManager::new(self.paths.clone(), self.runner)
    }

    pub fn deployer(&self) -> PackageDeployer<'a> {
        PackageDeployer::new(self.runner)
    }

    /// Saves settings and profiles.
    pub fn save(&self) -> Result<()> {
        self.settings.save(&self.paths.settings_file())?;
        self.profiles.save(&self.paths.profiles_file())?;
        Ok(())
    }

    /// Saves the state including the current selection, which lives in `settings.json`.
    pub fn save_with_selection(&mut self) -> Result<()> {
        self.repair_selection();
        self.save()
    }

    /// Public wrapper around the selection repair, for front ends that load state themselves.
    pub fn repair_selection_public(&mut self) {
        self.repair_selection();
    }

    /// Keeps the settings pointing at an existing profile/installation.
    fn repair_selection(&mut self) {
        let mut changed = false;
        if let Some(profile) = self.profiles.current_profile.clone() {
            if self.settings.current_profile_uuid != profile {
                self.settings.current_profile_uuid = profile;
                self.settings.is_first_launch = false;
                changed = true;
            }
        }
        if let Some(installation) = self.profiles.current_installation.clone() {
            if self.settings.current_installation_uuid != installation {
                self.settings.current_installation_uuid = installation;
                self.settings.is_first_launch = false;
                changed = true;
            }
        }
        if changed {
            let _ = self.settings.save(&self.paths.settings_file());
        }
    }

    /// True when the welcome screen should be shown.
    pub fn is_first_launch(&self) -> bool {
        self.settings.is_first_launch(self.profiles.len())
    }

    /// Creates the first profile on a fresh installation.
    ///
    /// Also refreshes the ranking of the synthetic installations, which depend on what the
    /// catalogues contain right now.
    pub fn ensure_first_profile(&mut self) -> Result<()> {
        let mut changed = false;
        if self.profiles.is_empty() {
            let uuid = self.profiles.add_profile("Main", None, None)?;
            self.profiles.switch_profile(&uuid)?;
            changed = true;
        }
        if self.profiles.validate() {
            changed = true;
        }
        self.repair_selection();
        if changed {
            self.save()?;
        }
        Ok(())
    }

    /// All installations of the current profile with their resolved versions, honouring the
    /// channel/package filters in the settings.
    pub fn visitable_installations(&self) -> Vec<(Installation, Option<Version>)> {
        let profile_uuid = match &self.profiles.current_profile {
            Some(uuid) => uuid.clone(),
            None => return Vec::new(),
        };
        let catalog = self.versions.versions();
        self.profiles
            .installations_of(&profile_uuid, &catalog)
            .into_iter()
            .filter(|(_, version)| match version {
                // Installations whose version is not in the catalogue yet stay visible so the user
                // can delete them; otherwise the channel/package filters apply, synthetic entries
                // included ("Latest Preview" disappears with the previews).
                Some(version) => self.settings.shows(version),
                None => true,
            })
            .collect()
    }

    /// Which version an installation would launch right now.
    pub fn installation_version(&self, installation: &Installation) -> Option<Version> {
        installation.resolve(&self.versions.versions()).cloned()
    }

    /// Whether an installation's game files are present.
    pub fn is_installed(&self, profile_uuid: &str, installation: &Installation) -> bool {
        let profile = match self.profiles.profile(profile_uuid) {
            Some(profile) => profile,
            None => return false,
        };
        let version = match self.installation_version(installation) {
            Some(version) => version,
            None => return false,
        };
        let directory =
            installation.game_directory(&self.paths.profile_directory(&profile.directory()));
        crate::model::has_playable_files(&directory, &version)
    }

    /// Launches an installation of the current profile.
    ///
    /// Steps, each of which can fail with a message the caller shows:
    /// 1. resolve the installation and the version it points at,
    /// 2. make sure the game files exist,
    /// 3. for UWP builds, register the loose package with Windows,
    /// 4. activate the game (or Creator Tools) through its protocol handler,
    /// 5. record the play time and persist the selection.
    pub fn launch_current(&mut self, editor: bool) -> Result<LaunchReport> {
        let profile_uuid = self
            .profiles
            .current_profile
            .clone()
            .ok_or_else(|| Error::state("no profile is selected"))?;
        let installation_uuid = self
            .profiles
            .current_installation
            .clone()
            .ok_or_else(|| Error::state("no installation is selected"))?;
        self.launch(&profile_uuid, &installation_uuid, editor)
    }

    /// Launches a specific installation.
    pub fn launch(
        &mut self,
        profile_uuid: &str,
        installation_uuid: &str,
        editor: bool,
    ) -> Result<LaunchReport> {
        let profile = self
            .profiles
            .profile(profile_uuid)
            .ok_or_else(|| Error::not_found("that profile does not exist"))?
            .clone();
        let installation = profile
            .get(installation_uuid)
            .ok_or_else(|| Error::not_found("that installation does not exist"))?
            .clone();

        let version = installation
            .resolve(&self.versions.versions())
            .ok_or_else(|| {
                Error::state(format!(
                    "the version of '{}' is not in the catalogue yet; refresh the version list",
                    installation.display_label()
                ))
            })?
            .clone();

        if editor && !supports_editor(&version) {
            return Err(Error::state(format!(
                "Minecraft {} is older than the first Creator Tools release",
                version.name
            )));
        }

        let profile_directory = self.paths.profile_directory(&profile.directory());
        let game_directory = installation.game_directory(&profile_directory);
        if !crate::model::has_playable_files(&game_directory, &version) {
            return Err(Error::state(format!(
                "'{}' is not installed yet; install Minecraft {} first",
                installation.display_label(),
                version.name
            )));
        }

        let deployer = self.deployer();
        let mut registered = false;
        if version.package_type == PackageType::Uwp {
            // A loose package must be registered before the protocol handler can start it.
            match deployer.register_loose_package(&game_directory) {
                Ok(()) => registered = true,
                Err(error) => crate::log::warn(format!(
                    "could not register the loose package ({error}); trying the protocol anyway"
                )),
            }
        }

        let uri = if editor {
            windows::editor_uri(version.version_type)
        } else {
            windows::launch_uri(version.version_type)
        };

        if let Err(error) = deployer.activate_uri(&uri) {
            return Err(Error::process(format!("could not start {uri}: {error}")));
        }

        if let Some(target) = self.profiles.profile_mut(profile_uuid) {
            target.mark_played(installation_uuid);
        }
        self.profiles.current_profile = Some(profile_uuid.to_owned());
        self.profiles.current_installation = Some(installation_uuid.to_owned());
        self.settings.current_profile_uuid = profile_uuid.to_owned();
        self.settings.current_installation_uuid = installation_uuid.to_owned();
        self.settings.is_first_launch = false;
        self.profiles.save(&self.paths.profiles_file())?;
        self.settings.save(&self.paths.settings_file())?;

        Ok(LaunchReport {
            profile_uuid: profile_uuid.to_owned(),
            profile_name: profile.name.clone(),
            installation_uuid: installation_uuid.to_owned(),
            installation_name: installation.display_label(),
            editor,
            uri,
            registered,
            message: windows::launch_summary(&version, editor),
            version,
        })
    }

    /// Refreshes the GDK catalogue from its remote source.
    pub fn refresh_versions(&mut self) -> Result<RefreshReport> {
        let transport = self
            .transport
            .ok_or_else(|| Error::network("this session has no network transport"))?;
        let mut report = self.versions.refresh_gdk_links(
            transport,
            &self.cache,
            crate::launcher::versions::gdk_links_url(),
        )?;

        // The Store list is a bonus: an outage there must not lose the GDK refresh.
        if self.settings.fetch_versions_from_store {
            match self.refresh_store_catalog(transport) {
                Ok(added) => report.store_added = added,
                Err(error) => {
                    crate::log::warn(format!(
                        "the Store catalogue could not be refreshed: {error}"
                    ));
                    report.warnings.push(error.to_string());
                }
            }
        }
        crate::log::info(report.describe());
        Ok(report)
    }

    /// Fetches the Store catalogue and merges the UWP builds it lists.
    fn refresh_store_catalog(&mut self, transport: &dyn Transport) -> Result<usize> {
        let url = crate::net::STORE_CATALOG_URL;
        let (document, _offline) = self.cache.fetch(transport, url)?;
        let json = crate::util::json::Json::parse(&document.body)?;
        let mut added = 0;
        for version_type in [VersionType::Release, VersionType::Preview] {
            let catalog = crate::net::sources::StoreCatalog::parse(&json, version_type);
            added += self.versions.merge_store_discoveries(catalog.entries);
        }
        if added > 0 {
            self.versions.save_store()?;
        }
        Ok(added)
    }

    /// Downloads through the transport into a file, for the CLI.
    pub fn download_url(&self, url: &str, destination: &std::path::Path) -> Result<u64> {
        let transport = self
            .transport
            .ok_or_else(|| Error::network("this session has no network transport"))?;
        let response = transport.fetch(url)?;
        if !response.is_success() {
            return Err(Error::network(format!(
                "{} answered HTTP {}",
                url, response.status
            )));
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        std::fs::write(destination, &response.body).map_err(|error| {
            Error::io(format!("could not write {}", destination.display()), error)
        })?;
        Ok(response.body.len() as u64)
    }

    /// Human readable overview used by `--status` and the window's status bar.
    pub fn status_text(&self) -> String {
        let mut lines = vec![
            format!("Data folder:   {}", self.paths.data_root().display()),
            format!("Settings:      {}", self.paths.settings_file().display()),
            format!(
                "Versions:      {} known ({} GDK)",
                self.versions.versions().len(),
                self.versions
                    .versions()
                    .iter()
                    .filter(|version| version.is_gdk())
                    .count()
            ),
            format!("Profiles:      {}", self.profiles.len()),
        ];
        if let Some(profile) = self.profiles.current() {
            lines.push(format!(
                "Current:       {} ({})",
                profile.name,
                profile.installations.len()
            ));
        }
        if let Some(version) = self.versions.latest(VersionType::Release) {
            lines.push(format!("Latest release: {}", version.display_name()));
        }
        lines.join("\n")
    }

    /// Stamps the settings' "first launch" flag after the welcome flow.
    pub fn complete_welcome(&mut self) -> Result<()> {
        self.settings.is_first_launch = false;
        self.settings.save(&self.paths.settings_file())
    }

    /// Format a launch error for the UI.
    pub fn describe_launch_error(error: &Error) -> String {
        launch_error_message(error)
    }

    /// The last time the current installation was played, if any.
    pub fn last_played(&self) -> Option<Timestamp> {
        self.profiles
            .current_installation()
            .map(|installation| installation.last_played)
    }
}

/// Applies command-line overrides to the settings before the paths are resolved.
pub fn apply_overrides(
    settings: &mut Settings,
    portable: Option<bool>,
    fixed_directory: Option<String>,
) {
    if let Some(portable) = portable {
        settings.portable_mode = portable;
    }
    if let Some(directory) = fixed_directory {
        settings.fixed_directory = directory;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launcher::versions::VersionService;
    use crate::model::catalog::CatalogEntry;
    use crate::model::ProfileStore;
    use crate::net::http::ScriptedTransport;
    use crate::system::process::ProcessOutput;
    use crate::system::ScriptedRunner;
    use std::fs as std_fs;

    fn scratch(name: &str) -> PathBuf {
        let mut root = std::env::temp_dir();
        root.push(format!(
            "bedrocklauncher-app-{}-{}",
            std::process::id(),
            name
        ));
        let _ = std_fs::remove_dir_all(&root);
        std_fs::create_dir_all(&root).unwrap();
        root
    }

    fn built_app<'a>(
        root: &PathBuf,
        runner: &'a ScriptedRunner,
        transport: Option<&'a ScriptedTransport>,
    ) -> App<'a> {
        let paths = LauncherPaths::new(root, true, "", None);
        paths.prepare().unwrap();
        let mut versions = VersionService::new(paths.clone());
        std_fs::write(
            paths.winstore_versions_file(),
            r#"[["1.21.50.1","release-uuid",0,"x64",0],["1.21.60.20","preview-uuid",2,"x64",0]]"#,
        )
        .unwrap();
        versions.load().unwrap();
        App::new(
            paths,
            Settings::default(),
            ProfileStore::new(),
            versions,
            runner,
            transport.map(|transport| transport as &dyn Transport),
        )
    }

    #[test]
    fn fresh_installs_get_a_profile() {
        let root = scratch("first");
        let runner = ScriptedRunner::new();
        let mut app = built_app(&root, &runner, None);
        assert!(app.is_first_launch());
        app.ensure_first_profile().unwrap();
        assert_eq!(app.profiles().len(), 1);
        assert_eq!(app.profiles().current().unwrap().name, "Main");
        assert!(!app.is_first_launch());
        assert_eq!(app.profiles().current().unwrap().installations.len(), 2);
        assert!(app.status_text().contains("Profiles:      1"));
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn launching_requires_installed_files() {
        let root = scratch("missing-files");
        let runner = ScriptedRunner::new();
        let mut app = built_app(&root, &runner, None);
        app.ensure_first_profile().unwrap();
        let error = app.launch_current(false).unwrap_err();
        assert!(error.to_string().contains("is not installed"));
        assert!(!runner.was_called_with("explorer.exe"));
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn launching_activates_the_protocol() {
        let root = scratch("launch");
        let runner = ScriptedRunner::new();
        let mut app = built_app(&root, &runner, None);
        app.ensure_first_profile().unwrap();
        let profile_uuid = app.profiles().current_profile.clone().unwrap();
        let profile = app.profiles().profile(&profile_uuid).unwrap().clone();
        let installation = profile.get("latest_release").unwrap().clone();
        let version = app.installation_version(&installation).unwrap();

        // Create the extracted files the launcher expects.
        let directory =
            installation.game_directory(&app.paths().profile_directory(&profile.directory()));
        std_fs::create_dir_all(&directory).unwrap();
        std_fs::write(directory.join("Minecraft.Windows.exe"), b"exe").unwrap();
        std_fs::write(directory.join("AppxManifest.xml"), b"<Package/>").unwrap();
        assert!(app.is_installed(&profile_uuid, &installation));

        let report = app.launch(&profile_uuid, "latest_release", false).unwrap();
        assert_eq!(report.version.uuid, version.uuid);
        assert_eq!(report.uri, "minecraft:");
        assert!(report.registered);
        assert!(runner.was_called_with("Add-AppxPackage -Register"));
        assert!(runner.was_called_with("minecraft:"));
        assert_eq!(
            app.profiles().current_installation.as_deref(),
            Some("latest_release")
        );
        assert!(app.last_played().is_some());

        // Creator tools uses a different URI.
        let report = app.launch(&profile_uuid, "latest_release", true).unwrap();
        assert_eq!(report.uri, "minecraft://creator/?Editor=true");
        assert!(report.message.contains("Creator Tools"));
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn registration_failures_still_try_the_protocol() {
        let root = scratch("register-warn");
        let runner = ScriptedRunner::new();
        runner.respond(
            "Add-AppxPackage",
            ProcessOutput {
                status: 1,
                stdout: String::new(),
                stderr: "already registered".to_owned(),
            },
        );
        let mut app = built_app(&root, &runner, None);
        app.ensure_first_profile().unwrap();
        let profile_uuid = app.profiles().current_profile.clone().unwrap();
        let profile = app.profiles().profile(&profile_uuid).unwrap().clone();
        let installation = profile.get("latest_release").unwrap().clone();
        let directory =
            installation.game_directory(&app.paths().profile_directory(&profile.directory()));
        std_fs::create_dir_all(&directory).unwrap();
        std_fs::write(directory.join("Minecraft.Windows.exe"), b"exe").unwrap();
        std_fs::write(directory.join("AppxManifest.xml"), b"<Package/>").unwrap();

        let report = app.launch(&profile_uuid, "latest_release", false).unwrap();
        assert!(!report.registered);
        assert!(runner.was_called_with("minecraft:"));
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn editor_is_refused_for_old_versions() {
        let root = scratch("editor-old");
        let runner = ScriptedRunner::new();
        let paths = LauncherPaths::new(&root, true, "", None);
        paths.prepare().unwrap();
        let mut versions = VersionService::new(paths.clone());
        std_fs::write(
            paths.winstore_versions_file(),
            r#"[["1.20.0.1","old-uuid",0,"x64",0]]"#,
        )
        .unwrap();
        versions.load().unwrap();
        let mut app = App::new(
            paths,
            Settings::default(),
            ProfileStore::new(),
            versions,
            &runner,
            None,
        );
        app.ensure_first_profile().unwrap();
        let profile_uuid = app.profiles().current_profile.clone().unwrap();
        let profile = app.profiles().profile(&profile_uuid).unwrap().clone();
        let installation = profile.get("latest_release").unwrap().clone();
        let directory =
            installation.game_directory(&app.paths().profile_directory(&profile.directory()));
        std_fs::create_dir_all(&directory).unwrap();
        std_fs::write(directory.join("Minecraft.Windows.exe"), b"exe").unwrap();
        std_fs::write(directory.join("AppxManifest.xml"), b"<Package/>").unwrap();
        let error = app
            .launch(&profile_uuid, "latest_release", true)
            .unwrap_err();
        assert!(error.to_string().contains("Creator Tools"));
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn launching_unknown_targets_errors() {
        let root = scratch("unknown");
        let runner = ScriptedRunner::new();
        let mut app = built_app(&root, &runner, None);
        app.ensure_first_profile().unwrap();
        assert!(app.launch("missing", "x", false).is_err());
        let profile_uuid = app.profiles().current_profile.clone().unwrap();
        assert!(app.launch(&profile_uuid, "missing", false).is_err());
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn refreshing_needs_a_transport() {
        let root = scratch("refresh");
        let runner = ScriptedRunner::new();
        let mut app = built_app(&root, &runner, None);
        assert!(app.refresh_versions().is_err());

        let transport = ScriptedTransport::new();
        transport.ok(
            crate::launcher::versions::gdk_links_url(),
            r#"{"release":{"1.21.120.4":["http://assets1.xboxlive.com/dlp/x/Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc"]}}"#,
        );
        let mut app = built_app(&root.join("net"), &runner, Some(&transport));
        let report = app.refresh_versions().unwrap();
        assert_eq!(report.added, 1);
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn installations_respect_the_filters() {
        let root = scratch("filters");
        let runner = ScriptedRunner::new();
        let mut app = built_app(&root, &runner, None);
        app.ensure_first_profile().unwrap();
        app.settings_mut().show_previews = false;
        let visible = app.visitable_installations();
        assert!(visible.iter().all(|(_, version)| version
            .as_ref()
            .map(|version| !version.is_preview())
            .unwrap_or(true)));
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn overrides_replace_settings() {
        let mut settings = Settings::default();
        apply_overrides(&mut settings, Some(true), Some("/data".to_owned()));
        assert!(settings.portable_mode);
        assert_eq!(settings.fixed_directory, "/data");
        apply_overrides(&mut settings, None, None);
        assert!(settings.portable_mode);
    }

    #[test]
    fn loading_from_disk_creates_the_layout() {
        let root = scratch("load");
        let runner = ScriptedRunner::new();
        let app = App::load(&root, &runner, None).unwrap();
        assert!(app.paths().profiles_folder().is_dir());
        assert!(app.paths().icon_cache_folder().is_dir());
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn catalogs_from_json_are_merged() {
        let root = scratch("merge");
        let runner = ScriptedRunner::new();
        let app = built_app(&root, &runner, None);
        let catalog: Vec<CatalogEntry> = app.versions().catalog().entries().to_vec();
        assert_eq!(catalog.len(), 2);
        let _ = std_fs::remove_dir_all(&root);
    }
}
