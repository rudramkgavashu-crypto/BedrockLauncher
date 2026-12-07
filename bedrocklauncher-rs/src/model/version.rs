//! Minecraft releases known to the launcher.

use crate::model::gdk::GdkPackageIdentity;
use crate::util::text::{architecture_is_compatible, current_architecture, VersionNumber};

/// Release channel of a Minecraft build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum VersionType {
    #[default]
    Release = 0,
    Beta = 1,
    Preview = 2,
}

impl VersionType {
    pub fn from_number(value: i64) -> VersionType {
        match value {
            1 => VersionType::Beta,
            2 => VersionType::Preview,
            _ => VersionType::Release,
        }
    }

    /// Numeric value persisted in the catalogues.
    pub fn channel_number(self) -> i64 {
        self as i64
    }

    /// Stable lower-case name used in JSON and CLI output.
    pub fn as_str(self) -> &'static str {
        match self {
            VersionType::Release => "Release",
            VersionType::Beta => "Beta",
            VersionType::Preview => "Preview",
        }
    }

    pub fn parse(value: &str) -> Option<VersionType> {
        match value.trim().to_ascii_lowercase().as_str() {
            "release" | "retail" => Some(VersionType::Release),
            "beta" | "insider" => Some(VersionType::Beta),
            "preview" => Some(VersionType::Preview),
            _ => None,
        }
    }

    /// Package identity name for this channel (used by the GDK catalog and the store lookup).
    pub fn identity_name(self) -> &'static str {
        match self {
            VersionType::Preview => "Microsoft.MinecraftWindowsBeta",
            VersionType::Release | VersionType::Beta => "Microsoft.MinecraftUWP",
        }
    }

    /// Package family name (`Name_publisherId`).
    pub fn family_name(self) -> String {
        format!("{}_{}", self.identity_name(), MICROSOFT_PUBLISHER_ID)
    }

    /// Protocol the launcher uses to activate the game (`minecraft:` or `minecraft-preview:`).
    pub fn uri_scheme(self) -> &'static str {
        match self {
            VersionType::Preview => "minecraft-preview",
            _ => "minecraft",
        }
    }

    /// Folder under `%APPDATA%` where GDK builds keep their worlds and settings.
    pub fn gdk_data_folder(self) -> &'static str {
        match self {
            VersionType::Preview => "Minecraft Bedrock Preview",
            _ => "Minecraft Bedrock",
        }
    }
}

impl std::fmt::Display for VersionType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Publisher id shared by every Minecraft package family.
pub const MICROSOFT_PUBLISHER_ID: &str = "8wekyb3d8bbwe";

/// How a build is packaged and installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum PackageType {
    /// Classic appx/UWP package extracted into the versions folder.
    #[default]
    Uwp = 0,
    /// GDK/MSIXVC package downloaded and installed by Windows (Gaming Services).
    Gdk = 1,
}

impl PackageType {
    pub fn from_number(value: i64) -> PackageType {
        match value {
            1 => PackageType::Gdk,
            _ => PackageType::Uwp,
        }
    }

    pub fn number(self) -> i64 {
        self as i64
    }

    pub fn as_str(self) -> &'static str {
        match self {
            PackageType::Uwp => "UWP",
            PackageType::Gdk => "GDK",
        }
    }

    pub fn parse(value: &str) -> Option<PackageType> {
        match value.trim().to_ascii_uppercase().as_str() {
            "UWP" | "APPX" => Some(PackageType::Uwp),
            "GDK" | "MSIXVC" => Some(PackageType::Gdk),
            _ => None,
        }
    }
}

impl std::fmt::Display for PackageType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Stable ids of the synthetic "always latest" installations.
pub const LATEST_RELEASE_UUID: &str = "latest_release";
pub const LATEST_BETA_UUID: &str = "latest_beta";
pub const LATEST_PREVIEW_UUID: &str = "latest_preview";

/// The first release that shipped Creator Tools and the first preview that did. Versions older
/// than these cannot open the editor.
pub const FIRST_EDITOR_RELEASE: &str = "1.21.50";
pub const FIRST_EDITOR_PREVIEW: &str = "1.19.80.20";

/// The first channel that shipped GDK/MSIXVC packages.
pub const FIRST_GDK_VERSION: &str = "1.21.120";

/// One Minecraft build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    /// Catalog id (`uuid` in the persisted database, or a `latest_*` sentinel).
    pub uuid: String,
    /// Store package id / update id.
    pub package_id: String,
    /// Human readable version, e.g. `1.21.120.4`.
    pub name: String,
    /// Display override for custom versions (empty for store builds).
    pub custom_name: String,
    pub version_type: VersionType,
    pub architecture: String,
    pub package_type: PackageType,
    /// GDK only: the exact package the version requires.
    pub required_gdk_package: Option<GdkPackageIdentity>,
}

impl Version {
    pub fn new(
        uuid: impl Into<String>,
        package_id: impl Into<String>,
        name: impl Into<String>,
        version_type: VersionType,
        architecture: impl Into<String>,
    ) -> Version {
        Version {
            uuid: uuid.into(),
            package_id: package_id.into(),
            name: name.into(),
            custom_name: String::new(),
            version_type,
            architecture: architecture.into(),
            package_type: PackageType::Uwp,
            required_gdk_package: None,
        }
    }

    /// Marks the version as a GDK build requiring `package`.
    pub fn with_gdk_package(mut self, package: GdkPackageIdentity) -> Version {
        self.package_type = PackageType::Gdk;
        self.required_gdk_package = Some(package);
        self
    }

    pub fn with_custom_name(mut self, name: impl Into<String>) -> Version {
        self.custom_name = name.into();
        self
    }

    pub fn is_release(&self) -> bool {
        self.version_type == VersionType::Release
    }

    pub fn is_beta(&self) -> bool {
        self.version_type == VersionType::Beta
    }

    pub fn is_preview(&self) -> bool {
        self.version_type == VersionType::Preview
    }

    /// A custom version carries its own package id; store versions use the package id as uuid.
    pub fn is_custom(&self) -> bool {
        !self.uuid.is_empty() && self.uuid != self.package_id
    }

    pub fn is_gdk(&self) -> bool {
        self.package_type == PackageType::Gdk
    }

    /// Parsed version number, when the name is a four-part version.
    pub fn number(&self) -> Option<VersionNumber> {
        VersionNumber::parse_prefix(&self.name)
    }

    /// True when a package built for this architecture runs on the current machine.
    pub fn runs_on_this_machine(&self) -> bool {
        architecture_is_compatible(current_architecture(), &self.architecture)
    }

    /// Label shown in the UI, e.g. `1.21.120.4 (Preview) [GDK] [x86]`.
    pub fn display_name(&self) -> String {
        let mut label = if self.is_custom() && !self.custom_name.is_empty() {
            self.custom_name.clone()
        } else {
            self.name.clone()
        };

        match self.version_type {
            VersionType::Beta => label.push_str(" (Beta)"),
            VersionType::Preview => label.push_str(" (Preview)"),
            VersionType::Release => {}
        }

        label.push_str(&format!(" [{}]", self.package_type));

        if !self.runs_on_this_machine() {
            label.push_str(&format!(" [{}]", self.architecture));
        }

        label
    }

    /// Folder name for this version inside the `versions` directory. Prefers the readable
    /// version (`versions/1.26.33.1`) and falls back to the uuid for synthetic entries.
    pub fn folder_name(&self) -> String {
        let readable = !self.name.trim().is_empty()
            && self.name != self.uuid
            && !self.name.to_ascii_lowercase().starts_with("latest")
            && VersionNumber::parse(&self.name).is_some();

        if readable {
            crate::util::text::sanitize_file_name(&self.name)
        } else {
            crate::util::text::sanitize_file_name(&self.uuid)
        }
    }

    /// Compares toward the newest build first. Unparsable names sort after parseable ones,
    /// alphabetically descending, matching the C# `Compare`.
    pub fn compare_newest_first(&self, other: &Version) -> std::cmp::Ordering {
        match (self.number(), other.number()) {
            (Some(left), Some(right)) => right.cmp(&left),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => other.name.cmp(&self.name),
        }
    }

    /// Resolves the `latest_*` sentinel against the real newest version of that channel.
    pub fn resolve_latest(&self, catalog: &[Version]) -> Option<Version> {
        let wanted = match self.uuid.as_str() {
            LATEST_RELEASE_UUID => VersionType::Release,
            LATEST_BETA_UUID => VersionType::Beta,
            LATEST_PREVIEW_UUID => VersionType::Preview,
            _ => return None,
        };
        catalog
            .iter()
            .find(|candidate| candidate.version_type == wanted)
            .cloned()
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.display_name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::gdk::GdkPackageIdentity;

    fn sample(version_type: VersionType) -> Version {
        Version::new(
            format!("{}-uuid", version_type.as_str()),
            "Microsoft.MinecraftUWP_1.21.120.4".to_owned(),
            "1.21.120.4",
            version_type,
            "x64",
        )
    }

    #[test]
    fn enums_round_trip() {
        assert_eq!(VersionType::parse("bid"), None);
        assert_eq!(VersionType::parse("beta"), Some(VersionType::Beta));
        assert_eq!(VersionType::from_number(2), VersionType::Preview);
        assert_eq!(PackageType::parse("gdk"), Some(PackageType::Gdk));
        assert_eq!(PackageType::as_str(PackageType::Uwp), "UWP");
        assert_eq!(
            VersionType::Preview.family_name(),
            "Microsoft.MinecraftWindowsBeta_8wekyb3d8bbwe"
        );
        assert_eq!(VersionType::Release.uri_scheme(), "minecraft");
        assert_eq!(
            VersionType::Preview.gdk_data_folder(),
            "Minecraft Bedrock Preview"
        );
    }

    #[test]
    fn display_names_follow_the_original_rules() {
        assert_eq!(
            sample(VersionType::Beta).display_name(),
            "1.21.120.4 (Beta) [UWP]"
        );
        assert_eq!(
            sample(VersionType::Release).display_name(),
            "1.21.120.4 [UWP]"
        );
        let preview = sample(VersionType::Preview);
        assert_eq!(preview.display_name(), "1.21.120.4 (Preview) [UWP]");
        let custom = sample(VersionType::Release).with_custom_name("My Build");
        assert_eq!(custom.display_name(), "My Build [UWP]");
    }

    #[test]
    fn folder_names_prefer_readable_versions() {
        assert_eq!(sample(VersionType::Release).folder_name(), "1.21.120.4");
        let latest = Version::new(
            LATEST_RELEASE_UUID,
            "",
            "Latest Release",
            VersionType::Release,
            "x64",
        );
        assert_eq!(latest.folder_name(), "latest_release");
    }

    #[test]
    fn sorting_is_newest_first() {
        let older = Version::new("a", "a", "1.9.0.0", VersionType::Release, "x64");
        let newer = Version::new("b", "b", "1.10.0.0", VersionType::Release, "x64");
        assert_eq!(
            older.compare_newest_first(&newer),
            std::cmp::Ordering::Greater
        );
        let mut list = vec![older, newer];
        list.sort_by(|a, b| a.compare_newest_first(b));
        assert_eq!(list[0].name, "1.10.0.0");
    }

    #[test]
    fn latest_versions_resolve_against_the_catalog() {
        let catalog = vec![sample(VersionType::Release), sample(VersionType::Preview)];
        let latest = Version::new(
            LATEST_PREVIEW_UUID,
            "",
            "Latest Preview",
            VersionType::Preview,
            "x64",
        );
        assert_eq!(
            latest.resolve_latest(&catalog).unwrap().version_type,
            VersionType::Preview
        );
        let unknown = Version::new("x", "x", "1.0.0.0", VersionType::Release, "x64");
        assert!(unknown.resolve_latest(&catalog).is_none());
    }

    #[test]
    fn gdk_versions_carry_their_package() {
        let package = GdkPackageIdentity::new(
            "Microsoft.MinecraftUWP",
            [1, 21, 12004, 0],
            "x64",
            "8wekyb3d8bbwe",
        )
        .unwrap();
        let version = sample(VersionType::Release).with_gdk_package(package.clone());
        assert!(version.is_gdk());
        assert_eq!(version.required_gdk_package.as_ref(), Some(&package));
        assert_eq!(version.display_name(), "1.21.120.4 [GDK]");
    }
}
