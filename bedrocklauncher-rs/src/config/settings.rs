//! `settings.json`: the launcher's user preferences.
//!
//! Field names and defaults match the C# `LauncherSettings` so an existing settings file loads
//! unchanged. Unknown members are ignored and missing members fall back to their defaults, which
//! is how the original Newtonsoft deserialisation behaved.

use std::path::Path;

use crate::error::Result;
use crate::model::InstallationSort;
use crate::util::fs;
use crate::util::json::Json;

/// Known theme names (the file names of the bundled theme images).
pub const DEFAULT_THEME: &str = "LatestUpdate";

/// User preferences.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// Use the appx builds from the Microsoft Store catalogue.
    pub fetch_versions_from_store: bool,
    /// Page transitions in the UI.
    pub animate_page_transitions: bool,
    /// Show beta builds in the version list.
    pub show_betas: bool,
    /// Show release builds in the version list.
    pub show_releases: bool,
    /// Show preview builds in the version list.
    pub show_previews: bool,
    /// Show UWP builds in the version list.
    pub show_uwp: bool,
    /// Show GDK builds in the version list.
    pub show_gdk: bool,
    pub installations_sort_mode: InstallationSort,
    pub current_theme: String,
    /// Keep the launcher open after the game starts (unless a CLI flag says otherwise).
    pub keep_launcher_open: bool,
    /// Keep the downloaded appx package after extracting it.
    pub keep_appx: bool,
    /// Keep the data folder next to the executable.
    pub portable_mode: bool,
    /// Custom data folder; empty means `%APPDATA%\.minecraft_bedrock`.
    pub fixed_directory: String,
    pub is_first_launch: bool,
    pub current_installation_uuid: String,
    pub current_profile_uuid: String,
    pub current_insider_account_index: i64,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            fetch_versions_from_store: true,
            animate_page_transitions: false,
            show_betas: true,
            show_releases: true,
            show_previews: true,
            show_uwp: true,
            show_gdk: true,
            installations_sort_mode: InstallationSort::LatestPlayed,
            current_theme: DEFAULT_THEME.to_owned(),
            keep_launcher_open: false,
            keep_appx: true,
            portable_mode: false,
            fixed_directory: String::new(),
            is_first_launch: true,
            current_installation_uuid: String::new(),
            current_profile_uuid: String::new(),
            current_insider_account_index: 0,
        }
    }
}

impl Settings {
    /// True when the welcome flow should be shown.
    pub fn is_first_launch(&self, loaded_profiles: usize) -> bool {
        self.current_profile_uuid.trim().is_empty() || self.is_first_launch || loaded_profiles == 0
    }

    /// Applies the per-channel and per-package filters from the settings.
    pub fn shows(&self, version: &crate::model::Version) -> bool {
        use crate::model::{PackageType, VersionType};
        let channel = match version.version_type {
            VersionType::Release => self.show_releases,
            VersionType::Beta => self.show_betas,
            VersionType::Preview => self.show_previews,
        };
        let package = match version.package_type {
            PackageType::Uwp => self.show_uwp,
            PackageType::Gdk => self.show_gdk,
        };
        channel && package
    }

    /// The `PortableMode` member is `true` for a `settings.json` that does not exist yet.
    pub fn to_json(&self) -> Json {
        crate::util::json::object([
            (
                "AnimatePageTransitions",
                Json::from(self.animate_page_transitions),
            ),
            ("ShowBetas", Json::from(self.show_betas)),
            ("ShowReleases", Json::from(self.show_releases)),
            ("ShowPreviews", Json::from(self.show_previews)),
            ("ShowUWP", Json::from(self.show_uwp)),
            ("ShowGDK", Json::from(self.show_gdk)),
            (
                "InstallationsSortMode",
                Json::from(self.installations_sort_mode as i64),
            ),
            (
                "FetchVersionsFromMicrosoftStore",
                Json::from(self.fetch_versions_from_store),
            ),
            ("CurrentTheme", Json::from(self.current_theme.as_str())),
            ("KeepLauncherOpen", Json::from(self.keep_launcher_open)),
            ("KeepAppx", Json::from(self.keep_appx)),
            ("PortableMode", Json::from(self.portable_mode)),
            ("FixedDirectory", Json::from(self.fixed_directory.as_str())),
            ("IsFirstLaunch", Json::from(self.is_first_launch)),
            (
                "CurrentInstallationUUID",
                Json::from(self.current_installation_uuid.as_str()),
            ),
            (
                "CurrentProfileUUID",
                Json::from(self.current_profile_uuid.as_str()),
            ),
            (
                "CurrentInsiderAccountIndex",
                Json::from(self.current_insider_account_index),
            ),
        ])
    }

    /// Reads settings, ignoring members with an unexpected type so one bad value does not lock
    /// the user out of the launcher (each accessor falls back to its default).
    pub fn from_json(json: &Json) -> Settings {
        let mut settings = Settings::default();
        let lookup = |key: &str| json.get_ignore_case(key);

        macro_rules! boolean {
            ($field:ident, $key:literal) => {
                if let Some(value) = lookup($key).and_then(|value| value.as_bool()) {
                    settings.$field = value;
                }
            };
        }
        macro_rules! text {
            ($field:ident, $key:literal) => {
                if let Some(value) = lookup($key).and_then(|value| value.as_str()) {
                    settings.$field = value.to_owned();
                }
            };
        }
        macro_rules! integer {
            ($field:ident, $key:literal) => {
                if let Some(value) = lookup($key).and_then(|value| value.as_i64()) {
                    settings.$field = value;
                }
            };
        }

        boolean!(animate_page_transitions, "AnimatePageTransitions");
        boolean!(show_betas, "ShowBetas");
        boolean!(show_releases, "ShowReleases");
        boolean!(show_previews, "ShowPreviews");
        boolean!(show_uwp, "ShowUWP");
        boolean!(show_gdk, "ShowGDK");
        boolean!(fetch_versions_from_store, "FetchVersionsFromMicrosoftStore");
        boolean!(keep_launcher_open, "KeepLauncherOpen");
        boolean!(keep_appx, "KeepAppx");
        boolean!(portable_mode, "PortableMode");
        boolean!(is_first_launch, "IsFirstLaunch");
        text!(current_theme, "CurrentTheme");
        text!(fixed_directory, "FixedDirectory");
        text!(current_installation_uuid, "CurrentInstallationUUID");
        text!(current_profile_uuid, "CurrentProfileUUID");
        integer!(current_insider_account_index, "CurrentInsiderAccountIndex");
        if let Some(value) = lookup("InstallationsSortMode").and_then(|value| value.as_i64()) {
            settings.installations_sort_mode = InstallationSort::from_number(value);
        }

        if settings.current_theme.trim().is_empty() {
            settings.current_theme = DEFAULT_THEME.to_owned();
        }
        settings
    }

    pub fn to_json_text(&self) -> String {
        self.to_json().to_pretty()
    }

    /// Loads `settings.json`. A missing file yields the defaults; a corrupt file yields the
    /// defaults too (and the caller may want to keep a backup), which is what the C# launcher's
    /// `catch { Default = new LauncherSettings(); }` did.
    pub fn load(path: &Path) -> Result<Settings> {
        match fs::read_to_string_if_exists(path)? {
            None => Ok(Settings::default()),
            Some(text) => {
                if text.trim().is_empty() {
                    return Ok(Settings::default());
                }
                match Json::parse(&text) {
                    Ok(json) => Ok(Settings::from_json(&json)),
                    Err(error) => {
                        crate::log::warn(format!(
                            "settings at {} are unreadable ({}); using defaults",
                            path.display(),
                            error
                        ));
                        Ok(Settings::default())
                    }
                }
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        fs::write_atomic(path, &self.to_json_text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{PackageType, Version, VersionType};

    #[test]
    fn defaults_match_the_csharp_launcher() {
        let settings = Settings::default();
        assert!(settings.fetch_versions_from_store);
        assert!(settings.show_uwp && settings.show_gdk);
        assert_eq!(settings.current_theme, DEFAULT_THEME);
        assert!(settings.keep_appx);
        assert!(!settings.portable_mode);
        assert_eq!(
            settings.installations_sort_mode,
            InstallationSort::LatestPlayed
        );
        assert!(settings.is_first_launch(0));
    }

    #[test]
    fn unknown_and_bad_members_are_tolerated() {
        let json =
            Json::parse(r#"{"CurrentTheme":"NetherUpdate","ShowBetas":"yes","Extra":1}"#).unwrap();
        let settings = Settings::from_json(&json);
        // "yes" is not a boolean -> default (true) is kept.
        assert!(settings.show_betas);
        assert_eq!(settings.current_theme, "NetherUpdate");
    }

    #[test]
    fn settings_round_trip() {
        let settings = Settings {
            show_betas: false,
            portable_mode: true,
            current_theme: "TrailsAndTales".to_owned(),
            installations_sort_mode: InstallationSort::Name,
            current_insider_account_index: 3,
            ..Settings::default()
        };
        let text = settings.to_json_text();
        let reloaded = Settings::from_json(&Json::parse(&text).unwrap());
        assert_eq!(reloaded, settings);
    }

    #[test]
    fn loading_missing_and_corrupt_files() {
        let mut root = std::env::temp_dir();
        root.push(format!("bedrocklauncher-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let path = root.join("settings.json");
        assert_eq!(Settings::load(&path).unwrap(), Settings::default());
        fs::write_atomic(&path, "{ broken").unwrap();
        assert_eq!(Settings::load(&path).unwrap(), Settings::default());
        let settings = Settings {
            keep_launcher_open: true,
            ..Settings::default()
        };
        settings.save(&path).unwrap();
        assert!(Settings::load(&path).unwrap().keep_launcher_open);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn first_launch_rules() {
        let settings = Settings::default();
        assert!(settings.is_first_launch(0));
        let settings = Settings {
            is_first_launch: false,
            current_profile_uuid: "abc".to_owned(),
            ..Settings::default()
        };
        assert!(!settings.is_first_launch(1));
        assert!(settings.is_first_launch(0));
    }

    #[test]
    fn visibility_filters() {
        let settings = Settings {
            show_gdk: false,
            show_previews: false,
            ..Settings::default()
        };
        let uwp_release = Version::new("a", "a", "1.21.1.0", VersionType::Release, "x64");
        let mut gdk = Version::new("b", "b", "1.21.120.4", VersionType::Release, "x64");
        gdk.package_type = PackageType::Gdk;
        let preview = Version::new("c", "c", "1.21.130.20", VersionType::Preview, "x64");
        assert!(settings.shows(&uwp_release));
        assert!(!settings.shows(&gdk));
        assert!(!settings.shows(&preview));
    }
}
