//! Installations ("profiles" in the Minecraft Java launcher's terms).

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::model::gdk::{GdkPackageIdentity, InstallRecord, INSTALL_RECORD_FILE};
use crate::model::{
    Version, VersionType, LATEST_BETA_UUID, LATEST_PREVIEW_UUID, LATEST_RELEASE_UUID,
};
use crate::util::json::Json;
use crate::util::text::{sanitize_file_name, VersionNumber};
use crate::util::{fs, Timestamp};

/// How an installation tracks its version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum VersioningMode {
    LatestPreview = 0,
    LatestBeta = 1,
    LatestRelease = 2,
    #[default]
    None = 3,
}

impl VersioningMode {
    pub fn from_number(value: i64) -> VersioningMode {
        match value {
            0 => VersioningMode::LatestPreview,
            1 => VersioningMode::LatestBeta,
            2 => VersioningMode::LatestRelease,
            _ => VersioningMode::None,
        }
    }

    pub fn number(self) -> i64 {
        self as i64
    }

    /// The `latest_*` sentinel this mode tracks, if any.
    pub fn sentinel(self) -> Option<&'static str> {
        match self {
            VersioningMode::LatestRelease => Some(LATEST_RELEASE_UUID),
            VersioningMode::LatestBeta => Some(LATEST_BETA_UUID),
            VersioningMode::LatestPreview => Some(LATEST_PREVIEW_UUID),
            VersioningMode::None => None,
        }
    }
}

impl std::fmt::Display for VersioningMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            VersioningMode::LatestPreview => "LatestPreview",
            VersioningMode::LatestBeta => "LatestBeta",
            VersioningMode::LatestRelease => "LatestRelease",
            VersioningMode::None => "None",
        })
    }
}

/// Sorting applied to the installation list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InstallationSort {
    #[default]
    LatestPlayed,
    Name,
    None,
}

impl InstallationSort {
    pub fn from_number(value: i64) -> InstallationSort {
        match value {
            1 => InstallationSort::Name,
            2 => InstallationSort::None,
            _ => InstallationSort::LatestPlayed,
        }
    }

    pub fn parse(value: &str) -> Option<InstallationSort> {
        match value.trim().to_ascii_lowercase().as_str() {
            "latestplayed" | "lastplayed" => Some(InstallationSort::LatestPlayed),
            "name" => Some(InstallationSort::Name),
            "none" => Some(InstallationSort::None),
            _ => None,
        }
    }
}

/// Default icon names shipped with the launcher for the synthetic entries.
pub const LATEST_RELEASE_ICON: &str = "Grass_Block.png";
pub const LATEST_PREVIEW_ICON: &str = "Grass_Path.png";
pub const LATEST_BETA_ICON: &str = "Crafting_Table.png";
pub const FALLBACK_ICON: &str = "Furnace.png";

/// A saved, launchable Minecraft installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installation {
    pub display_name: String,
    /// Catalog uuid or a `latest_*` sentinel.
    pub version_uuid: String,
    pub icon_path: String,
    pub is_custom_icon: bool,
    pub directory_name: String,
    /// Synthetic entries (`Latest Release`, `Latest Preview`) cannot be edited or deleted.
    pub read_only: bool,
    pub versioning_mode: VersioningMode,
    pub last_played: Timestamp,
    pub installation_uuid: String,
}

impl Installation {
    /// A regular installation of `version_uuid`.
    pub fn new(display_name: impl Into<String>, version_uuid: impl Into<String>) -> Installation {
        let display_name = display_name.into();
        Installation {
            directory_name: sanitize_file_name(&display_name),
            display_name,
            version_uuid: version_uuid.into(),
            icon_path: FALLBACK_ICON.to_owned(),
            is_custom_icon: false,
            read_only: false,
            versioning_mode: VersioningMode::None,
            last_played: Timestamp::EPOCH,
            installation_uuid: random_uuid(),
        }
    }

    /// The read-only entries every profile gets, matching `BLProfileList.Validate()`.
    pub fn latest_release() -> Installation {
        Installation {
            display_name: "Latest Release".to_owned(),
            directory_name: "Latest Release".to_owned(),
            version_uuid: LATEST_RELEASE_UUID.to_owned(),
            versioning_mode: VersioningMode::LatestRelease,
            icon_path: LATEST_RELEASE_ICON.to_owned(),
            is_custom_icon: false,
            read_only: true,
            last_played: Timestamp::EPOCH,
            installation_uuid: LATEST_RELEASE_UUID.to_owned(),
        }
    }

    pub fn latest_preview() -> Installation {
        Installation {
            display_name: "Latest Preview".to_owned(),
            directory_name: "Latest Preview".to_owned(),
            version_uuid: LATEST_PREVIEW_UUID.to_owned(),
            versioning_mode: VersioningMode::LatestPreview,
            icon_path: LATEST_PREVIEW_ICON.to_owned(),
            is_custom_icon: false,
            read_only: true,
            last_played: Timestamp::EPOCH,
            installation_uuid: LATEST_PREVIEW_UUID.to_owned(),
        }
    }

    /// Deep copy with a fresh installation uuid, optionally renamed (C# `Clone`).
    pub fn duplicate(&self, new_name: Option<&str>) -> Installation {
        let mut clone = self.clone();
        clone.installation_uuid = random_uuid();
        clone.read_only = false;
        if let Some(name) = new_name {
            if !name.trim().is_empty() {
                clone.display_name = name.to_owned();
                clone.directory_name = sanitize_file_name(name);
            }
        }
        clone
    }

    /// Name shown in the UI. Synthetic entries are labelled by their mode.
    pub fn display_label(&self) -> String {
        if self.read_only {
            match self.versioning_mode {
                VersioningMode::LatestRelease => return "Latest Release".to_owned(),
                VersioningMode::LatestPreview => return "Latest Preview".to_owned(),
                _ => {}
            }
        }
        if self.display_name.trim().is_empty() {
            "Unnamed Installation".to_owned()
        } else {
            self.display_name.clone()
        }
    }

    /// Folder name inside the profile directory.
    pub fn directory_label(&self) -> String {
        if self.directory_name.trim().is_empty() {
            sanitize_file_name(&self.display_name)
        } else {
            self.directory_name.clone()
        }
    }

    /// The version this installation points at, resolved against a catalogue.
    pub fn resolve<'a>(&self, catalog: &'a [Version]) -> Option<&'a Version> {
        if let Some(sentinel) = self.versioning_mode.sentinel() {
            let wanted = match sentinel {
                LATEST_RELEASE_UUID => VersionType::Release,
                LATEST_PREVIEW_UUID => VersionType::Preview,
                _ => VersionType::Beta,
            };
            return catalog
                .iter()
                .find(|version| version.version_type == wanted);
        }
        catalog
            .iter()
            .find(|version| version.uuid == self.version_uuid)
    }

    /// Version name shown next to the installation (`???` until the catalogue has loaded).
    pub fn version_name(&self, catalog: &[Version]) -> String {
        self.resolve(catalog)
            .map(|version| version.name.clone())
            .unwrap_or_else(|| "???".to_owned())
    }

    /// Icon file name. Custom icons live in the launcher's cache folder; others ship with it.
    pub fn icon_file(&self) -> &str {
        if self.icon_path.trim().is_empty() {
            FALLBACK_ICON
        } else {
            &self.icon_path
        }
    }

    /// The folder holding the installation inside a profile directory.
    pub fn game_directory(&self, profile_directory: &Path) -> PathBuf {
        profile_directory.join(self.directory_label())
    }

    /// True when the game files for this installation are present.
    ///
    /// * UWP builds are installed when `Minecraft.Windows.exe` plus either `AppxManifest.xml`
    ///   or `MicrosoftGame.Config` exists.
    /// * GDK builds are installed when the downloaded `.msixvc` package is present, or the
    ///   install record documents exactly the required package.
    pub fn is_installed(&self, profile_directory: &Path, version: Option<&Version>) -> bool {
        let version = match version {
            Some(version) => version,
            None => return false,
        };
        let directory = self.game_directory(profile_directory);
        has_playable_files(&directory, version)
    }

    /// Serialises to the C# profile JSON layout.
    pub fn to_json(&self) -> Json {
        crate::util::json::object([
            ("DisplayName", Json::from(self.display_name.as_str())),
            ("VersionUUID", Json::from(self.version_uuid.as_str())),
            ("IconPath", Json::from(self.icon_path.as_str())),
            ("IsCustomIcon", Json::from(self.is_custom_icon)),
            ("DirectoryName", Json::from(self.directory_name.as_str())),
            ("ReadOnly", Json::from(self.read_only)),
            ("VersioningMode", Json::from(self.versioning_mode.number())),
            ("LastPlayed", Json::from(self.last_played.to_iso8601())),
            (
                "InstallationUUID",
                Json::from(self.installation_uuid.as_str()),
            ),
        ])
    }

    /// Reads a profile entry. Missing optional members fall back to defaults; a malformed
    /// member is an error so a typo never silently renames an installation.
    pub fn from_json(json: &Json) -> Result<Installation> {
        let display_name = json.str_or("DisplayName", "")?.to_owned();

        let installation_uuid = match json.opt_str("InstallationUUID")? {
            Some(uuid) if !uuid.trim().is_empty() => uuid.to_owned(),
            _ => random_uuid(),
        };

        let last_played = match json.opt_str("LastPlayed")? {
            Some(text) => Timestamp::parse_iso8601(text).unwrap_or(Timestamp::EPOCH),
            None => Timestamp::EPOCH,
        };

        Ok(Installation {
            directory_name: json.str_or("DirectoryName", "")?.to_owned(),
            version_uuid: json.str_or("VersionUUID", "")?.to_owned(),
            icon_path: json.str_or("IconPath", FALLBACK_ICON)?.to_owned(),
            is_custom_icon: json.bool_or("IsCustomIcon", false)?,
            read_only: json.bool_or("ReadOnly", false)?,
            versioning_mode: VersioningMode::from_number(json.i64_or("VersioningMode", 3)?),
            last_played,
            display_name,
            installation_uuid,
        })
    }
}

/// Checks whether a version directory holds playable game files.
pub fn has_playable_files(directory: &Path, version: &Version) -> bool {
    if version.package_type == crate::model::PackageType::Gdk {
        let package = match &version.required_gdk_package {
            Some(package) => package,
            None => return false,
        };
        let package_file = directory.join(package.package_file_name());
        if matches!(std::fs::metadata(&package_file), Ok(metadata) if metadata.len() > 0) {
            return true;
        }
        return read_install_record(directory)
            .map(|record| record.documents(package))
            .unwrap_or(false);
    }

    directory.join("Minecraft.Windows.exe").exists()
        && (directory.join("AppxManifest.xml").exists()
            || directory.join("MicrosoftGame.Config").exists())
}

/// Reads `metadata.json` from a version directory, if it is a valid GDK install record.
pub fn read_install_record(directory: &Path) -> Option<InstallRecord> {
    let text = fs::read_to_string_if_exists(directory.join(INSTALL_RECORD_FILE)).ok()??;
    let json = Json::parse(&text).ok()?;
    InstallRecord::from_json(&json)
}

/// Writes the GDK install record.
pub fn write_install_record(directory: &Path, record: &InstallRecord) -> Result<()> {
    fs::write_atomic(
        directory.join(INSTALL_RECORD_FILE),
        &record.to_json().to_pretty(),
    )
}

/// Path of the downloaded GDK package for a version directory.
pub fn gdk_package_path(directory: &Path, package: &GdkPackageIdentity) -> PathBuf {
    directory.join(package.package_file_name())
}

/// Creates a version-4 style random UUID string from the current time and process id.
///
/// The C# launcher used `Guid.NewGuid()`; identities only need to be unique within one profile
/// file, so mixing the clock, the process id and an atomic counter is sufficient here and keeps
/// the crate dependency-free.
pub fn random_uuid() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id() as u64;

    let mut seed = Vec::with_capacity(24);
    seed.extend_from_slice(&nanos.to_le_bytes());
    seed.extend_from_slice(&counter.to_le_bytes());
    seed.extend_from_slice(&pid.to_le_bytes());
    let digest = crate::util::hash::md5(&seed);
    let uuid = crate::util::hash::guid_from_md5(digest);

    // Force the RFC 4122 version 4 / variant bits (positions are pure ASCII hex digits, so
    // rebuilding the string is safe and needs no unsafe code).
    let mut chars: Vec<char> = uuid.chars().collect();
    if chars.len() == 36 {
        chars[14] = '4';
        chars[19] = match chars[19] {
            '8'..='b' => '8',
            _ => '9',
        };
    }
    chars.into_iter().collect()
}

/// True when two installations refer to the same version definition.
pub fn same_version(left: &Version, right: &Version) -> bool {
    left.uuid == right.uuid || (left.name == right.name && left.package_type == right.package_type)
}

/// Compares version names for equality, tolerating an unparsable store name.
pub fn version_names_equal(left: &str, right: &str) -> bool {
    match (
        VersionNumber::parse_prefix(left),
        VersionNumber::parse_prefix(right),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => left.eq_ignore_ascii_case(right),
    }
}

/// Maps an error from a launch attempt into a user facing message.
pub fn launch_error_message(error: &Error) -> String {
    format!("The game could not be launched: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{PackageType, Version};
    use std::fs;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "bedrocklauncher-inst-{}-{}",
            std::process::id(),
            name
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn installations_round_trip_through_json() {
        let mut installation = Installation::new("My World", "uuid-1");
        installation.last_played = Timestamp::parse_iso8601("2025-01-02T03:04:05Z").unwrap();
        let json = Json::parse(&installation.to_json().to_pretty()).unwrap();
        assert_eq!(Installation::from_json(&json).unwrap(), installation);
    }

    #[test]
    fn defaults_are_applied_for_missing_members() {
        let json = Json::parse(r#"{"DisplayName":"Bare"}"#).unwrap();
        let installation = Installation::from_json(&json).unwrap();
        assert_eq!(installation.display_name, "Bare");
        assert_eq!(installation.versioning_mode, VersioningMode::None);
        assert!(!installation.installation_uuid.is_empty());
        assert_eq!(installation.icon_path, FALLBACK_ICON);
        assert_eq!(installation.last_played, Timestamp::EPOCH);
    }

    #[test]
    fn malformed_members_are_errors() {
        let json = Json::parse(r#"{"DisplayName":5}"#).unwrap();
        assert!(Installation::from_json(&json).is_err());
    }

    #[test]
    fn latest_entries_are_synthetic() {
        let release = Installation::latest_release();
        assert!(release.read_only);
        assert_eq!(release.display_label(), "Latest Release");
        assert_eq!(release.installation_uuid, LATEST_RELEASE_UUID);

        let catalog = vec![
            Version::new("r", "p", "1.21.120.4", VersionType::Release, "x64"),
            Version::new("p1", "p", "1.21.130.20", VersionType::Preview, "x64"),
        ];
        assert_eq!(release.resolve(&catalog).unwrap().name, "1.21.120.4");
        assert_eq!(
            Installation::latest_preview()
                .resolve(&catalog)
                .unwrap()
                .name,
            "1.21.130.20"
        );
    }

    #[test]
    fn unresolved_versions_report_placeholder() {
        let installation = Installation::new("x", "missing");
        assert_eq!(installation.version_name(&[]), "???");
    }

    #[test]
    fn duplicates_get_new_uuids() {
        let original = Installation::new("One", "v");
        let copy = original.duplicate(Some("Two"));
        assert_ne!(copy.installation_uuid, original.installation_uuid);
        assert_eq!(copy.display_name, "Two");
        assert_eq!(copy.directory_name, "Two");
        assert!(!copy.read_only);
    }

    #[test]
    fn directory_names_are_sanitised() {
        let installation = Installation::new("a/b:c", "v");
        assert_eq!(installation.directory_name, "a_b_c");
        let unnamed = Installation::new("", "v");
        assert_eq!(unnamed.display_label(), "Unnamed Installation");
    }

    #[test]
    fn uwp_install_detection() {
        let root = scratch("uwp");
        let version = Version::new("u", "u", "1.21.1.0", VersionType::Release, "x64");
        let installation = Installation::new("Test", "u");
        assert!(!installation.is_installed(&root, Some(&version)));

        let directory = installation.game_directory(&root);
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("Minecraft.Windows.exe"), b"x").unwrap();
        assert!(!installation.is_installed(&root, Some(&version)));
        fs::write(directory.join("AppxManifest.xml"), b"<Package/>").unwrap();
        assert!(installation.is_installed(&root, Some(&version)));
        assert!(!installation.is_installed(&root, None));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gdk_install_detection() {
        let root = scratch("gdk");
        let package = GdkPackageIdentity::new(
            "Microsoft.MinecraftUWP",
            [1, 21, 12004, 0],
            "x64",
            "8wekyb3d8bbwe",
        )
        .unwrap();
        let mut version = Version::new("g", "g", "1.21.120.4", VersionType::Release, "x64");
        version.package_type = PackageType::Gdk;
        version.required_gdk_package = Some(package.clone());
        let installation = Installation::new("Gdk", "g");
        let directory = installation.game_directory(&root);
        fs::create_dir_all(&directory).unwrap();

        // A GDK version without a resolvable package is never installed.
        let mut unresolved = version.clone();
        unresolved.required_gdk_package = None;
        assert!(!installation.is_installed(&root, Some(&unresolved)));

        // Empty package files do not count.
        fs::write(directory.join(package.package_file_name()), b"").unwrap();
        assert!(!installation.is_installed(&root, Some(&version)));

        fs::write(directory.join(package.package_file_name()), b"PACKAGE").unwrap();
        assert!(installation.is_installed(&root, Some(&version)));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gdk_install_records_validate() {
        let root = scratch("gdk-record");
        let package = GdkPackageIdentity::new(
            "Microsoft.MinecraftUWP",
            [1, 21, 12004, 0],
            "x64",
            "8wekyb3d8bbwe",
        )
        .unwrap();
        let mut version = Version::new("g", "g", "1.21.120.4", VersionType::Release, "x64");
        version.package_type = PackageType::Gdk;
        version.required_gdk_package = Some(package.clone());
        let installation = Installation::new("Gdk", "g");
        let directory = installation.game_directory(&root);
        fs::create_dir_all(&directory).unwrap();

        let record = InstallRecord::new(&version, &package, &package, "C:\\x", "sha");
        write_install_record(&directory, &record).unwrap();
        assert!(installation.is_installed(&root, Some(&version)));
        assert!(read_install_record(&directory).is_some());

        // A record for another package does not count.
        let other = GdkPackageIdentity::new(
            "Microsoft.MinecraftUWP",
            [1, 21, 12005, 0],
            "x64",
            "8wekyb3d8bbwe",
        )
        .unwrap();
        let mut version2 = version.clone();
        version2.required_gdk_package = Some(other);
        assert!(!installation.is_installed(&root, Some(&version2)));

        // Corrupt records read as "no record".
        fs::write(directory.join(INSTALL_RECORD_FILE), b"{").unwrap();
        assert!(read_install_record(&directory).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn random_uuids_are_unique_and_well_formed() {
        let a = random_uuid();
        let b = random_uuid();
        assert_ne!(a, b);
        assert!(crate::util::hash::is_uuid(&a));
        assert_eq!(&a[14..15], "4");
    }

    #[test]
    fn version_modes_map_to_sentinels() {
        assert_eq!(
            VersioningMode::LatestRelease.sentinel(),
            Some(LATEST_RELEASE_UUID)
        );
        assert_eq!(VersioningMode::None.sentinel(), None);
        assert_eq!(
            VersioningMode::from_number(2),
            VersioningMode::LatestRelease
        );
        assert_eq!(InstallationSort::from_number(1), InstallationSort::Name);
        assert_eq!(
            InstallationSort::parse("latestplayed"),
            Some(InstallationSort::LatestPlayed)
        );
        assert_eq!(InstallationSort::parse("nope"), None);
    }

    #[test]
    fn name_comparison_tolerates_store_suffixes() {
        assert!(version_names_equal("1.21.120.4", "1.21.120.4.0"));
        assert!(version_names_equal("Custom", "custom"));
        assert!(!version_names_equal("Custom", "Other"));
    }
}
