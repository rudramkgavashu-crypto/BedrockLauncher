//! The version service: loads and refreshes every catalogue and answers "which build is this?".
//!
//! The C# launcher spread this over `VersionDownloader`, `VersionJsonDb` and `VersionManager`.
//! Here it is one struct that owns the merged in-memory view:
//!
//! * `winstore_versions.json` - UWP builds found through the Microsoft Store catalogue,
//! * `gdk_versions.json`     - GDK builds with their exact required package,
//! * `gdk_links_versions.json` - the raw GDK link discoveries,
//! * `community_versions.json` - builds provided by the community mirror.

use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::config::LauncherPaths;
use crate::error::{Error, Result};
use crate::model::catalog::{CatalogEntry, GdkMergeResult};
use crate::model::version::{LATEST_BETA_UUID, LATEST_PREVIEW_UUID, LATEST_RELEASE_UUID};
use crate::model::{PackageType, Version, VersionCatalog, VersionType};
use crate::net::http::Transport;
use crate::net::sources::{self, GdkLinks};
use crate::net::RemoteCache;
use crate::util::fs;

/// Which catalogue a version came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CatalogSource {
    WinStore,
    Gdk,
    Community,
}

impl CatalogSource {
    pub fn file_name(self) -> &'static str {
        match self {
            CatalogSource::WinStore => crate::config::paths::WINSTORE_VERSIONS_FILE,
            CatalogSource::Gdk => crate::config::paths::GDK_VERSIONS_FILE,
            CatalogSource::Community => crate::config::paths::COMMUNITY_VERSIONS_FILE,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            CatalogSource::WinStore => "store",
            CatalogSource::Gdk => "gdk",
            CatalogSource::Community => "community",
        }
    }
}

/// Summary of the last refresh.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefreshReport {
    pub fetched: Vec<String>,
    /// GDK rows added or extended.
    pub added: usize,
    /// UWP rows discovered in the Store catalogue.
    pub store_added: usize,
    pub skipped: usize,
    pub rejections: Vec<String>,
    /// Non-fatal problems (e.g. a Store outage while the GDK refresh worked).
    pub warnings: Vec<String>,
    pub offline: bool,
}

impl RefreshReport {
    pub fn describe(&self) -> String {
        let mode = if self.offline { "cached" } else { "live" };
        let mut text = format!(
            "Version list refreshed from the {} catalogues: {} GDK added, {} store builds added, {} rejected",
            mode,
            self.added,
            self.store_added,
            self.rejections.len()
        );
        for warning in &self.warnings {
            text.push_str(&format!("\n  warning: {warning}"));
        }
        text
    }
}

/// The catalogue state used by the UI and the package manager.
#[derive(Debug)]
pub struct VersionService {
    paths: LauncherPaths,
    store: VersionCatalog,
    gdk: VersionCatalog,
    community: VersionCatalog,
    merged: VersionCatalog,
}

impl VersionService {
    /// Service over the on-disk catalogues; nothing is read until [`VersionService::load`].
    pub fn new(paths: LauncherPaths) -> VersionService {
        VersionService {
            paths,
            store: VersionCatalog::new(),
            gdk: VersionCatalog::new(),
            community: VersionCatalog::new(),
            merged: VersionCatalog::new(),
        }
    }

    pub fn paths(&self) -> &LauncherPaths {
        &self.paths
    }

    /// Reads every catalogue file that exists. Unreadable files are logged and skipped so one
    /// corrupt catalogue does not stop the launcher.
    pub fn load(&mut self) -> Result<()> {
        self.store = Self::read_catalog(&self.paths.winstore_versions_file(), "store")?;
        self.gdk = Self::read_catalog(&self.paths.gdk_versions_file(), "gdk")?;
        self.community = Self::read_catalog(&self.paths.community_versions_file(), "community")?;
        self.rebuild();
        Ok(())
    }

    fn read_catalog(path: &PathBuf, label: &str) -> Result<VersionCatalog> {
        match fs::read_to_string_if_exists(path)? {
            None => Ok(VersionCatalog::new()),
            Some(text) if text.trim().is_empty() => Ok(VersionCatalog::new()),
            Some(text) => match VersionCatalog::from_json_text(&text) {
                Ok(catalog) => Ok(catalog),
                Err(error) => {
                    crate::log::warn(format!(
                        "the {} catalogue at {} is unreadable ({}); ignoring it",
                        label,
                        path.display(),
                        error
                    ));
                    Ok(VersionCatalog::new())
                }
            },
        }
    }

    /// Recomputes the merged view: GDK rows win over store rows with the same uuid, and ties are
    /// resolved newest first.
    fn rebuild(&mut self) {
        let mut merged = VersionCatalog::new();
        for catalog in [&self.store, &self.community, &self.gdk] {
            for entry in catalog.entries() {
                if let Some(existing) = merged.find(&entry.uuid) {
                    // A GDK row supersedes a UWP row for the same uuid; otherwise keep the first.
                    if existing.package_type == PackageType::Uwp
                        && entry.package_type == PackageType::Gdk
                    {
                        if let Some(target) = merged.find_mut(&entry.uuid) {
                            *target = entry.clone();
                        }
                    }
                } else {
                    merged.insert(entry.clone());
                }
            }
        }
        merged.sort_newest_first();
        self.merged = merged;
    }

    /// All versions, newest first.
    pub fn versions(&self) -> Vec<Version> {
        self.merged.versions()
    }

    /// Versions of one channel, newest first.
    pub fn versions_of(&self, version_type: VersionType) -> Vec<Version> {
        self.merged
            .entries()
            .iter()
            .filter(|entry| entry.version_type == version_type)
            .map(|entry| entry.to_version())
            .collect()
    }

    pub fn catalog(&self) -> &VersionCatalog {
        &self.merged
    }

    /// Looks a version up by catalog uuid, including the `latest_*` sentinels.
    pub fn find(&self, uuid: &str) -> Option<Version> {
        match uuid {
            LATEST_RELEASE_UUID => self.latest(VersionType::Release),
            LATEST_BETA_UUID => self.latest(VersionType::Beta),
            LATEST_PREVIEW_UUID => self.latest(VersionType::Preview),
            _ => self.merged.find(uuid).map(CatalogEntry::to_version),
        }
    }

    /// The newest build of a channel.
    pub fn latest(&self, version_type: VersionType) -> Option<Version> {
        self.merged
            .latest(version_type)
            .map(CatalogEntry::to_version)
    }

    /// Resolves `uuid` the way installations do (`latest_*` sentinels included).
    pub fn resolve(
        &self,
        uuid: &str,
        versioning_mode: crate::model::VersioningMode,
    ) -> Option<Version> {
        match versioning_mode.sentinel() {
            Some(_) => {
                let channel = match versioning_mode {
                    crate::model::VersioningMode::LatestRelease => VersionType::Release,
                    crate::model::VersioningMode::LatestBeta => VersionType::Beta,
                    crate::model::VersioningMode::LatestPreview => VersionType::Preview,
                    crate::model::VersioningMode::None => {
                        return self.merged.find(uuid).map(CatalogEntry::to_version)
                    }
                };
                self.latest(channel)
            }
            None => self.merged.find(uuid).map(CatalogEntry::to_version),
        }
    }

    /// Uuids of the GDK rows that can be downloaded (a requirement and at least one resource).
    pub fn downloadable_gdk(&self) -> Vec<String> {
        self.gdk
            .entries()
            .iter()
            .filter(|entry| {
                entry.required_package().is_some()
                    && !CatalogEntry::filter_urls_for_identity(
                        &entry.download_urls,
                        &entry.required_package().expect("checked above"),
                    )
                    .is_empty()
            })
            .map(|entry| entry.uuid.clone())
            .collect()
    }

    /// Version uuids that exist in any catalogue.
    pub fn known_uuids(&self) -> BTreeSet<String> {
        self.merged
            .entries()
            .iter()
            .map(|entry| entry.uuid.clone())
            .collect()
    }

    /// Fetches the GDK link list through `transport`, merges it into the GDK catalogue and saves.
    ///
    /// Existing associations are never rewritten: a discovery that names a different package for
    /// a known version is reported as a conflict instead.
    pub fn refresh_gdk_links(
        &mut self,
        transport: &dyn Transport,
        cache: &RemoteCache,
        url: &str,
    ) -> Result<RefreshReport> {
        let mut report = RefreshReport::default();
        let (document, offline) = cache.fetch(transport, url)?;
        report.offline = offline;
        report.fetched.push(document.url.clone());

        let json = crate::util::json::Json::parse(&document.body)?;
        let links = GdkLinks::parse(&json)?;
        report.rejections.extend(links.rejected.iter().cloned());
        report.skipped = links.rejected.len();

        let mut merged = 0;
        for link in links.entries() {
            match self.gdk.merge_gdk(link.to_catalog_entry()) {
                GdkMergeResult::Added | GdkMergeResult::ResourcesAdded => merged += 1,
                GdkMergeResult::Unchanged => {}
                GdkMergeResult::IdentityConflict => report.rejections.push(format!(
                    "GdkLinks {} {} skipped: the catalogue already records a different package.",
                    link.version_type, link.version
                )),
                GdkMergeResult::Rejected => report.rejections.push(format!(
                    "GdkLinks {} {} skipped: no usable package identity.",
                    link.version_type, link.version
                )),
            }
        }
        report.added = merged;

        self.rebuild();
        self.save_gdk()?;
        self.save_gdk_links(&document.body)?;
        Ok(report)
    }

    /// Adds UWP builds discovered by the store lookup.
    pub fn add_store_versions(&mut self, entries: Vec<CatalogEntry>) -> usize {
        let mut added = 0;
        for entry in entries {
            if entry.package_type == PackageType::Uwp && self.store.insert(entry) {
                added += 1;
            }
        }
        if added > 0 {
            let _ = self.save_store();
            self.rebuild();
        }
        added
    }

    /// Adds community builds.
    pub fn add_community_versions(&mut self, entries: Vec<CatalogEntry>) -> usize {
        let mut added = 0;
        for entry in entries {
            if self.community.insert(entry) {
                added += 1;
            }
        }
        if added > 0 {
            let _ = self.save_community();
            self.rebuild();
        }
        added
    }

    /// Merges UWP discoveries (from the Store catalogue) into `winstore_versions.json`.
    ///
    /// Discovery and the download service are separate in the original launcher: this only
    /// records *which builds exist*. An existing row is never re-pointed, so a refreshed
    /// catalogue cannot break an installation.
    pub fn merge_store_discoveries(&mut self, entries: Vec<CatalogEntry>) -> usize {
        let mut added = 0;
        for entry in entries {
            if entry.package_type != PackageType::Uwp {
                continue;
            }
            if self.store.insert(entry) {
                added += 1;
            }
        }
        if added > 0 {
            self.rebuild();
        }
        added
    }

    /// Adds a GDK row directly (tests and the import flow).
    pub fn insert_gdk_for_test(&mut self, entry: CatalogEntry) {
        self.gdk.insert(entry);
        self.rebuild();
    }

    /// Store rows (`winstore_versions.json`), newest first.
    pub fn store_entries(&self) -> Vec<CatalogEntry> {
        self.store.entries().to_vec()
    }

    pub fn save_store(&self) -> Result<()> {
        fs::write_atomic(
            self.paths.winstore_versions_file(),
            &self.store.to_json_text(),
        )
    }

    pub fn save_gdk(&self) -> Result<()> {
        fs::write_atomic(self.paths.gdk_versions_file(), &self.gdk.to_json_text())
    }

    pub fn save_community(&self) -> Result<()> {
        fs::write_atomic(
            self.paths.community_versions_file(),
            &self.community.to_json_text(),
        )
    }

    fn save_gdk_links(&self, body: &str) -> Result<()> {
        fs::write_atomic(self.paths.gdk_links_file(), body)
    }

    /// Saves every catalogue.
    pub fn save(&self) -> Result<()> {
        self.save_store()?;
        self.save_gdk()?;
        self.save_community()
    }

    /// The GDK row for a version, if the catalogue knows its requirement.
    pub fn required_gdk_package(&self, uuid: &str) -> Option<crate::model::GdkPackageIdentity> {
        self.gdk.required_gdk_package(uuid)
    }

    /// Source catalogue of a version uuid (for diagnostics and the UI).
    pub fn source_of(&self, uuid: &str) -> Option<CatalogSource> {
        if self.gdk.find(uuid).is_some() {
            Some(CatalogSource::Gdk)
        } else if self.store.find(uuid).is_some() {
            Some(CatalogSource::WinStore)
        } else if self.community.find(uuid).is_some() {
            Some(CatalogSource::Community)
        } else {
            None
        }
    }
}

/// Extracts the four-part version from a store package moniker like
/// `Microsoft.MinecraftUWP_1.21.120.4.0_x64__8wekyb3d8bbwe`.
pub fn version_from_moniker(moniker: &str) -> Option<String> {
    let parts: Vec<&str> = moniker.trim().split('_').collect();
    if parts.len() < 2 {
        return None;
    }
    let version = crate::util::text::VersionNumber::parse_prefix(parts[1])?;
    Some(version.to_string())
}

/// Extracts the architecture from a store package moniker.
pub fn architecture_from_moniker(moniker: &str) -> Option<String> {
    let parts: Vec<&str> = moniker.trim().split('_').collect();
    if parts.len() < 3 {
        return None;
    }
    let architecture = crate::util::text::normalize_architecture(parts[2]);
    if crate::util::text::is_game_architecture(&architecture) {
        Some(architecture)
    } else {
        None
    }
}

/// Builds a store catalogue row from an update's moniker.
pub fn store_entry_from_moniker(
    update_id: &str,
    moniker: &str,
    version_type: VersionType,
) -> Result<CatalogEntry> {
    let version = version_from_moniker(moniker)
        .ok_or_else(|| Error::invalid(format!("'{moniker}' does not contain a version")))?;
    let architecture = architecture_from_moniker(moniker).unwrap_or_else(|| "x64".to_owned());
    Ok(CatalogEntry::for_uwp(
        version,
        update_id,
        version_type,
        architecture,
    ))
}

/// The GDK links URL the launcher refreshes from.
pub fn gdk_links_url() -> &'static str {
    sources::GDK_LINKS_URL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::VersioningMode;
    use crate::net::http::ScriptedTransport;
    use crate::util::json::Json;

    const URL_120: &str = "http://assets1.xboxlive.com/dlp/x/Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc";

    fn service(name: &str) -> (VersionService, PathBuf) {
        let mut root = std::env::temp_dir();
        root.push(format!(
            "bedrocklauncher-versions-{}-{}",
            std::process::id(),
            name
        ));
        let _ = std::fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = LauncherPaths::new(&root, true, "", None);
        paths.prepare().unwrap();
        (VersionService::new(paths), root)
    }

    #[test]
    fn loads_and_merges_catalogues() {
        let (mut service, root) = service("merge");
        fs::write_atomic(
            service.paths().winstore_versions_file(),
            r#"[["1.20.0.0","store-a",0,"x64",0],["1.21.120.4","gdk-b",0,"x64",0]]"#,
        )
        .unwrap();
        fs::write_atomic(
            service.paths().gdk_versions_file(),
            r#"[["1.21.120.4","gdk-b",0,"x64",1,"Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe",["http://assets1.xboxlive.com/dlp/x/Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc"]]]"#,
        )
        .unwrap();
        service.load().unwrap();

        assert_eq!(service.versions().len(), 2);
        let resolved = service.find("gdk-b").unwrap();
        assert!(resolved.is_gdk());
        assert!(service.find(LATEST_RELEASE_UUID).is_some());
        assert_eq!(service.source_of("store-a"), Some(CatalogSource::WinStore));
        assert_eq!(service.source_of("gdk-b"), Some(CatalogSource::Gdk));
        assert_eq!(service.downloadable_gdk(), vec!["gdk-b".to_owned()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_files_are_ignored() {
        let (mut service, root) = service("corrupt");
        fs::write_atomic(service.paths().gdk_versions_file(), "{ not a list").unwrap();
        service.load().unwrap();
        assert!(service.versions().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn store_discoveries_are_merged_without_repointing() {
        let (mut service, root) = service("store-merge");
        let release = crate::util::json::Json::parse(
            r#"{"Files":[
                {"PackageMoniker":"Microsoft.MinecraftUWP_1.21.50.1_x64__8wekyb3d8bbwe","Architecture":"x64"},
                {"PackageMoniker":"Microsoft.MinecraftWindowsBeta_1.21.60.20_x64__8wekyb3d8bbwe","Architecture":"x64"},
                {"PackageMoniker":"Something.Else_1.0.0.0_x64__abc","Architecture":"x64"},
                {"Name":"junk"}
            ]}"#,
        )
        .unwrap();
        // A Release pass only takes the UWP family; the preview build needs the Preview pass.
        let catalog = crate::net::sources::StoreCatalog::parse(&release, VersionType::Release);
        assert_eq!(catalog.entries.len(), 1);
        let preview = crate::net::sources::StoreCatalog::parse(&release, VersionType::Preview);
        assert_eq!(preview.entries.len(), 1);
        assert_eq!(preview.entries[0].version, "1.21.60.20");
        let catalog = {
            let mut all = catalog;
            all.entries.extend(preview.entries);
            all
        };
        assert_eq!(service.merge_store_discoveries(catalog.entries), 2);
        assert_eq!(service.merge_store_discoveries(Vec::new()), 0);
        assert_eq!(service.store_entries().len(), 2);

        // A GDK row with the same uuid wins in the merged view, and re-merging never duplicates.
        let mut gdk_entry = CatalogEntry::for_uwp("1.21.50.1", "same", VersionType::Release, "x64");
        gdk_entry.package_type = PackageType::Gdk;
        service.insert_gdk_for_test(gdk_entry);
        let again = crate::net::sources::StoreCatalog::parse(&release, VersionType::Release);
        assert_eq!(service.merge_store_discoveries(again.entries), 0);
        service.save_store().unwrap();
        assert!(root.join("data").join("winstore_versions.json").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn latest_and_sentinels_resolve() {
        let (mut service, root) = service("latest");
        service.add_store_versions(vec![
            CatalogEntry::new("1.20.0.0", "a", VersionType::Release, "x64"),
            CatalogEntry::new("1.21.0.0", "b", VersionType::Release, "x64"),
            CatalogEntry::new("1.22.0.0", "c", VersionType::Preview, "x64"),
        ]);
        assert_eq!(service.latest(VersionType::Release).unwrap().uuid, "b");
        assert_eq!(service.find("latest_release").unwrap().uuid, "b");
        assert_eq!(service.find("latest_preview").unwrap().uuid, "c");
        assert!(service.find("latest_beta").is_none());
        assert_eq!(
            service
                .resolve("ignored", VersioningMode::LatestPreview)
                .unwrap()
                .uuid,
            "c"
        );
        assert_eq!(service.versions_of(VersionType::Release).len(), 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn refreshes_gdk_links_and_persists() {
        let (mut service, root) = service("gdk-refresh");
        let transport = ScriptedTransport::new();
        let url = "https://example.com/gdk.json";
        transport.ok(
            url,
            format!(r#"{{"release":{{"1.21.120.4":["{URL_120}"]}}}}"#),
        );
        let cache = RemoteCache::new(root.join("cache"));

        let report = service.refresh_gdk_links(&transport, &cache, url).unwrap();
        assert_eq!(report.added, 1);
        assert!(!report.offline);
        assert!(
            report.describe().contains("1 GDK added"),
            "{}",
            report.describe()
        );
        assert_eq!(service.downloadable_gdk().len(), 1);
        assert!(service.paths().gdk_links_file().exists());

        // Reloading from disk keeps the GDK row.
        let mut reloaded = VersionService::new(service.paths().clone());
        reloaded.load().unwrap();
        assert_eq!(reloaded.downloadable_gdk().len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn refresh_falls_back_to_cache_and_reports_rejections() {
        let (mut service, root) = service("gdk-cache");
        let transport = ScriptedTransport::new();
        let url = "https://example.com/gdk.json";
        let cache = RemoteCache::new(root.join("cache"));
        transport.ok(
            url,
            format!(
                r#"{{"release":{{"1.21.120.4":["{URL_120}"],"1.21.121.0":["http://cdn/x.msixvc"]}}}}"#
            ),
        );
        let report = service.refresh_gdk_links(&transport, &cache, url).unwrap();
        assert_eq!(report.added, 1);
        assert_eq!(report.rejections.len(), 1);

        transport.fail(url, "offline");
        let report = service.refresh_gdk_links(&transport, &cache, url).unwrap();
        assert!(report.offline);
        assert_eq!(report.added, 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn monikers_become_store_entries() {
        let moniker = "Microsoft.MinecraftUWP_1.21.120.4.0_x64__8wekyb3d8bbwe";
        assert_eq!(version_from_moniker(moniker).unwrap(), "1.21.120.4");
        assert_eq!(architecture_from_moniker(moniker).unwrap(), "x64");
        let entry = store_entry_from_moniker("update-1", moniker, VersionType::Release).unwrap();
        assert_eq!(entry.uuid, "update-1");
        assert_eq!(entry.architecture, "x64");
        assert_eq!(entry.to_version().name, "1.21.120.4");
        assert!(store_entry_from_moniker("x", "junk", VersionType::Release).is_err());
        assert!(architecture_from_moniker("junk").is_none());
    }

    #[test]
    fn json_round_trip_through_the_service() {
        let (mut service, root) = service("roundtrip");
        service.add_store_versions(vec![CatalogEntry::new(
            "1.21.0.0",
            "x",
            VersionType::Release,
            "x64",
        )]);
        service.save().unwrap();
        let text = fs::read_to_string(service.paths().winstore_versions_file()).unwrap();
        let json = Json::parse(&text).unwrap();
        assert_eq!(json.as_array().len(), 1);
        assert_eq!(gdk_links_url(), sources::GDK_LINKS_URL);
        let _ = std::fs::remove_dir_all(&root);
    }
}
