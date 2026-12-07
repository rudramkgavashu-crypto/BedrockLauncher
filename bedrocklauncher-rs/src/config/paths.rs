//! Where the launcher keeps its files.
//!
//! Mirrors the C# `PathHandler`:
//!
//! * `<executable dir>/data` holds `settings.json` in every mode,
//! * in portable mode every data file lives in `<executable dir>/data`,
//! * otherwise they live in `%APPDATA%\.minecraft_bedrock` (or the fixed directory chosen in the
//!   settings), while `settings.json` stays next to the executable so it can be found first.

use std::path::{Path, PathBuf};

use crate::util::fs;

/// Folder name used under `%APPDATA%`.
pub const APP_DATA_FOLDER: &str = ".minecraft_bedrock";

/// Names of the files and folders below the data root.
pub const SETTINGS_FILE: &str = "settings.json";
pub const PROFILES_FILE: &str = "user_profile.json";
pub const WINSTORE_VERSIONS_FILE: &str = "winstore_versions.json";
pub const GDK_VERSIONS_FILE: &str = "gdk_versions.json";
pub const GDK_LINKS_FILE: &str = "gdk_links_versions.json";
pub const COMMUNITY_VERSIONS_FILE: &str = "community_versions.json";
pub const INSTALLATIONS_FOLDER: &str = "installations";
pub const VERSIONS_FOLDER: &str = "versions";
pub const THEMES_FOLDER: &str = "themes";
pub const ICON_CACHE_FOLDER: &str = "icon_cache";
pub const PACKAGE_DATA_FOLDER: &str = "packageData";

/// Resolved locations for one launcher installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherPaths {
    /// Directory of the running executable.
    executable_dir: PathBuf,
    /// Data root that holds profiles, versions and caches.
    data_root: PathBuf,
}

impl LauncherPaths {
    /// Builds the path set. `fixed_directory` is the user's override from the settings (empty
    /// means "use `%APPDATA%`"), and `portable` keeps everything beside the executable.
    pub fn new(
        executable_dir: impl Into<PathBuf>,
        portable: bool,
        fixed_directory: &str,
        appdata: Option<PathBuf>,
    ) -> LauncherPaths {
        let executable_dir = executable_dir.into();
        let data_root = if portable {
            Self::portable_root(&executable_dir)
        } else if !fixed_directory.trim().is_empty() {
            PathBuf::from(fixed_directory.trim())
        } else {
            match appdata {
                Some(base) => base.join(APP_DATA_FOLDER),
                None => Self::portable_root(&executable_dir),
            }
        };

        LauncherPaths {
            executable_dir,
            data_root,
        }
    }

    /// Paths for the current process: `%APPDATA%\.minecraft_bedrock` unless portable mode is on.
    pub fn for_current_process(portable: bool, fixed_directory: &str) -> LauncherPaths {
        let executable_dir = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        LauncherPaths::new(
            executable_dir,
            portable,
            fixed_directory,
            Self::appdata_directory(),
        )
    }

    fn portable_root(executable_dir: &Path) -> PathBuf {
        executable_dir.join("data")
    }

    /// `%APPDATA%` (roaming) on Windows, `$XDG_CONFIG_HOME` or `~/.config` elsewhere.
    pub fn appdata_directory() -> Option<PathBuf> {
        if let Some(value) = std::env::var_os("APPDATA") {
            return Some(PathBuf::from(value));
        }
        if let Some(value) = std::env::var_os("XDG_CONFIG_HOME") {
            return Some(PathBuf::from(value));
        }
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))
    }

    pub fn executable_dir(&self) -> &Path {
        &self.executable_dir
    }

    /// Data root (profiles, versions, caches).
    pub fn data_root(&self) -> &Path {
        &self.data_root
    }

    /// `settings.json` always sits beside the executable, so portable installs can find it
    /// before the settings are read.
    pub fn settings_file(&self) -> PathBuf {
        self.executable_dir.join("data").join(SETTINGS_FILE)
    }

    pub fn profiles_file(&self) -> PathBuf {
        self.data_root.join(PROFILES_FILE)
    }

    pub fn winstore_versions_file(&self) -> PathBuf {
        self.data_root.join(WINSTORE_VERSIONS_FILE)
    }

    pub fn gdk_versions_file(&self) -> PathBuf {
        self.data_root.join(GDK_VERSIONS_FILE)
    }

    pub fn gdk_links_file(&self) -> PathBuf {
        self.data_root.join(GDK_LINKS_FILE)
    }

    pub fn community_versions_file(&self) -> PathBuf {
        self.data_root.join(COMMUNITY_VERSIONS_FILE)
    }

    /// Root of the extracted UWP versions (`<root>/versions`).
    pub fn versions_folder(&self) -> PathBuf {
        self.data_root.join(VERSIONS_FOLDER)
    }

    /// One version folder.
    pub fn version_directory(&self, folder_name: &str) -> PathBuf {
        self.versions_folder().join(folder_name)
    }

    /// Root of all profiles (`<root>/installations`).
    pub fn profiles_folder(&self) -> PathBuf {
        self.data_root.join(INSTALLATIONS_FOLDER)
    }

    /// Folder of one profile.
    pub fn profile_directory(&self, profile_directory: &str) -> PathBuf {
        self.profiles_folder().join(profile_directory)
    }

    /// Folder of one installation.
    pub fn installation_directory(
        &self,
        profile_directory: &str,
        installation_directory: &str,
    ) -> PathBuf {
        self.profile_directory(profile_directory)
            .join(installation_directory)
    }

    /// Package staging folder of one installation (kept next to the extracted files, like the C#).
    pub fn package_data_directory(
        &self,
        profile_directory: &str,
        installation_directory: &str,
    ) -> PathBuf {
        self.installation_directory(profile_directory, installation_directory)
            .join(PACKAGE_DATA_FOLDER)
    }

    /// Theme images.
    pub fn themes_folder(&self) -> PathBuf {
        self.data_root.join(THEMES_FOLDER)
    }

    /// Cache for custom installation and profile icons.
    pub fn icon_cache_folder(&self) -> PathBuf {
        self.data_root.join(ICON_CACHE_FOLDER)
    }

    /// Creates the folders the launcher expects to exist and verifies the data root is writable.
    pub fn prepare(&self) -> crate::error::Result<()> {
        fs::create_dir_all(&self.data_root)?;
        fs::create_dir_all(self.versions_folder())?;
        fs::create_dir_all(self.profiles_folder())?;
        fs::create_dir_all(self.icon_cache_folder())?;
        if let Some(parent) = self.settings_file().parent() {
            fs::create_dir_all(parent)?;
        }
        Ok(())
    }

    /// Copies an image into the icon cache and returns the new file name. The cache keeps
    /// random names, like `PathHandler.AddImageToIconCache`.
    pub fn add_icon_to_cache(&self, source: &Path) -> crate::error::Result<String> {
        fs::create_dir_all(self.icon_cache_folder())?;
        let extension = source
            .extension()
            .map(|extension| format!(".{}", extension.to_string_lossy()))
            .unwrap_or_default();
        let stem = crate::model::installation::random_uuid();
        let file_name = format!("{stem}{extension}");
        fs::copy(source, self.icon_cache_folder().join(&file_name))?;
        Ok(file_name)
    }

    /// Removes a cached icon. Returns whether a file was deleted.
    pub fn remove_icon_from_cache(&self, file_name: &str) -> crate::error::Result<bool> {
        if file_name.trim().is_empty() {
            return Ok(false);
        }
        fs::remove_file_if_exists(self.icon_cache_folder().join(file_name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_mode_keeps_everything_beside_the_executable() {
        let paths = LauncherPaths::new(
            "/opt/launcher",
            true,
            "",
            Some(PathBuf::from("/home/u/.config")),
        );
        assert_eq!(paths.data_root(), Path::new("/opt/launcher/data"));
        assert_eq!(
            paths.settings_file(),
            PathBuf::from("/opt/launcher/data/settings.json")
        );
        assert_eq!(
            paths.profiles_file(),
            PathBuf::from("/opt/launcher/data/user_profile.json")
        );
    }

    #[test]
    fn normal_mode_uses_appdata() {
        let paths = LauncherPaths::new(
            "/opt/launcher",
            false,
            "",
            Some(PathBuf::from("/home/u/.config")),
        );
        assert_eq!(
            paths.data_root(),
            Path::new("/home/u/.config/.minecraft_bedrock")
        );
        assert_eq!(
            paths.settings_file(),
            PathBuf::from("/opt/launcher/data/settings.json")
        );
        assert_eq!(
            paths.winstore_versions_file(),
            PathBuf::from("/home/u/.config/.minecraft_bedrock/winstore_versions.json")
        );
    }

    #[test]
    fn fixed_directory_overrides_appdata() {
        let paths = LauncherPaths::new(
            "/opt/launcher",
            false,
            "/data/mc",
            Some(PathBuf::from("/home/u")),
        );
        assert_eq!(paths.data_root(), Path::new("/data/mc"));
        assert_eq!(
            paths.gdk_links_file(),
            PathBuf::from("/data/mc/gdk_links_versions.json")
        );
    }

    #[test]
    fn derived_folders() {
        let paths = LauncherPaths::new("/opt/launcher", true, "", None);
        assert_eq!(
            paths.version_directory("1.21.120.4"),
            PathBuf::from("/opt/launcher/data/versions/1.21.120.4")
        );
        assert_eq!(
            paths.installation_directory("Main", "Survival"),
            PathBuf::from("/opt/launcher/data/installations/Main/Survival")
        );
        assert_eq!(
            paths.package_data_directory("Main", "Survival"),
            PathBuf::from("/opt/launcher/data/installations/Main/Survival/packageData")
        );
        assert_eq!(
            paths.themes_folder(),
            PathBuf::from("/opt/launcher/data/themes")
        );
    }

    #[test]
    fn prepare_creates_the_layout() {
        let mut root = std::env::temp_dir();
        root.push(format!("bedrocklauncher-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = LauncherPaths::new(&root, true, "", None);
        paths.prepare().unwrap();
        assert!(paths.versions_folder().is_dir());
        assert!(paths.profiles_folder().is_dir());
        assert!(paths.icon_cache_folder().is_dir());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn icon_cache_round_trip() {
        let mut root = std::env::temp_dir();
        root.push(format!("bedrocklauncher-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = LauncherPaths::new(&root, true, "", None);
        let source = root.join("icon.png");
        crate::util::fs::write_atomic(&source, "png").unwrap();
        let cached = paths.add_icon_to_cache(&source).unwrap();
        assert!(cached.ends_with(".png"));
        assert!(paths.icon_cache_folder().join(&cached).exists());
        assert!(paths.remove_icon_from_cache(&cached).unwrap());
        assert!(!paths.remove_icon_from_cache(&cached).unwrap());
        assert!(!paths.remove_icon_from_cache("").unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }
}
