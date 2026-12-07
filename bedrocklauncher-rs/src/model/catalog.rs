//! Version catalogs: the on-disk shape of `winstore_versions.json`, `gdk_versions.json`,
//! `community_versions.json` and `gdk_links_versions.json`.
//!
//! Each catalogue is a JSON array of entries. The first five fields are positional and match the
//! C# `VersionInfoJson` layout exactly:
//!
//! ```text
//! [ "1.21.120.4", "c2f1...uuid", 0, "x64", 1, "Microsoft..._x64__8wekyb3d8bbwe", ["http://..."] ]
//!    version       uuid         type  arch  pkg  GDK identity (optional)             urls (optional)
//! ```
//!
//! Reading is tolerant (old four-field rows are treated as UWP builds); writing always emits the
//! full layout.

use std::collections::BTreeSet;

use crate::error::{Error, Result};
use crate::model::gdk::GdkPackageIdentity;
use crate::model::{PackageType, Version, VersionType};
use crate::util::hash::stable_uuid;
use crate::util::json::Json;
use crate::util::text::{normalize_architecture, VersionNumber};

/// How an incoming GDK discovery was merged into the catalogue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GdkMergeResult {
    Added,
    Unchanged,
    ResourcesAdded,
    IdentityConflict,
    Rejected,
}

/// One catalogue row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEntry {
    pub version: String,
    pub uuid: String,
    pub version_type: VersionType,
    pub architecture: String,
    pub package_type: PackageType,
    /// GDK only: full name of the exact package this version requires.
    pub package_identity: Option<String>,
    /// GDK only: CDN resources whose file name is exactly `package_identity`.
    pub download_urls: Vec<String>,
}

impl CatalogEntry {
    pub fn new(
        version: impl Into<String>,
        uuid: impl Into<String>,
        version_type: VersionType,
        architecture: impl Into<String>,
    ) -> CatalogEntry {
        CatalogEntry {
            version: version.into(),
            uuid: uuid.into(),
            version_type,
            architecture: normalize_architecture(&architecture.into()),
            package_type: PackageType::Uwp,
            package_identity: None,
            download_urls: Vec::new(),
        }
    }

    pub fn gdk(
        version: impl Into<String>,
        uuid: impl Into<String>,
        version_type: VersionType,
        architecture: impl Into<String>,
        identity: &GdkPackageIdentity,
        urls: Vec<String>,
    ) -> CatalogEntry {
        CatalogEntry {
            version: version.into(),
            uuid: uuid.into(),
            version_type,
            architecture: normalize_architecture(&architecture.into()),
            package_type: PackageType::Gdk,
            package_identity: Some(identity.full_name()),
            download_urls: urls,
        }
    }

    /// Builds the row for a UWP build discovered through the store/update APIs.
    pub fn for_uwp(
        version: impl Into<String>,
        update_id: impl Into<String>,
        version_type: VersionType,
        architecture: impl Into<String>,
    ) -> CatalogEntry {
        CatalogEntry::new(version, update_id, version_type, architecture)
    }

    /// Parses one positional element.
    pub fn from_json(item: &Json) -> Option<CatalogEntry> {
        let fields = item.as_array();
        if fields.len() < 3 {
            return None;
        }
        let text = |index: usize| -> Option<String> {
            match fields.get(index) {
                Some(Json::String(value)) => Some(value.clone()),
                Some(Json::Number(value)) => Some(crate::util::json::format_number(*value)),
                _ => None,
            }
        };
        let number = |index: usize| -> Option<f64> {
            match fields.get(index) {
                Some(Json::Number(value)) => Some(*value),
                Some(Json::String(value)) => value.parse().ok(),
                _ => None,
            }
        };

        let version = text(0)?;
        let uuid = text(1)?;
        if version.trim().is_empty() || uuid.trim().is_empty() {
            return None;
        }

        let version_type = VersionType::from_number(number(2).unwrap_or(0.0) as i64);
        let architecture = text(3)
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "x64".to_owned());
        // Old rows only had four fields; they are UWP builds.
        let package_type = PackageType::from_number(number(4).unwrap_or(0.0) as i64);

        let (package_identity, download_urls) = if package_type == PackageType::Gdk {
            let identity = text(5).filter(|value| !value.trim().is_empty());
            let urls = match fields.get(6) {
                Some(Json::Array(urls)) => urls
                    .iter()
                    .filter_map(|url| match url {
                        Json::String(text) if !text.trim().is_empty() => Some(text.clone()),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            (identity, urls)
        } else {
            (None, Vec::new())
        };

        Some(CatalogEntry {
            version,
            uuid,
            version_type,
            architecture: normalize_architecture(&architecture),
            package_type,
            package_identity,
            download_urls,
        })
    }

    pub fn to_json(&self) -> Json {
        let mut fields = vec![
            Json::from(self.version.as_str()),
            Json::from(self.uuid.as_str()),
            Json::from(self.version_type.channel_number()),
            Json::from(self.architecture.as_str()),
            Json::from(self.package_type.number()),
        ];
        if self.package_type == PackageType::Gdk {
            fields.push(Json::from(
                self.package_identity.clone().unwrap_or_default(),
            ));
            fields.push(Json::Array(
                self.download_urls
                    .iter()
                    .map(|url| Json::from(url.as_str()))
                    .collect(),
            ));
        }
        Json::Array(fields)
    }

    /// The required GDK package, parsed from the persisted identity.
    pub fn required_package(&self) -> Option<GdkPackageIdentity> {
        if self.package_type != PackageType::Gdk {
            return None;
        }
        self.package_identity
            .as_deref()
            .and_then(GdkPackageIdentity::parse)
    }

    /// The row as a launchable [`Version`].
    pub fn to_version(&self) -> Version {
        Version {
            uuid: self.uuid.clone(),
            package_id: self.uuid.clone(),
            name: self.version.clone(),
            custom_name: String::new(),
            version_type: self.version_type,
            architecture: self.architecture.clone(),
            package_type: self.package_type,
            required_gdk_package: self.required_package(),
        }
    }

    /// Keeps only resources whose file name is exactly `identity`, removing duplicates
    /// (case-insensitive), preserving order.
    pub fn filter_urls_for_identity(urls: &[String], identity: &GdkPackageIdentity) -> Vec<String> {
        let mut seen = BTreeSet::new();
        urls.iter()
            .filter(|url| {
                GdkPackageIdentity::parse_from_url(url)
                    .map(|parsed| &parsed == identity)
                    .unwrap_or(false)
            })
            .filter(|url| seen.insert(url.to_ascii_lowercase()))
            .cloned()
            .collect()
    }
}

/// An ordered, de-duplicated catalogue.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VersionCatalog {
    entries: Vec<CatalogEntry>,
}

impl VersionCatalog {
    pub fn new() -> VersionCatalog {
        VersionCatalog {
            entries: Vec::new(),
        }
    }

    pub fn entries(&self) -> &[CatalogEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Adds an entry unless the same uuid/package type is already present (the C# rule).
    /// Returns true when the entry was added.
    pub fn insert(&mut self, entry: CatalogEntry) -> bool {
        if self.contains(&entry.uuid, entry.package_type) {
            return false;
        }
        self.entries.push(entry);
        true
    }

    pub fn contains(&self, uuid: &str, package_type: PackageType) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.uuid == uuid && entry.package_type == package_type)
    }

    pub fn find(&self, uuid: &str) -> Option<&CatalogEntry> {
        self.entries.iter().find(|entry| entry.uuid == uuid)
    }

    pub fn find_mut(&mut self, uuid: &str) -> Option<&mut CatalogEntry> {
        self.entries.iter_mut().find(|entry| entry.uuid == uuid)
    }

    /// The persisted required GDK package for a version uuid that exists in the catalogue.
    ///
    /// The catalogue is the source of truth: a GDK version whose requirement could not be
    /// resolved is not launchable, and callers must not guess an identity for it.
    pub fn required_gdk_package(&self, uuid: &str) -> Option<GdkPackageIdentity> {
        self.find(uuid)
            .filter(|entry| entry.package_type == PackageType::Gdk)
            .and_then(|entry| entry.required_package())
    }

    /// Parses a catalogue document, skipping unreadable rows.
    pub fn from_json(json: &Json) -> VersionCatalog {
        let mut catalog = VersionCatalog::new();
        for item in json.as_array() {
            if let Some(entry) = CatalogEntry::from_json(item) {
                catalog.insert(entry);
            }
        }
        catalog.sort_newest_first();
        catalog
    }

    pub fn from_json_text(text: &str) -> Result<VersionCatalog> {
        let json = Json::parse(text)?;
        if !matches!(json, Json::Array(_)) {
            return Err(Error::invalid("a version catalogue must be a JSON array"));
        }
        Ok(VersionCatalog::from_json(&json))
    }

    pub fn to_json(&self) -> Json {
        Json::Array(self.entries.iter().map(|entry| entry.to_json()).collect())
    }

    pub fn to_json_text(&self) -> String {
        self.to_json().to_pretty()
    }

    pub fn sort_newest_first(&mut self) {
        self.entries.sort_by(|left, right| {
            let left_number = VersionNumber::parse_prefix(&left.version);
            let right_number = VersionNumber::parse_prefix(&right.version);
            match (left_number, right_number) {
                (Some(a), Some(b)) => b.cmp(&a),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => right.version.cmp(&left.version),
            }
            .then_with(|| left.uuid.cmp(&right.uuid))
        });
    }

    /// Merges a GDK discovery without ever rewriting an existing identity association.
    pub fn merge_gdk(&mut self, discovered: CatalogEntry) -> GdkMergeResult {
        let identity = match discovered.required_package() {
            Some(identity) => identity,
            None => return GdkMergeResult::Rejected,
        };
        let discovered_urls =
            CatalogEntry::filter_urls_for_identity(&discovered.download_urls, &identity);

        let position = self.entries.iter().position(|entry| {
            entry.uuid == discovered.uuid && entry.package_type == PackageType::Gdk
        });

        let position = match position {
            Some(position) => position,
            None => {
                self.entries.push(CatalogEntry::gdk(
                    discovered.version,
                    discovered.uuid,
                    discovered.version_type,
                    discovered.architecture,
                    &identity,
                    discovered_urls,
                ));
                self.sort_newest_first();
                return GdkMergeResult::Added;
            }
        };

        let persisted = &self.entries[position];
        let persisted_identity = match persisted.required_package() {
            Some(identity) => identity,
            None => return GdkMergeResult::IdentityConflict,
        };
        if persisted_identity != identity {
            return GdkMergeResult::IdentityConflict;
        }

        let mut merged =
            CatalogEntry::filter_urls_for_identity(&persisted.download_urls, &persisted_identity);
        let existing_count = merged.len();
        for url in discovered_urls {
            if !merged
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(&url))
            {
                merged.push(url);
            }
        }
        if merged.len() == existing_count {
            return GdkMergeResult::Unchanged;
        }
        self.entries[position].download_urls = merged;
        GdkMergeResult::ResourcesAdded
    }

    /// Launchable versions, newest first.
    pub fn versions(&self) -> Vec<Version> {
        self.entries
            .iter()
            .map(|entry| entry.to_version())
            .collect()
    }

    /// Newest version of a channel.
    pub fn latest(&self, version_type: VersionType) -> Option<&CatalogEntry> {
        self.entries
            .iter()
            .find(|entry| entry.version_type == version_type)
    }

    /// The stable uuid of a GDK catalogue row: `md5("gdk:<type>:<version>:<arch>")`.
    pub fn gdk_uuid(version_type: VersionType, version: &str, architecture: &str) -> String {
        stable_uuid(&format!("gdk:{version_type}:{version}:{architecture}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GDK_NAME: &str = "Microsoft.MinecraftUWP";
    const PUBLISHER: &str = "8wekyb3d8bbwe";
    const URL: &str = "http://assets1.xboxlive.com/dlp/x/Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc";
    const OTHER_URL: &str = "http://assets1.xboxlive.com/dlp/x/Microsoft.MinecraftUWP_1.21.12005.0_x64__8wekyb3d8bbwe.msixvc";

    fn identity() -> GdkPackageIdentity {
        GdkPackageIdentity::new(GDK_NAME, [1, 21, 12004, 0], "x64", PUBLISHER).unwrap()
    }

    #[test]
    fn parses_legacy_and_current_rows() {
        let legacy = Json::parse(r#"["1.21.50.1","u1",0]"#).unwrap();
        let entry = CatalogEntry::from_json(&legacy).unwrap();
        assert_eq!(entry.package_type, PackageType::Uwp);
        assert_eq!(entry.architecture, "x64");

        let current = Json::parse(&format!(
            r#"["1.21.120.4","u2",1,"X64",1,"{}",["{}"]]"#,
            identity().full_name(),
            URL
        ))
        .unwrap();
        let entry = CatalogEntry::from_json(&current).unwrap();
        assert_eq!(entry.version_type, VersionType::Beta);
        assert_eq!(entry.architecture, "x64");
        assert_eq!(entry.required_package(), Some(identity()));
        assert_eq!(entry.download_urls, vec![URL.to_owned()]);

        assert!(CatalogEntry::from_json(&Json::parse(r#"["","u",0]"#).unwrap()).is_none());
        assert!(CatalogEntry::from_json(&Json::parse(r#"["1.0.0.0"]"#).unwrap()).is_none());
    }

    #[test]
    fn rows_round_trip() {
        let entry = CatalogEntry::gdk(
            "1.21.120.4",
            "u2",
            VersionType::Preview,
            "x64",
            &identity(),
            vec![URL.into()],
        );
        let json = entry.to_json();
        assert_eq!(json.as_array().len(), 7);
        assert_eq!(CatalogEntry::from_json(&json).unwrap(), entry);

        let uwp = CatalogEntry::new("1.21.50.1", "u1", VersionType::Release, "arm64");
        assert_eq!(uwp.to_json().as_array().len(), 5);
    }

    #[test]
    fn catalog_deduplicates_and_sorts() {
        let text =
            r#"[["1.9.0.0","a",0,"x64",0],["1.10.0.0","b",0,"x64",0],["1.9.0.0","a",0,"x64",0]]"#;
        let catalog = VersionCatalog::from_json_text(text).unwrap();
        assert_eq!(catalog.len(), 2);
        assert_eq!(catalog.entries()[0].version, "1.10.0.0");

        let json = Json::parse(&catalog.to_json_text()).unwrap();
        assert_eq!(VersionCatalog::from_json(&json), catalog);
    }

    #[test]
    fn catalog_rejects_non_arrays() {
        assert!(VersionCatalog::from_json_text("{}").is_err());
        assert!(VersionCatalog::from_json_text("[").is_err());
        assert!(VersionCatalog::from_json_text("[]").unwrap().is_empty());
    }

    #[test]
    fn gdk_merge_protects_identity() {
        let mut catalog = VersionCatalog::new();
        let entry = CatalogEntry::gdk(
            "1.21.120.4",
            "g1",
            VersionType::Release,
            "x64",
            &identity(),
            vec![URL.into()],
        );
        assert_eq!(catalog.merge_gdk(entry.clone()), GdkMergeResult::Added);
        // Same entry again: nothing changes.
        assert_eq!(catalog.merge_gdk(entry), GdkMergeResult::Unchanged);

        // A different identity for the same version is a conflict.
        let other_identity =
            GdkPackageIdentity::new(GDK_NAME, [1, 21, 12005, 0], "x64", PUBLISHER).unwrap();
        let conflicting = CatalogEntry::gdk(
            "1.21.120.4",
            "g1",
            VersionType::Release,
            "x64",
            &other_identity,
            vec![OTHER_URL.into()],
        );
        assert_eq!(
            catalog.merge_gdk(conflicting),
            GdkMergeResult::IdentityConflict
        );
        assert_eq!(
            catalog.find("g1").unwrap().required_package(),
            Some(identity())
        );

        // Unresolvable discoveries are rejected.
        let mut broken = CatalogEntry::gdk(
            "1.21.120.4",
            "g1",
            VersionType::Release,
            "x64",
            &identity(),
            vec![],
        );
        broken.package_identity = Some("junk".to_owned());
        assert_eq!(catalog.merge_gdk(broken), GdkMergeResult::Rejected);
    }

    #[test]
    fn gdk_merge_adds_new_mirrors() {
        let mut catalog = VersionCatalog::new();
        let mut first = CatalogEntry::gdk(
            "1.21.120.4",
            "g1",
            VersionType::Release,
            "x64",
            &identity(),
            vec![URL.into()],
        );
        catalog.merge_gdk(first.clone());
        // A second mirror with the same file name keeps the identity but adds a location.
        let mirror = "http://d1.xboxlive.com/dlp/x/Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc";
        first.download_urls = vec![mirror.to_owned()];
        assert_eq!(catalog.merge_gdk(first), GdkMergeResult::ResourcesAdded);
        assert_eq!(catalog.find("g1").unwrap().download_urls.len(), 2);
    }

    #[test]
    fn url_filtering_keeps_only_matching_files() {
        let urls = vec![
            URL.to_owned(),
            OTHER_URL.to_owned(),
            URL.to_ascii_uppercase(),
        ];
        let filtered = CatalogEntry::filter_urls_for_identity(&urls, &identity());
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0], URL);
    }

    #[test]
    fn stable_gdk_uuids_are_deterministic() {
        let a = VersionCatalog::gdk_uuid(VersionType::Preview, "1.21.120.4", "x64");
        let b = VersionCatalog::gdk_uuid(VersionType::Preview, "1.21.120.4", "x64");
        let c = VersionCatalog::gdk_uuid(VersionType::Release, "1.21.120.4", "x64");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(crate::util::hash::is_uuid(&a));
    }

    #[test]
    fn latest_and_versions_helpers() {
        let catalog = VersionCatalog::from_json(
            &Json::parse(r#"[["1.20.0.0","r",0,"x64",0],["1.21.0.0","r2",0,"x64",0],["1.21.5.0","p",2,"x64",0]]"#)
                .unwrap(),
        );
        assert_eq!(catalog.latest(VersionType::Release).unwrap().uuid, "r2");
        assert_eq!(catalog.latest(VersionType::Preview).unwrap().uuid, "p");
        assert!(catalog.latest(VersionType::Beta).is_none());
        let versions = catalog.versions();
        assert_eq!(versions.len(), 3);
        assert_eq!(versions[0].name, "1.21.5.0");
        assert_eq!(catalog.required_gdk_package("r2"), None);
    }
}
