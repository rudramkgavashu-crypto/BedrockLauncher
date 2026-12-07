//! The remote endpoints the launcher knows about, and the GDK links parser.
//!
//! The URLs mirror `Constants.cs`. The GDK links document maps a channel to versions and CDN
//! resources; parsing it is the only way a GDK version learns which exact package it requires, so
//! the rules are strict and every rejection is reported instead of guessed at.

use std::collections::BTreeMap;

use crate::error::Result;
use crate::model::catalog::CatalogEntry;
use crate::model::gdk::GdkPackageIdentity;
use crate::model::{VersionCatalog, VersionType, MICROSOFT_PUBLISHER_ID};
use crate::util::json::Json;
use crate::util::text::VersionNumber;

/// Mojang launcher content root.
pub const LAUNCHER_CONTENT_ROOT: &str = "https://launchercontent.mojang.com/";
/// Patch notes for Bedrock releases.
pub const PATCH_NOTES_URL: &str = "https://launchercontent.mojang.com/v2/bedrockPatchNotes.json";
/// Patch notes used while a preview is in testing.
pub const PATCH_NOTES_TESTING_URL: &str =
    "https://launchercontent.mojang.com/testing/bedrockPatchNotes.json";
/// Launcher news feed.
pub const NEWS_URL: &str = "https://launchercontent.mojang.com/v2/news.json";
/// Community content feed.
pub const COMMUNITY_FEED_URL: &str = "https://www.minecraft.net/en-us/feeds/community-content/rss";
/// Forums news feed.
pub const FORUMS_FEED_URL: &str = "https://www.minecraftforum.net/news.rss";

/// Microsoft Store catalogue for the Minecraft UWP package family.
pub const STORE_CATALOG_URL: &str = "https://store.rg-adguard.net/api/GetFiles";
/// Alternate Microsoft Store display catalogue (used when the helper is unavailable).
pub const STORE_DISPLAY_CATALOG_URL: &str =
    "https://displaycatalog.mp.microsoft.com/v7.0/products/9NBLGGH2JHXJ?l=en-US&market=US";

/// Catalogue of GDK (MSIXVC) package links.
pub const GDK_LINKS_URL: &str =
    "https://raw.githubusercontent.com/BedrockLauncher/BedrockLauncher-GDK/main/gdk_links.json";

/// Raw community build catalogue.
pub const COMMUNITY_VERSIONS_URL: &str =
    "https://raw.githubusercontent.com/BedrockLauncher/BedrockLauncher-Community/main/versions.json";

/// Launcher release page (used by the update check).
pub const UPDATES_RELEASE_PAGE: &str =
    "https://github.com/BedrockLauncher/BedrockLauncher/releases/latest";

/// One GDK discovery: a version and the resource that carries its exact package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GdkLink {
    pub version: String,
    pub version_type: VersionType,
    pub architecture: String,
    pub identity: GdkPackageIdentity,
    pub urls: Vec<String>,
}

impl GdkLink {
    /// Turns the discovery into a catalogue row with the stable GDK uuid.
    pub fn to_catalog_entry(&self) -> CatalogEntry {
        CatalogEntry::gdk(
            self.version.clone(),
            VersionCatalog::gdk_uuid(self.version_type, &self.version, &self.architecture),
            self.version_type,
            self.architecture.clone(),
            &self.identity,
            self.urls.clone(),
        )
    }
}

/// Outcome of parsing a GDK links document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GdkLinks {
    pub channels: BTreeMap<VersionType, Vec<GdkLink>>,
    /// Entries that could not be resolved, with the reason.
    pub rejected: Vec<String>,
}

impl GdkLinks {
    pub fn entries(&self) -> impl Iterator<Item = &GdkLink> {
        self.channels.values().flatten()
    }

    pub fn len(&self) -> usize {
        self.channels.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The row for a specific version/channel/architecture, if it parsed cleanly.
    pub fn find(
        &self,
        version_type: VersionType,
        version: &str,
        architecture: &str,
    ) -> Option<&GdkLink> {
        self.channels.get(&version_type)?.iter().find(|link| {
            link.version == version && link.architecture.eq_ignore_ascii_case(architecture)
        })
    }

    /// Parses the document:
    ///
    /// ```json
    /// {
    ///   "release": { "1.21.120.4": ["https://.../Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc"] },
    ///   "preview": { "1.21.130.20": { "x64": [ "..." ] } },
    ///   "beta": { }
    /// }
    /// ```
    ///
    /// A version is accepted only when every listed resource names the same valid package
    /// identity, the identity belongs to the channel's package family, its version encodes the
    /// Minecraft version, and (when the entry is keyed by architecture) the architectures agree.
    pub fn parse(json: &Json) -> Result<GdkLinks> {
        let mut links = GdkLinks::default();

        for (key, version_type) in [
            ("release", VersionType::Release),
            ("preview", VersionType::Preview),
            ("beta", VersionType::Beta),
        ] {
            let channel = match json.get(key) {
                Some(Json::Object(map)) => map,
                Some(other) => {
                    return Err(crate::error::Error::invalid(format!(
                        "the '{}' channel must be an object, found {}",
                        key,
                        other.type_name()
                    )))
                }
                None => continue,
            };

            for (version, value) in channel {
                let version = version.trim();
                if version.is_empty() || VersionNumber::parse_prefix(version).is_none() {
                    links.rejected.push(format!(
                        "GdkLinks {version_type} {version} skipped: not a Minecraft version"
                    ));
                    continue;
                }
                match value {
                    Json::Array(_) => {
                        links.collect_channel_entry(version_type, version, value, None)
                    }
                    Json::Object(architectures) => {
                        for (architecture, urls) in architectures {
                            links.collect_channel_entry(
                                version_type,
                                version,
                                urls,
                                Some(architecture),
                            );
                        }
                    }
                    other => links.rejected.push(format!(
                        "GdkLinks {} {} skipped: expected a list of resources, found {}",
                        version_type,
                        version,
                        other.type_name()
                    )),
                }
            }
        }

        Ok(links)
    }

    fn collect_channel_entry(
        &mut self,
        version_type: VersionType,
        version: &str,
        urls: &Json,
        architecture_hint: Option<&str>,
    ) {
        let mut url_list: Vec<String> = Vec::new();
        for url in urls.as_array() {
            if let Json::String(text) = url {
                let text = text.trim();
                if !text.is_empty()
                    && !url_list
                        .iter()
                        .any(|existing| existing.eq_ignore_ascii_case(text))
                {
                    url_list.push(text.to_owned());
                }
            }
        }
        if url_list.is_empty() {
            self.reject(version_type, version, "it lists no resources.");
            return;
        }

        // Every resource must name the same package identity.
        let mut identities = Vec::with_capacity(url_list.len());
        for url in &url_list {
            match GdkPackageIdentity::parse_from_url(url) {
                Some(identity) => identities.push(identity),
                None => {
                    self.reject(
                        version_type,
                        version,
                        &format!("'{url}' does not name a package identity."),
                    );
                    return;
                }
            }
        }
        let identity = identities[0].clone();
        if identities.iter().any(|candidate| candidate != &identity) {
            self.reject(
                version_type,
                version,
                "its resources name different package identities.",
            );
            return;
        }

        let expected_name = version_type.identity_name();
        if !identity.name().eq_ignore_ascii_case(expected_name)
            || !identity
                .publisher_id()
                .eq_ignore_ascii_case(MICROSOFT_PUBLISHER_ID)
        {
            self.reject(
                version_type,
                version,
                &format!(
                    "{} is not the {} family.",
                    identity.family_name(),
                    version_type.family_name()
                ),
            );
            return;
        }

        match package_version_for(version) {
            Some(expected) if expected == *identity.version() => {}
            Some(_) => {
                self.reject(
                    version_type,
                    version,
                    &format!(
                        "package version {} does not encode version {}.",
                        identity.version(),
                        version
                    ),
                );
                return;
            }
            None => {
                self.reject(
                    version_type,
                    version,
                    "its version cannot be encoded in a package version.",
                );
                return;
            }
        }

        if let Some(hint) = architecture_hint {
            if !hint.trim().is_empty() && !hint.eq_ignore_ascii_case(identity.architecture()) {
                self.reject(
                    version_type,
                    version,
                    &format!(
                        "it is listed as {} but the package is {}.",
                        hint,
                        identity.architecture()
                    ),
                );
                return;
            }
        }

        let architecture = match architecture_hint {
            Some(hint) if !hint.trim().is_empty() => hint.trim().to_ascii_lowercase(),
            _ => identity.architecture().to_owned(),
        };

        self.channels
            .entry(version_type)
            .or_default()
            .push(GdkLink {
                version: version.to_owned(),
                version_type,
                architecture,
                identity,
                urls: url_list,
            });
    }

    fn reject(&mut self, version_type: VersionType, version: &str, reason: &str) {
        self.rejected.push(format!(
            "GdkLinks {version_type} {version} skipped: {reason}"
        ));
    }

    /// Every discovery as a catalogue row.
    pub fn catalog_entries(&self) -> Vec<CatalogEntry> {
        self.entries().map(GdkLink::to_catalog_entry).collect()
    }

    /// Merges every discovery into `catalog`, returning the merge results in order.
    pub fn merge_into(
        &self,
        catalog: &mut VersionCatalog,
    ) -> Vec<(String, crate::model::catalog::GdkMergeResult)> {
        self.entries()
            .map(|link| {
                (
                    link.version.clone(),
                    catalog.merge_gdk(link.to_catalog_entry()),
                )
            })
            .collect()
    }

    /// Parses and merges in one step.
    pub fn apply_to(&self, catalog: &mut VersionCatalog) -> usize {
        let mut merged = 0;
        for link in self.entries() {
            match catalog.merge_gdk(link.to_catalog_entry()) {
                crate::model::catalog::GdkMergeResult::Added
                | crate::model::catalog::GdkMergeResult::ResourcesAdded => merged += 1,
                _ => {}
            }
        }
        merged
    }
}

/// Minecraft GDK builds encode their version in the package version as
/// `Major.Minor.(Build*100 + Revision).0`, e.g. `1.21.120.4` -> `1.21.12004.0`.
pub fn package_version_for(version: &str) -> Option<VersionNumber> {
    let parsed = VersionNumber::parse_prefix(version)?;
    let parts = parsed.parts();
    if parts[3] > 99 {
        return None;
    }
    Some(VersionNumber::new([
        parts[0],
        parts[1],
        parts[2] * 100 + parts[3],
        0,
    ]))
}

/// The Store catalogue document: an object with `Packages`/`packages` entries, each carrying a
/// moniker like `Microsoft.MinecraftUWP_1.21.120.4.0_x64__8wekyb3d8bbwe` and an architecture.
///
/// Both the `rg-adguard` "GetFiles" response and hand-written catalogues use this shape, which is
/// why it is accepted loosely: any object that has a moniker (or a `PackageMoniker`) is a row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreCatalog {
    pub entries: Vec<CatalogEntry>,
    pub rejected: Vec<String>,
}

impl StoreCatalog {
    pub fn parse(json: &Json, version_type: VersionType) -> StoreCatalog {
        let mut catalog = StoreCatalog::default();
        let rows = json
            .get_ignore_case("Packages")
            .or_else(|| json.get_ignore_case("packages"))
            .or_else(|| json.get_ignore_case("Files"))
            .map(Json::as_array)
            .unwrap_or(&[]);

        for row in rows {
            let moniker = [
                "PackageMoniker",
                "moniker",
                "packageMoniker",
                "Name",
                "name",
            ]
            .iter()
            .find_map(|key| row.get_ignore_case(key).and_then(Json::as_str))
            .unwrap_or("");
            // Only the two Minecraft package families are store builds the launcher can install.
            let family = version_type.identity_name();
            if moniker.is_empty() || !moniker.starts_with(family) {
                continue;
            }
            let architecture = row
                .get_ignore_case("Architecture")
                .or_else(|| row.get_ignore_case("architecture"))
                .and_then(Json::as_str);
            let entry = match crate::launcher::versions::store_entry_from_moniker(
                moniker,
                moniker,
                version_type,
            ) {
                Ok(mut entry) => {
                    if let Some(architecture) = architecture {
                        entry.architecture = architecture.trim().to_ascii_lowercase();
                    }
                    entry
                }
                Err(error) => {
                    catalog
                        .rejected
                        .push(format!("Store {moniker} skipped: {error}"));
                    continue;
                }
            };
            catalog.entries.push(entry);
        }
        catalog
    }
}

/// Extracts the useful parts of the Microsoft Store product description (title and the
/// package family names it lists), used for the store version lookup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreProduct {
    pub product_id: String,
    pub title: String,
    pub package_family_names: Vec<String>,
}

impl StoreProduct {
    pub fn parse(json: &Json) -> Option<StoreProduct> {
        let product = json.get("Product")?;
        let localized = product.get("LocalizedProperties")?.as_array().first()?;
        let mut package_family_names = Vec::new();
        for family in product
            .get("PackageFamilyNames")
            .map(|value| value.as_array())
            .unwrap_or(&[])
        {
            if let Json::String(name) = family {
                package_family_names.push(name.clone());
            }
        }
        Some(StoreProduct {
            product_id: product.str_or("ProductId", "").ok()?.to_owned(),
            title: localized
                .str_or("ProductTitle", "Minecraft")
                .ok()?
                .to_owned(),
            package_family_names,
        })
    }

    /// True when the product lists the package family of `version_type`.
    pub fn covers(&self, version_type: VersionType) -> bool {
        let family = version_type.family_name();
        self.package_family_names
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(&family))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::catalog::GdkMergeResult;

    const URL_120: &str = "http://assets1.xboxlive.com/dlp/x/Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc";
    const URL_130: &str = "http://assets1.xboxlive.com/dlp/x/Microsoft.MinecraftWindowsBeta_1.21.13020.0_x64__8wekyb3d8bbwe.msixvc";

    #[test]
    fn package_versions_encode_the_build() {
        assert_eq!(
            package_version_for("1.21.120.4").unwrap().to_string(),
            "1.21.12004.0"
        );
        assert_eq!(
            package_version_for("1.26.40.5").unwrap().to_string(),
            "1.26.4005.0"
        );
        assert!(package_version_for("1.21.120.100").is_none());
        assert!(package_version_for("nope").is_none());
    }

    #[test]
    fn parses_flat_and_architecture_keyed_channels() {
        let text = format!(
            r#"{{"release":{{"1.21.120.4":["{URL_120}"]}},"preview":{{"1.21.130.20":{{"x64":["{URL_130}"]}}}},"beta":{{}}}}"#
        );
        let links = GdkLinks::parse(&Json::parse(&text).unwrap()).unwrap();
        assert_eq!(links.len(), 2);
        assert!(links.rejected.is_empty());

        let release = &links.channels[&VersionType::Release][0];
        assert_eq!(release.architecture, "x64");
        assert_eq!(release.identity.version().to_string(), "1.21.12004.0");
        assert!(links
            .find(VersionType::Preview, "1.21.130.20", "x64")
            .is_some());
        assert!(links
            .find(VersionType::Beta, "1.21.130.20", "x64")
            .is_none());
    }

    #[test]
    fn rejects_inconsistent_entries_with_reasons() {
        let wrong_family = "http://cdn/dlp/x/Microsoft.MinecraftWindowsBeta_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc";
        let wrong_version =
            "http://cdn/dlp/x/Microsoft.MinecraftUWP_1.21.12005.0_x64__8wekyb3d8bbwe.msixvc";
        let text = format!(
            r#"{{"release":{{
                "1.21.120.4":["{wrong_family}"],
                "1.21.121.0":["{wrong_version}"],
                "1.21.122.0":["not-a-package"],
                "1.21.123.0":[],
                "not-a-version":["{URL_120}"]
            }}}}"#
        );
        let links = GdkLinks::parse(&Json::parse(&text).unwrap()).unwrap();
        assert!(links.is_empty());
        assert_eq!(links.rejected.len(), 5);
        assert!(links
            .rejected
            .iter()
            .any(|line| line.contains("not the Microsoft.MinecraftUWP")));
        assert!(links
            .rejected
            .iter()
            .any(|line| line.contains("does not encode version")));
        assert!(links
            .rejected
            .iter()
            .any(|line| line.contains("does not name a package identity")));
        assert!(links
            .rejected
            .iter()
            .any(|line| line.contains("lists no resources")));
        assert!(links
            .rejected
            .iter()
            .any(|line| line.contains("not a Minecraft version")));
    }

    #[test]
    fn rejects_architecture_mismatches() {
        let text = format!(r#"{{"release":{{"1.21.120.4":{{"arm64":["{URL_120}"]}}}}}}"#);
        let links = GdkLinks::parse(&Json::parse(&text).unwrap()).unwrap();
        assert!(links.is_empty());
        assert!(links.rejected[0].contains("listed as arm64"));
    }

    #[test]
    fn rejects_mixed_identities() {
        let other = "http://d1.xboxlive.com/dlp/x/Microsoft.MinecraftUWP_1.21.12005.0_x64__8wekyb3d8bbwe.msixvc";
        let text = format!(r#"{{"release":{{"1.21.120.4":["{URL_120}","{other}"]}}}}"#);
        let links = GdkLinks::parse(&Json::parse(&text).unwrap()).unwrap();
        assert!(links.is_empty());
        assert!(links.rejected[0].contains("different package identities"));
    }

    #[test]
    fn rejects_malformed_documents() {
        assert!(GdkLinks::parse(&Json::parse(r#"{"release":[]}"#).unwrap()).is_err());
        assert!(GdkLinks::parse(&Json::parse("{}").unwrap())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn merges_into_a_catalogue() {
        let mut catalog = VersionCatalog::new();
        let text = format!(r#"{{"release":{{"1.21.120.4":["{URL_120}"]}}}}"#);
        let links = GdkLinks::parse(&Json::parse(&text).unwrap()).unwrap();
        assert_eq!(links.apply_to(&mut catalog), 1);
        assert_eq!(catalog.len(), 1);
        assert!(catalog
            .required_gdk_package(&catalog.entries()[0].uuid)
            .is_some());

        // Merging again changes nothing.
        assert_eq!(links.apply_to(&mut catalog), 0);
        let results = links.merge_into(&mut catalog);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].1, GdkMergeResult::Unchanged);
    }

    #[test]
    fn store_products_are_parsed() {
        let json = Json::parse(
            r#"{"Product":{"ProductId":"9NBLGGH2JHXJ","PackageFamilyNames":["Microsoft.MinecraftUWP_8wekyb3d8bbwe"],
                "LocalizedProperties":[{"ProductTitle":"Minecraft for Windows"}]}}"#,
        )
        .unwrap();
        let product = StoreProduct::parse(&json).unwrap();
        assert_eq!(product.product_id, "9NBLGGH2JHXJ");
        assert_eq!(product.title, "Minecraft for Windows");
        assert!(product.covers(VersionType::Release));
        assert!(!product.covers(VersionType::Preview));
        assert!(StoreProduct::parse(&Json::parse("{}").unwrap()).is_none());
    }
}
