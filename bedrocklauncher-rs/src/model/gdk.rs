//! GDK package identities and the install record written next to a version.

use crate::error::{Error, Result};
use crate::util::json::Json;
use crate::util::text::{is_game_architecture, VersionNumber};
use crate::util::Timestamp;

/// Extension of a GDK package file.
pub const MSIXVC_EXTENSION: &str = ".msixvc";

/// Name of the audit file written after Windows installed a GDK package.
pub const INSTALL_RECORD_FILE: &str = "metadata.json";

/// A Windows package identity: `Name_Version_Architecture__PublisherId`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GdkPackageIdentity {
    name: String,
    version: VersionNumber,
    architecture: String,
    publisher_id: String,
}

impl GdkPackageIdentity {
    /// Validates and normalises the parts. The architecture is lower-cased and the publisher id
    /// too, exactly like the C# constructor.
    pub fn new(
        name: impl Into<String>,
        version: [u64; 4],
        architecture: impl AsRef<str>,
        publisher_id: impl AsRef<str>,
    ) -> Result<GdkPackageIdentity> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(Error::invalid("package name is required"));
        }
        let architecture = architecture.as_ref().trim().to_ascii_lowercase();
        if architecture.is_empty() {
            return Err(Error::invalid("package architecture is required"));
        }
        let publisher_id = publisher_id.as_ref().trim().to_ascii_lowercase();
        if publisher_id.is_empty() {
            return Err(Error::invalid("package publisher id is required"));
        }
        Ok(GdkPackageIdentity {
            name: name.trim().to_owned(),
            version: VersionNumber::new(version),
            architecture,
            publisher_id,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn version(&self) -> &VersionNumber {
        &self.version
    }

    pub fn architecture(&self) -> &str {
        &self.architecture
    }

    pub fn publisher_id(&self) -> &str {
        &self.publisher_id
    }

    /// `Name_publisherId`.
    pub fn family_name(&self) -> String {
        format!("{}_{}", self.name, self.publisher_id)
    }

    /// `Name_Version_Architecture__PublisherId` (the full name Windows uses).
    pub fn full_name(&self) -> String {
        format!(
            "{}_{}_{}__{}",
            self.name, self.version, self.architecture, self.publisher_id
        )
    }

    /// File name of the downloaded package: `<full_name>.msixvc`.
    pub fn package_file_name(&self) -> String {
        format!("{}{}", self.full_name(), MSIXVC_EXTENSION)
    }

    pub fn is_same_family(&self, family_name: &str) -> bool {
        !family_name.trim().is_empty()
            && self.family_name().eq_ignore_ascii_case(family_name.trim())
    }

    /// Parses a full name. Resource packages (non-empty resource id) and neutral/bundle
    /// identities are rejected: a GDK game package is always architecture specific.
    pub fn parse(full_name: &str) -> Option<GdkPackageIdentity> {
        let trimmed = full_name.trim();
        if trimmed.is_empty() {
            return None;
        }
        let parts: Vec<&str> = trimmed.split('_').collect();
        if parts.len() != 5 {
            return None;
        }
        if parts[0].trim().is_empty() {
            return None;
        }
        // parts[3] is the resource id: must be empty for a game package.
        if !parts[3].is_empty() {
            return None;
        }
        let version = VersionNumber::parse(parts[1])?;
        if !is_game_architecture(parts[2]) {
            return None;
        }
        if parts[4].trim().is_empty() {
            return None;
        }
        GdkPackageIdentity::new(parts[0], version.parts(), parts[2], parts[4]).ok()
    }

    /// Parses the identity from a CDN resource URL (`.../Microsoft.MinecraftUWP_..._x64__8wekyb3d8bbwe.msixvc`).
    pub fn parse_from_url(url: &str) -> Option<GdkPackageIdentity> {
        let path = url_path(url)?;
        let file_name = path.rsplit('/').next()?;
        let lower = file_name.to_ascii_lowercase();
        if !lower.ends_with(MSIXVC_EXTENSION) {
            return None;
        }
        let stem = &file_name[..file_name.len() - MSIXVC_EXTENSION.len()];
        GdkPackageIdentity::parse(stem)
    }
}

/// Extracts the path component of an absolute URL without pulling in a URL crate.
fn url_path(url: &str) -> Option<&str> {
    let scheme_end = url.find("://")?;
    let rest = &url[scheme_end + 3..];
    // Drop query and fragment.
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    match rest.find('/') {
        Some(index) => Some(&rest[index..]),
        None => None,
    }
}

impl std::fmt::Display for GdkPackageIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.full_name())
    }
}

impl std::str::FromStr for GdkPackageIdentity {
    type Err = Error;

    fn from_str(text: &str) -> Result<GdkPackageIdentity> {
        GdkPackageIdentity::parse(text)
            .ok_or_else(|| Error::invalid(format!("'{text}' is not a package full name")))
    }
}

/// The audit record the launcher writes to `versions/<version>/metadata.json` after Windows
/// installed (and the launcher validated) the exact package a GDK version requires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallRecord {
    pub minecraft_version: String,
    pub version_uuid: String,
    pub version_type: String,
    pub package_type: String,
    pub required_package_full_name: String,
    pub installed_package_full_name: String,
    pub package_family_name: String,
    pub architecture: String,
    pub install_location: String,
    pub launch_helper_sha256: String,
    pub installed_via: String,
    pub validated_utc: String,
}

impl InstallRecord {
    /// Builds a record for a successful install. `installed` should equal `required`; the caller
    /// (the package manager) only writes the record after that validation.
    pub fn new(
        version: &crate::model::Version,
        required: &GdkPackageIdentity,
        installed: &GdkPackageIdentity,
        install_location: impl Into<String>,
        launch_helper_sha256: impl Into<String>,
    ) -> InstallRecord {
        InstallRecord {
            minecraft_version: version.name.clone(),
            version_uuid: version.uuid.clone(),
            version_type: version.version_type.as_str().to_owned(),
            package_type: "GDK".to_owned(),
            required_package_full_name: required.full_name(),
            installed_package_full_name: installed.full_name(),
            package_family_name: installed.family_name(),
            architecture: installed.architecture().to_owned(),
            install_location: install_location.into(),
            launch_helper_sha256: launch_helper_sha256.into(),
            installed_via: "Windows/GamingServices".to_owned(),
            validated_utc: Timestamp::now().to_iso8601(),
        }
    }

    pub fn to_json(&self) -> Json {
        crate::util::json::object([
            (
                "MinecraftVersion",
                Json::from(self.minecraft_version.as_str()),
            ),
            ("VersionUuid", Json::from(self.version_uuid.as_str())),
            ("VersionType", Json::from(self.version_type.as_str())),
            ("PackageType", Json::from(self.package_type.as_str())),
            (
                "RequiredPackageFullName",
                Json::from(self.required_package_full_name.as_str()),
            ),
            (
                "InstalledPackageFullName",
                Json::from(self.installed_package_full_name.as_str()),
            ),
            (
                "PackageFamilyName",
                Json::from(self.package_family_name.as_str()),
            ),
            ("Architecture", Json::from(self.architecture.as_str())),
            (
                "InstallLocation",
                Json::from(self.install_location.as_str()),
            ),
            (
                "LaunchHelperSha256",
                Json::from(self.launch_helper_sha256.as_str()),
            ),
            ("InstalledVia", Json::from(self.installed_via.as_str())),
            ("ValidatedUtc", Json::from(self.validated_utc.as_str())),
        ])
    }

    /// Reads a record, returning `None` for anything that is not a GDK record with a parsable
    /// installed package (same contract as `GdkInstallRecord.TryRead`).
    pub fn from_json(json: &Json) -> Option<InstallRecord> {
        let package_type = json
            .get("PackageType")
            .or_else(|| json.get_ignore_case("packageType"))
            .and_then(|value| match value {
                Json::String(text) => Some(text.clone()),
                _ => None,
            })?;
        if !package_type.eq_ignore_ascii_case("GDK") {
            return None;
        }

        let text = |key: &str| -> Option<String> {
            json.get_ignore_case(key).and_then(|value| match value {
                Json::String(text) => Some(text.clone()),
                _ => None,
            })
        };

        // Records written before the GDK catalogue existed only carry `packageFullName`.
        let installed = text("InstalledPackageFullName")
            .or_else(|| text("packageFullName"))
            .and_then(|full_name| GdkPackageIdentity::parse(&full_name))?;

        Some(InstallRecord {
            minecraft_version: text("MinecraftVersion").unwrap_or_default(),
            version_uuid: text("VersionUuid").unwrap_or_default(),
            version_type: text("VersionType").unwrap_or_default(),
            package_type: "GDK".to_owned(),
            required_package_full_name: text("RequiredPackageFullName").unwrap_or_default(),
            installed_package_full_name: installed.full_name(),
            package_family_name: text("PackageFamilyName")
                .unwrap_or_else(|| installed.family_name()),
            architecture: text("Architecture")
                .unwrap_or_else(|| installed.architecture().to_owned()),
            install_location: text("InstallLocation").unwrap_or_default(),
            launch_helper_sha256: text("LaunchHelperSha256").unwrap_or_default(),
            installed_via: text("InstalledVia")
                .unwrap_or_else(|| "Windows/GamingServices".to_owned()),
            validated_utc: text("ValidatedUtc").unwrap_or_default(),
        })
    }

    /// True when the record documents exactly the given package.
    pub fn documents(&self, package: &GdkPackageIdentity) -> bool {
        GdkPackageIdentity::parse(&self.installed_package_full_name)
            .map(|parsed| &parsed == package)
            .unwrap_or(false)
    }
}

/// Result of classifying a package by its identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageClassification {
    Unresolved,
    Uwp,
    Gdk,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Version, VersionType};

    #[test]
    fn identities_format_and_parse() {
        let identity = GdkPackageIdentity::new(
            "Microsoft.MinecraftUWP",
            [1, 21, 12004, 0],
            "X64",
            "8WEKYB3D8BBWE",
        )
        .unwrap();
        assert_eq!(identity.architecture(), "x64");
        assert_eq!(identity.publisher_id(), "8wekyb3d8bbwe");
        assert_eq!(
            identity.full_name(),
            "Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe"
        );
        assert_eq!(
            identity.family_name(),
            "Microsoft.MinecraftUWP_8wekyb3d8bbwe"
        );
        assert_eq!(
            identity.package_file_name(),
            "Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc"
        );

        let parsed = GdkPackageIdentity::parse(&identity.full_name()).unwrap();
        assert_eq!(parsed, identity);
        assert!(identity.is_same_family("Microsoft.MinecraftUWP_8wekyb3d8bbwe"));
        assert!(!identity.is_same_family("Microsoft.MinecraftWindowsBeta_8wekyb3d8bbwe"));
    }

    #[test]
    fn invalid_identities_are_rejected() {
        // Resource package (non-empty resource id).
        assert!(GdkPackageIdentity::parse(
            "Microsoft.MinecraftUWP_1.21.12004.0_x64_scale-100_8wekyb3d8bbwe"
        )
        .is_none());
        // Neutral architecture.
        assert!(GdkPackageIdentity::parse(
            "Microsoft.MinecraftUWP_1.21.12004.0_neutral__8wekyb3d8bbwe"
        )
        .is_none());
        // Wrong field count / three-part version.
        assert!(
            GdkPackageIdentity::parse("Microsoft.MinecraftUWP_1.21_x64__8wekyb3d8bbwe").is_none()
        );
        assert!(GdkPackageIdentity::parse("").is_none());
        assert!(GdkPackageIdentity::new("", [1, 0, 0, 0], "x64", "pub").is_err());
        assert!(GdkPackageIdentity::new("n", [1, 0, 0, 0], " ", "pub").is_err());
    }

    #[test]
    fn identities_parse_from_cdn_urls() {
        let url = "http://assets1.xboxlive.com/dlp/abc/Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc?x=1";
        let identity = GdkPackageIdentity::parse_from_url(url).unwrap();
        assert_eq!(identity.architecture(), "x64");
        assert!(GdkPackageIdentity::parse_from_url("http://cdn/file.zip").is_none());
        assert!(GdkPackageIdentity::parse_from_url("not a url").is_none());
    }

    #[test]
    fn install_record_round_trips() {
        let package = GdkPackageIdentity::new(
            "Microsoft.MinecraftUWP",
            [1, 21, 12004, 0],
            "x64",
            "8wekyb3d8bbwe",
        )
        .unwrap();
        let mut version = Version::new("uuid-1", "pkg", "1.21.120.4", VersionType::Release, "x64");
        version.package_type = crate::model::PackageType::Gdk;
        version.required_gdk_package = Some(package.clone());

        let record = InstallRecord::new(&version, &package, &package, "C:\\games", "deadbeef");
        let json = Json::parse(&record.to_json().to_pretty()).unwrap();
        let parsed = InstallRecord::from_json(&json).unwrap();
        // The timestamp is generated when the record is created, so compare the stable parts.
        assert_eq!(
            parsed.installed_package_full_name,
            record.installed_package_full_name
        );
        assert_eq!(parsed.minecraft_version, "1.21.120.4");
        assert!(parsed.documents(&package));
    }

    #[test]
    fn legacy_records_are_read() {
        let json = Json::parse(
            r#"{"PackageType":"gdk","packageFullName":"Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe"}"#,
        )
        .unwrap();
        let record = InstallRecord::from_json(&json).unwrap();
        assert_eq!(record.package_type, "GDK");
        assert_eq!(record.installed_via, "Windows/GamingServices");

        let uwp = Json::parse(r#"{"PackageType":"UWP"}"#).unwrap();
        assert!(InstallRecord::from_json(&uwp).is_none());
        let broken = Json::parse(r#"{"PackageType":"GDK","packageFullName":"junk"}"#).unwrap();
        assert!(InstallRecord::from_json(&broken).is_none());
    }

    #[test]
    fn from_str_reports_errors() {
        assert!("junk".parse::<GdkPackageIdentity>().is_err());
        assert!("Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe"
            .parse::<GdkPackageIdentity>()
            .is_ok());
    }
}
