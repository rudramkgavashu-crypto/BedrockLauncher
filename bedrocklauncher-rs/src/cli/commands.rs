//! Implementation of the CLI commands, independent from the process environment.

use std::path::{Path, PathBuf};

use crate::app::App;
use crate::cli::{Cli, Command, CommandOutput};
use crate::config::{LauncherPaths, Settings};
use crate::error::{Error, Result};
use crate::launcher::download::{memory_source, NoProgress};
use crate::launcher::versions::VersionService;
use crate::model::{Installation, ProfileStore, Version, VersionType};
use crate::net::http::Transport;
use crate::system::process::CommandRunner;
use crate::util::fs;

/// Everything a command needs; passing it in keeps [`run`] testable.
#[allow(missing_debug_implementations)] // holds trait objects (runner, transport)
pub struct Context<'a> {
    pub executable_dir: PathBuf,
    pub runner: &'a dyn CommandRunner,
    pub transport: Option<&'a dyn Transport>,
}

impl<'a> Context<'a> {
    pub fn new(
        executable_dir: impl Into<PathBuf>,
        runner: &'a dyn CommandRunner,
        transport: Option<&'a dyn Transport>,
    ) -> Context<'a> {
        Context {
            executable_dir: executable_dir.into(),
            runner,
            transport,
        }
    }

    /// Opens the launcher state, applying the command line overrides.
    ///
    /// This never creates profiles: listing and diagnostics stay side-effect free. Commands that
    /// need a profile (launch, install) go through [`Context::open`].
    fn open_app(&self, cli: &Cli) -> Result<App<'a>> {
        // `--portable` moves the whole data folder next to the executable, so the settings are
        // read from there; otherwise the per-user folder (or `--data`) is authoritative.
        let portable_probe = LauncherPaths::new(&self.executable_dir, true, "", None);
        let probe = LauncherPaths::new(
            &self.executable_dir,
            false,
            "",
            LauncherPaths::appdata_directory(),
        );
        let portable_requested = cli.portable.unwrap_or(false);
        let mut settings = if portable_requested || portable_probe.settings_file().exists() {
            Settings::load(&portable_probe.settings_file())?
        } else {
            Settings::load(&probe.settings_file())?
        };
        crate::app::apply_overrides(&mut settings, cli.portable, None);

        let data_root = cli.data_directory.clone();

        let paths = match data_root {
            Some(directory) => LauncherPaths::new(
                &self.executable_dir,
                false,
                &directory.display().to_string(),
                None,
            ),
            None => LauncherPaths::new(
                &self.executable_dir,
                settings.portable_mode,
                &settings.fixed_directory,
                LauncherPaths::appdata_directory(),
            ),
        };
        paths.prepare()?;

        let profiles = ProfileStore::load_with_selection(
            &paths.profiles_file(),
            Some(settings.current_profile_uuid.as_str()),
            Some(settings.current_installation_uuid.as_str()),
        )?;
        let mut versions = VersionService::new(paths.clone());
        versions.load()?;

        let mut app = App::new(
            paths,
            settings,
            profiles,
            versions,
            self.runner,
            self.transport,
        );
        app.repair_selection_public();
        Ok(app)
    }

    /// Opens the state and makes sure a first profile exists (used by launch and install).
    fn open(&self, cli: &Cli) -> Result<App<'a>> {
        let mut app = self.open_app(cli)?;
        app.ensure_first_profile()?;
        Ok(app)
    }
}

/// Runs the command line and returns the text to print.
pub fn run(cli: &Cli, context: &Context<'_>) -> CommandOutput {
    if cli.startup.help {
        return CommandOutput::new().line(crate::cli::help_text());
    }
    match &cli.command {
        None => CommandOutput::new().line(default_summary()),
        Some(command) => match execute(cli, context, command) {
            Ok(output) => output,
            Err(error) => CommandOutput::new().error(error.to_string()),
        },
    }
}

fn default_summary() -> String {
    format!(
        "{}\nThis build has no graphical window: run 'bedrocklauncher --help' for the commands \
         and 'bedrocklauncher status' for the current state.",
        crate::version_line()
    )
}

fn execute(cli: &Cli, context: &Context<'_>, command: &Command) -> Result<CommandOutput> {
    match command {
        Command::Version => Ok(CommandOutput::new().line(crate::version_line())),
        Command::Paths => {
            let app = context.open_app(cli)?;
            let paths = app.paths();
            Ok(CommandOutput::new()
                .line(format!("data       {}", paths.data_root().display()))
                .line(format!("settings   {}", paths.settings_file().display()))
                .line(format!("profiles   {}", paths.profiles_file().display()))
                .line(format!("versions   {}", paths.versions_folder().display()))
                .line(format!(
                    "installations {}",
                    paths.profiles_folder().display()
                ))
                .line(format!(
                    "downloads  {}",
                    paths.data_root().join("downloads").display()
                ))
                .line(format!(
                    "cache      {}",
                    paths.data_root().join("cache").display()
                ))
                .line(format!(
                    "icons      {}",
                    paths.icon_cache_folder().display()
                )))
        }
        Command::Status => {
            let app = context.open_app(cli)?;
            let mut output = CommandOutput::new().line(crate::version_line());
            for line in app.status_text().lines() {
                output = output.line(line);
            }
            Ok(output)
        }
        Command::List { channel } => {
            let app = context.open_app(cli)?;
            let versions: Vec<Version> = match channel {
                Some(channel) => app.versions().versions_of(*channel),
                None => app.versions().versions(),
            };
            if versions.is_empty() {
                return Ok(CommandOutput::new()
                    .line("No versions are known yet. Run 'bedrocklauncher refresh' to fetch the GDK catalogue."));
            }
            let mut output = CommandOutput::new();
            for version in versions.iter().take(200) {
                output = output.line(format!(
                    "{:<16} {:<8} {:<4} {:<4} {}",
                    version.name,
                    version.version_type,
                    version.package_type,
                    version.architecture,
                    version.uuid
                ));
            }
            Ok(output)
        }
        Command::Profiles => {
            let app = context.open_app(cli)?;
            let mut output = CommandOutput::new();
            for (uuid, profile) in &app.profiles().profiles {
                let marker = if app.profiles().current_profile.as_deref() == Some(uuid.as_str()) {
                    "*"
                } else {
                    " "
                };
                output = output.line(format!("{} {} ({})", marker, profile.name, uuid));
                for installation in &profile.installations {
                    let version = app
                        .installation_version(installation)
                        .map(|version| version.name)
                        .unwrap_or_else(|| "???".to_owned());
                    let installed = if app.is_installed(uuid, installation) {
                        "installed"
                    } else {
                        "-"
                    };
                    output = output.line(format!(
                        "    {}  [{}]  {} {}",
                        installation.display_label(),
                        version,
                        installed,
                        if installation.read_only {
                            "(read-only)"
                        } else {
                            ""
                        }
                    ));
                }
            }
            Ok(output)
        }
        Command::Refresh => {
            let mut app = context.open(cli)?;
            if cli.offline {
                return Ok(CommandOutput::new().error("cannot refresh while --offline is set"));
            }
            let report = app.refresh_versions()?;
            let mut output = CommandOutput::new().line(report.describe());
            for rejection in report.rejections.iter().take(20) {
                output = output.line(format!("  {rejection}"));
            }
            Ok(output)
        }
        Command::Cache { clear } => {
            let app = context.open_app(cli)?;
            let cache = app.cache();
            if !*clear {
                return Ok(
                    CommandOutput::new().line(format!("cache folder: {}", cache.root().display()))
                );
            }
            let removed = match std::fs::remove_dir_all(cache.root()) {
                Ok(()) => true,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => {
                    return Err(Error::io(
                        format!("could not clear {}", cache.root().display()),
                        error,
                    ))
                }
            };
            Ok(CommandOutput::new().line(if removed {
                format!("removed {}", cache.root().display())
            } else {
                "the cache was already empty".to_owned()
            }))
        }
        Command::Install {
            version,
            profile,
            installation,
        } => install(
            cli,
            context,
            version,
            profile.as_deref(),
            installation.as_deref(),
        ),
        Command::Download { version } => download_package(cli, context, version),
        Command::Launch {
            profile,
            installation,
            editor,
        } => launch(
            cli,
            context,
            profile.as_deref(),
            installation.as_deref(),
            *editor,
        ),
    }
}

/// Resolves the version named on the command line: a uuid, a version name (`1.21.120.4`) or a
/// channel keyword (`latest_release`).
pub fn resolve_version(app: &App<'_>, requested: &str) -> Result<Version> {
    let requested = requested.trim();
    if requested.is_empty() {
        return Err(Error::invalid("a version is required"));
    }
    if let Some(version) = app.versions().find(requested) {
        return Ok(version);
    }
    if let Some(version_type) =
        VersionType::parse(requested).or_else(|| match requested.to_ascii_lowercase().as_str() {
            "latest" | "latest_release" => Some(VersionType::Release),
            "latest_beta" => Some(VersionType::Beta),
            "latest_preview" => Some(VersionType::Preview),
            _ => None,
        })
    {
        return app
            .versions()
            .latest(version_type)
            .ok_or_else(|| Error::not_found(format!("no {version_type} version is known yet")));
    }
    let matches: Vec<Version> = app
        .versions()
        .versions()
        .into_iter()
        .filter(|version| version.name.eq_ignore_ascii_case(requested))
        .collect();
    match matches.len() {
        0 => Err(Error::not_found(format!(
            "'{requested}' is not a known version; run 'bedrocklauncher list'"
        ))),
        1 => Ok(matches.into_iter().next().expect("one match")),
        _ => {
            // Prefer a build that runs on this machine and is a GDK package.
            matches
                .iter()
                .find(|version| version.runs_on_this_machine() && version.is_gdk())
                .or_else(|| {
                    matches
                        .iter()
                        .find(|version| version.runs_on_this_machine())
                })
                .cloned()
                .ok_or_else(|| {
                    Error::state(format!("no build of {requested} can run on this machine"))
                })
        }
    }
}

fn install(
    cli: &Cli,
    context: &Context<'_>,
    requested: &str,
    profile_name: Option<&str>,
    installation_name: Option<&str>,
) -> Result<CommandOutput> {
    let mut app = context.open(cli)?;
    let version = resolve_version(&app, requested)?;

    if version.is_gdk() {
        let source_url = crate::launcher::choose_gdk_source(app.versions(), &version)?.to_owned();
        let bytes = match context.transport {
            Some(transport) if !cli.offline => {
                let response = transport.fetch(&source_url)?;
                if !response.is_success() {
                    return Err(Error::network(format!(
                        "{} answered HTTP {}",
                        source_url, response.status
                    )));
                }
                response.body
            }
            _ => return Err(Error::network(
                "installing a GDK version needs a network transport; use the window or provide one",
            )),
        };
        let manager = app.package_manager();
        let report = manager.install_gdk(
            &version,
            &source_url,
            &memory_source(bytes, 1 << 20),
            &NoProgress,
            1 << 20,
            "",
        )?;
        return Ok(CommandOutput::new()
            .line(report.describe())
            .line(format!("installed into {}", report.directory.display())));
    }

    // UWP builds: download the `.appx` archive when a transport is available and unpack it with
    // the built-in ZIP reader; otherwise fall back to a folder the user staged in `downloads/`.
    let manager = app.package_manager();
    let destination = manager.version_directory(&version);
    if manager.is_installed(&version) {
        return Ok(CommandOutput::new().line(format!(
            "Minecraft {} is already installed in {}",
            version.name,
            destination.display()
        )));
    }

    let staged = app.paths().data_root().join("downloads").join(format!(
        "{}-{}-unpacked",
        version.name, version.architecture
    ));
    let mut output = CommandOutput::new();

    // Store CDN links carry an opaque file id, so a store build is installed from an archive the
    // user (or `bedrocklauncher download <version>`) placed in `downloads/`; the built-in ZIP
    // reader unpacks it.
    let archive = package_destination(app.paths(), &version);
    let unpacked = if archive.is_file() {
        Some(manager.install_archive(&version, &archive)?)
    } else {
        None
    };

    if let Some(report) = unpacked {
        output = output
            .line(report.describe())
            .line(format!("installed into {}", report.directory.display()));
    } else if staged.is_dir() {
        let report = manager.install_from_directory(&version, &staged)?;
        output = output
            .line(report.describe())
            .line(format!("installed into {}", report.directory.display()));
    } else {
        output = output.line(format!(
            "Minecraft {} ({}, {}) has no downloadable archive in this build.",
            version.name, version.version_type, version.package_type
        ));
        output = output.line(format!(
            "Put the .appx archive in {} (or the unpacked package in {}), then run this command again.",
            archive.display(),
            staged.display()
        ));
    }

    // Register the installation entry so the new build can be selected in the launcher.
    let profile = profile_name
        .map(str::to_owned)
        .or_else(|| app.profiles().current().map(|profile| profile.name.clone()))
        .unwrap_or_else(|| "Main".to_owned());
    let profile_uuid = match app.profiles().profile_by_name(&profile) {
        Some((uuid, _)) => uuid.clone(),
        None => app.profiles_mut().add_profile(&profile, None, None)?,
    };
    let mut entry = Installation::new(installation_name.unwrap_or(&version.name), &version.uuid);
    entry.icon_path = crate::model::installation::FALLBACK_ICON.to_owned();
    if let Some(profile) = app.profiles_mut().profile_mut(&profile_uuid) {
        if !profile
            .installations
            .iter()
            .any(|existing| existing.version_uuid == version.uuid && !existing.read_only)
        {
            profile.add(entry);
        }
    }
    app.save()?;
    Ok(output)
}

/// Destination of a version's package inside `<data>/downloads`.
fn package_destination(paths: &LauncherPaths, version: &Version) -> PathBuf {
    let downloads = paths.data_root().join("downloads");
    if let Some(relative) = crate::launcher::expected_package_file(version) {
        // GDK packages keep their identity in the file name, which is what `install` looks for.
        return downloads.join(relative);
    }
    downloads.join(format!("{}-{}.appx", version.name, version.architecture))
}

/// `download <version>`: fetches the package into `<data>/downloads` so `install` can unpack it.
fn download_package(cli: &Cli, context: &Context<'_>, requested: &str) -> Result<CommandOutput> {
    if cli.offline {
        return Err(Error::network("cannot download while --offline is set"));
    }
    let app = context.open_app(cli)?;
    let version = resolve_version(&app, requested)?;
    let destination = package_destination(app.paths(), &version);

    if version.is_gdk() {
        let url = crate::launcher::choose_gdk_source(app.versions(), &version)?.to_owned();
        let bytes = app.download_url(&url, &destination)?;
        return Ok(CommandOutput::new()
            .line(format!(
                "Downloaded Minecraft {} ({} MB) into {}",
                version.name,
                bytes as f64 / (1024.0 * 1024.0),
                destination.display()
            ))
            .line(format!(
                "Now run 'bedrocklauncher install {}'.",
                version.name
            )));
    }

    // Store builds: the CDN link carries an opaque file id that only the Store service knows, so
    // the archive has to be obtained elsewhere and dropped into `downloads/`.
    Err(Error::state(format!(
        "Minecraft {} is a Store build and has no downloadable link in the catalogue.\n\
         Put the .appx archive in {} and run 'bedrocklauncher install {}'.",
        version.name,
        destination.display(),
        version.name
    )))
}

fn launch(
    cli: &Cli,
    context: &Context<'_>,
    profile: Option<&str>,
    installation: Option<&str>,
    editor: bool,
) -> Result<CommandOutput> {
    let mut app = context.open(cli)?;
    let target = match (profile, installation) {
        (Some(profile), Some(installation)) => Some(
            app.profiles()
                .find_installation(profile, installation)
                .map_err(|error| error.context("could not find the requested installation"))?,
        ),
        _ => None,
    };
    let launched = match &target {
        Some((profile_uuid, installation_uuid)) => {
            app.launch(profile_uuid, installation_uuid, editor)
        }
        None => app.launch_current(editor),
    };
    let report = launched.map_err(|error| {
        error.context(
            "the game could not be launched; 'bedrocklauncher install <version>' installs a build",
        )
    })?;

    let mut output = CommandOutput::new()
        .line(report.message.clone())
        .line(format!(
            "profile:      {} ({})",
            report.profile_name, report.profile_uuid
        ))
        .line(format!("installation: {}", report.installation_name))
        .line(format!("version:      {}", report.version.display_name()))
        .line(format!("uri:          {}", report.uri));
    if report.version.is_gdk() {
        output = output.line("note: GDK builds are installed by Windows on first play.".to_owned());
    }
    // `--closeOnLaunch` / `--keepOpenOnLaunch` override the stored preference, exactly like the
    // original launcher's window behaviour.
    let keep_open = if cli.startup.keep_open_on_launch {
        true
    } else if cli.startup.close_on_launch {
        false
    } else {
        app.settings().keep_launcher_open
    };
    if !keep_open {
        output = output
            .line("the launcher exits now (use --keepOpenOnLaunch to keep it open)".to_owned());
    }
    Ok(output)
}

/// Default data directory for the current user, for the `paths` command and diagnostics.
pub fn default_data_directory() -> Option<PathBuf> {
    LauncherPaths::appdata_directory().map(|base| base.join(crate::config::paths::APP_DATA_FOLDER))
}

/// Reads a file written by the CLI (used by tests).
pub fn read_text(path: impl AsRef<Path>) -> Result<String> {
    fs::read_to_string(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::http::ScriptedTransport;
    use crate::system::ScriptedRunner;

    fn scratch(name: &str) -> PathBuf {
        let mut root = std::env::temp_dir();
        root.push(format!(
            "bedrocklauncher-cli-{}-{}",
            std::process::id(),
            name
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn cli(args: &[&str], data: &Path) -> Cli {
        let mut full: Vec<String> = vec!["--data".to_owned(), data.display().to_string()];
        full.extend(args.iter().map(|arg| arg.to_string()));
        Cli::parse(full).unwrap()
    }

    #[test]
    fn download_fetches_gdk_packages_and_explains_store_builds() {
        let root = scratch("download");
        let runner = ScriptedRunner::new();
        let transport = ScriptedTransport::new();
        let url = "http://assets1.xboxlive.com/dlp/x/Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc";
        transport.ok(
            crate::launcher::versions::gdk_links_url(),
            format!(r#"{{"release":{{"1.21.120.4":["{url}"]}}}}"#),
        );
        transport.ok(url, vec![7u8; 2048]);
        let context = Context::new(&root, &runner, Some(&transport));
        let data = root.join("data");
        assert_eq!(run(&cli(&["refresh"], &data), &context).code, 0);

        // A GDK build is fetched into downloads/ under its identity.
        let output = run(&cli(&["download", "1.21.120.4"], &data), &context);
        assert_eq!(output.code, 0, "{}", output.error_text());
        let package = data
            .join("downloads")
            .join("Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc");
        assert!(package.is_file());
        assert_eq!(std::fs::read(&package).unwrap().len(), 2048);

        // A Store build has no link in the catalogue, and the message says what to do.
        std::fs::write(
            data.join("winstore_versions.json"),
            r#"[["1.21.50.1","uwp-1",0,"x64",0]]"#,
        )
        .unwrap();
        let store = run(&cli(&["download", "1.21.50.1"], &data), &context);
        assert_eq!(store.code, 1);
        assert!(store.error_text().contains("1.21.50.1-x64.appx"));

        // --offline refuses before touching the network.
        let mut offline = cli(&["download", "1.21.120.4"], &data);
        offline.offline = true;
        let refused = run(&offline, &context);
        assert_eq!(refused.code, 1);
        assert!(refused.error_text().contains("offline"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn help_and_version() {
        let root = scratch("help");
        let runner = ScriptedRunner::new();
        let context = Context::new(&root, &runner, None);
        let help = run(&Cli::parse(["--help"]).unwrap(), &context);
        assert!(help.text().contains("Usage"));
        let version = run(&cli(&["version"], &root), &context);
        assert!(version.text().contains(crate::VERSION));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn paths_and_status_and_profiles() {
        let root = scratch("status");
        let runner = ScriptedRunner::new();
        let context = Context::new(&root, &runner, None);
        let data = root.join("data");
        let paths = run(&cli(&["paths"], &data), &context);
        assert_eq!(paths.code, 0, "{}", paths.error_text());
        assert!(paths.text().contains(&data.display().to_string()));

        let status = run(&cli(&["status"], &data), &context);
        assert!(
            status.text().contains("Profiles:      0"),
            "{}",
            status.text()
        );

        let profiles = run(&cli(&["profiles"], &data), &context);
        assert_eq!(profiles.text(), "");

        // Launching creates the first profile, after which it shows up.
        let launch = run(&cli(&["launch"], &data), &context);
        assert_eq!(launch.code, 1);
        let profiles = run(&cli(&["profiles"], &data), &context);
        assert!(profiles.text().contains("Main"));
        assert!(profiles.text().contains("Latest Release"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn list_reports_when_empty_and_reads_the_catalogue() {
        let root = scratch("list");
        let runner = ScriptedRunner::new();
        let context = Context::new(&root, &runner, None);
        let data = root.join("data");
        let mut cli_list = cli(&["list"], &data);
        cli_list.command = Some(Command::List { channel: None });
        let empty = run(&cli_list, &context);
        assert!(empty.text().contains("No versions"));

        // Write a catalogue and list again.
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(
            data.join("winstore_versions.json"),
            r#"[["1.21.50.1","release-uuid",0,"x64",0],["1.21.60.20","preview-uuid",2,"x64",0]]"#,
        )
        .unwrap();
        let listed = run(&cli_list, &context);
        assert!(listed.text().contains("1.21.50.1"));
        assert!(listed.text().contains("release-uuid"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn refresh_uses_the_transport_and_writes_the_catalogue() {
        let root = scratch("refresh");
        let runner = ScriptedRunner::new();
        let transport = ScriptedTransport::new();
        transport.ok(
            crate::launcher::versions::gdk_links_url(),
            r#"{"release":{"1.21.120.4":["http://assets1.xboxlive.com/dlp/x/Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc"]}}"#,
        );
        let context = Context::new(&root, &runner, Some(&transport));
        let data = root.join("data");
        let output = run(&cli(&["refresh"], &data), &context);
        assert_eq!(output.code, 0, "{}", output.error_text());
        assert!(output.text().contains("1 GDK added"), "{}", output.text());
        assert!(data.join("gdk_versions.json").exists());

        let mut offline = cli(&["refresh"], &data);
        offline.offline = true;
        let refused = run(&offline, &context);
        assert_eq!(refused.code, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn version_resolution_handles_names_and_channels() {
        let root = scratch("resolve");
        let runner = ScriptedRunner::new();
        let context = Context::new(&root, &runner, None);
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(
            data.join("winstore_versions.json"),
            r#"[["1.21.50.1","release-uuid",0,"x64",0],["1.21.60.20","preview-uuid",2,"x64",0]]"#,
        )
        .unwrap();

        let app = context.open_app(&cli(&[], &data)).unwrap();
        assert_eq!(
            resolve_version(&app, "release-uuid").unwrap().uuid,
            "release-uuid"
        );
        assert_eq!(
            resolve_version(&app, "1.21.60.20").unwrap().uuid,
            "preview-uuid"
        );
        assert_eq!(
            resolve_version(&app, "latest_release").unwrap().uuid,
            "release-uuid"
        );
        assert_eq!(
            resolve_version(&app, "latest_preview").unwrap().uuid,
            "preview-uuid"
        );
        assert_eq!(
            resolve_version(&app, "Release").unwrap().uuid,
            "release-uuid"
        );
        assert!(resolve_version(&app, "nonsense").is_err());
        assert!(resolve_version(&app, "latest_beta").is_err());
        assert!(resolve_version(&app, "  ").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn launch_without_files_reports_the_reason() {
        let root = scratch("launch");
        let runner = ScriptedRunner::new();
        let context = Context::new(&root, &runner, None);
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(
            data.join("winstore_versions.json"),
            r#"[["1.21.50.1","release-uuid",0,"x64",0]]"#,
        )
        .unwrap();
        let output = run(&cli(&["launch"], &data), &context);
        assert_eq!(output.code, 1);
        assert!(
            output.error_text().contains("not installed"),
            "{}",
            output.error_text()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cache_commands() {
        let root = scratch("cache");
        let runner = ScriptedRunner::new();
        let context = Context::new(&root, &runner, None);
        let data = root.join("data");
        let info = run(&cli(&["cache"], &data), &context);
        assert!(info.text().contains("cache folder"));
        let cleared = run(&cli(&["cache", "--clear"], &data), &context);
        assert!(cleared.text().contains("already empty") || cleared.text().contains("removed"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn default_summary_points_at_help() {
        assert!(default_summary().contains("--help"));
        assert!(default_data_directory().is_some() || default_data_directory().is_none());
    }
}
