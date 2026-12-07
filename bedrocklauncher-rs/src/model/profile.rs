//! Profiles and the `user_profile.json` store.
//!
//! The file layout is the one the C# launcher wrote:
//!
//! ```json
//! {
//!   "Version": 2,
//!   "profiles": {
//!     "<uuid>": {
//!       "Name": "Main",
//!       "UUID": "<uuid>",
//!       "ProfilePath": "Main",
//!       "Installations": [ { ... } ]
//!     }
//!   }
//! }
//! ```

use std::collections::BTreeMap;
use std::path::Path;

use crate::error::{Error, Result};
use crate::model::installation::{
    read_install_record, write_install_record, Installation, InstallationSort,
};
use crate::model::Version;
use crate::util::json::Json;
use crate::util::text::sanitize_file_name;
use crate::util::{fs, Timestamp};

/// File format version written by this launcher (the C# launcher also wrote 2).
pub const PROFILE_FILE_VERSION: i64 = 2;

/// Name of the per-profile avatar image.
pub const PROFILE_IMAGE_NAME: &str = ".profile.png";

/// One profile: a named set of installations that share a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    /// Derived from the map key when loading; kept for round-tripping.
    pub uuid: String,
    pub profile_path: String,
    pub installations: Vec<Installation>,
}

impl Profile {
    pub fn new(
        name: impl Into<String>,
        uuid: impl Into<String>,
        directory: impl Into<String>,
    ) -> Profile {
        let name = name.into();
        Profile {
            profile_path: sanitize_file_name(&directory.into()),
            uuid: uuid.into(),
            name,
            installations: Vec::new(),
        }
    }

    /// Folder name inside the `installations` directory.
    pub fn directory(&self) -> String {
        let from_path = sanitize_file_name(&self.profile_path);
        // `sanitize_file_name("")` is `"_"`, and a path made only of separators sanitises to
        // `"___"`; neither is a meaningful folder, so the name decides.
        if self.profile_path.trim().is_empty()
            || sanitize_file_name(&self.profile_path)
                .trim_matches('_')
                .is_empty()
        {
            sanitize_file_name(&self.name)
        } else {
            from_path
        }
    }

    pub fn contains(&self, installation_uuid: &str) -> bool {
        self.installations
            .iter()
            .any(|installation| installation.installation_uuid == installation_uuid)
    }

    pub fn get(&self, installation_uuid: &str) -> Option<&Installation> {
        self.installations
            .iter()
            .find(|installation| installation.installation_uuid == installation_uuid)
    }

    pub fn get_mut(&mut self, installation_uuid: &str) -> Option<&mut Installation> {
        self.installations
            .iter_mut()
            .find(|installation| installation.installation_uuid == installation_uuid)
    }

    /// Adds an installation unless its uuid already exists.
    pub fn add(&mut self, installation: Installation) -> bool {
        if self.contains(&installation.installation_uuid) {
            return false;
        }
        self.installations.push(installation);
        true
    }

    /// Removes an installation. Read-only entries and the last remaining installation of a
    /// profile are protected, matching the launcher's UI rules.
    pub fn remove(&mut self, installation_uuid: &str) -> Result<Installation> {
        let position = self
            .installations
            .iter()
            .position(|installation| installation.installation_uuid == installation_uuid)
            .ok_or_else(|| Error::not_found("that installation does not exist"))?;
        if self.installations[position].read_only {
            return Err(Error::state(
                "the latest release and preview entries cannot be removed",
            ));
        }
        if self.installations.len() == 1 {
            return Err(Error::state(
                "a profile must keep at least one installation",
            ));
        }
        Ok(self.installations.remove(position))
    }

    /// Ensures the two synthetic entries exist and point at their modes (C# `Validate`).
    ///
    /// Returns `true` when anything had to be repaired.
    pub fn validate(&mut self) -> bool {
        let mut changed = false;
        let has_release = self.installations.iter().any(|installation| {
            installation.read_only
                && installation.versioning_mode == crate::model::VersioningMode::LatestRelease
        });
        if !has_release {
            self.installations.push(Installation::latest_release());
            changed = true;
        }
        let has_preview = self.installations.iter().any(|installation| {
            installation.read_only
                && installation.versioning_mode == crate::model::VersioningMode::LatestPreview
        });
        if !has_preview {
            self.installations.push(Installation::latest_preview());
            changed = true;
        }
        for installation in &mut self.installations {
            match installation.version_uuid.as_str() {
                crate::model::LATEST_RELEASE_UUID => {
                    if installation.versioning_mode != crate::model::VersioningMode::LatestRelease {
                        installation.versioning_mode = crate::model::VersioningMode::LatestRelease;
                        changed = true;
                    }
                }
                crate::model::LATEST_PREVIEW_UUID => {
                    if installation.versioning_mode != crate::model::VersioningMode::LatestPreview {
                        installation.versioning_mode = crate::model::VersioningMode::LatestPreview;
                        changed = true;
                    }
                }
                _ => {}
            }
        }
        changed
    }

    /// Sorted view of the installations for the UI.
    pub fn sorted(&self, sort: InstallationSort) -> Vec<&Installation> {
        let mut items: Vec<&Installation> = self.installations.iter().collect();
        match sort {
            InstallationSort::LatestPlayed => items.sort_by(|left, right| {
                right
                    .last_played
                    .cmp(&left.last_played)
                    .then_with(|| left.display_label().cmp(&right.display_label()))
            }),
            InstallationSort::Name => items.sort_by_key(|left| left.display_label()),
            InstallationSort::None => {}
        }
        items
    }

    /// Marks an installation as played now.
    pub fn mark_played(&mut self, installation_uuid: &str) -> Option<Timestamp> {
        let installation = self.get_mut(installation_uuid)?;
        installation.last_played = Timestamp::now();
        Some(installation.last_played)
    }

    /// Path of the profile avatar inside the profile directory.
    pub fn image_path(&self, profile_directory: &Path) -> std::path::PathBuf {
        profile_directory.join(PROFILE_IMAGE_NAME)
    }

    pub fn to_json(&self) -> Json {
        crate::util::json::object([
            ("Name", Json::from(self.name.as_str())),
            ("UUID", Json::from(self.uuid.as_str())),
            ("ProfilePath", Json::from(self.profile_path.as_str())),
            (
                "Installations",
                Json::Array(
                    self.installations
                        .iter()
                        .map(|installation| installation.to_json())
                        .collect(),
                ),
            ),
        ])
    }

    pub fn from_json(uuid: &str, json: &Json) -> Result<Profile> {
        let mut installations = Vec::new();
        match json.get("Installations") {
            None | Some(Json::Null) => {}
            Some(Json::Array(items)) => {
                for item in items {
                    installations.push(Installation::from_json(item)?);
                }
            }
            Some(other) => {
                return Err(Error::invalid(format!(
                    "profile '{}' has an invalid Installations member ({})",
                    uuid,
                    other.type_name()
                )))
            }
        }

        Ok(Profile {
            name: json.str_or("Name", "")?.to_owned(),
            uuid: match json.opt_str("UUID")? {
                Some(value) if !value.trim().is_empty() => value.to_owned(),
                _ => uuid.to_owned(),
            },
            profile_path: json.str_or("ProfilePath", "")?.to_owned(),
            installations,
        })
    }
}

/// All profiles of a launcher installation plus the current selection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileStore {
    pub version: i64,
    pub profiles: BTreeMap<String, Profile>,
    /// Selection is kept separately from the settings file so both stay consistent.
    pub current_profile: Option<String>,
    pub current_installation: Option<String>,
}

impl ProfileStore {
    pub fn new() -> ProfileStore {
        ProfileStore {
            version: PROFILE_FILE_VERSION,
            ..ProfileStore::default()
        }
    }

    pub fn len(&self) -> usize {
        self.profiles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }

    /// Lookup by profile uuid.
    pub fn profile(&self, uuid: &str) -> Option<&Profile> {
        self.profiles.get(uuid)
    }

    pub fn profile_mut(&mut self, uuid: &str) -> Option<&mut Profile> {
        self.profiles.get_mut(uuid)
    }

    /// Lookup by profile *name* (used by the `--launch <profile> <installation>` argument).
    pub fn profile_by_name(&self, name: &str) -> Option<(&String, &Profile)> {
        self.profiles
            .iter()
            .find(|(_, profile)| profile.name.eq_ignore_ascii_case(name.trim()))
    }

    pub fn current(&self) -> Option<&Profile> {
        self.current_profile
            .as_deref()
            .and_then(|uuid| self.profiles.get(uuid))
    }

    pub fn current_mut(&mut self) -> Option<&mut Profile> {
        match self.current_profile.clone() {
            Some(uuid) => self.profiles.get_mut(&uuid),
            None => None,
        }
    }

    pub fn current_installation(&self) -> Option<&Installation> {
        let installation_uuid = self.current_installation.as_deref()?;
        self.current()?.get(installation_uuid)
    }

    /// Creates a profile and makes it current. Returns the uuid.
    pub fn add_profile(
        &mut self,
        name: &str,
        directory: Option<&str>,
        uuid: Option<&str>,
    ) -> Result<String> {
        if name.trim().is_empty() {
            return Err(Error::invalid("a profile needs a name"));
        }
        if self
            .profiles
            .values()
            .any(|profile| profile.name.eq_ignore_ascii_case(name.trim()))
        {
            return Err(Error::state(format!(
                "a profile named '{}' already exists",
                name.trim()
            )));
        }
        let uuid = match uuid {
            Some(uuid) if !uuid.trim().is_empty() => {
                if self.profiles.contains_key(uuid) {
                    return Err(Error::state("that profile already exists"));
                }
                uuid.to_owned()
            }
            _ => crate::model::installation::random_uuid(),
        };
        let directory = directory.unwrap_or(name);
        let mut profile = Profile::new(name.trim(), uuid.clone(), directory);
        profile.validate();
        self.profiles.insert(uuid.clone(), profile);
        self.current_profile = Some(uuid.clone());
        self.current_installation = self.profiles.get(&uuid).and_then(|profile| {
            profile
                .installations
                .first()
                .map(|installation| installation.installation_uuid.clone())
        });
        Ok(uuid)
    }

    /// Renames/repaths a profile. Returns false when the uuid is unknown.
    pub fn edit_profile(
        &mut self,
        uuid: &str,
        name: &str,
        directory: Option<&str>,
    ) -> Result<bool> {
        if name.trim().is_empty() {
            return Err(Error::invalid("a profile needs a name"));
        }
        let profile = match self.profiles.get_mut(uuid) {
            Some(profile) => profile,
            None => return Ok(false),
        };
        profile.name = name.trim().to_owned();
        profile.profile_path = sanitize_file_name(directory.unwrap_or(name));
        Ok(true)
    }

    /// Removes a profile. The last profile cannot be removed (same rule as the C# launcher).
    pub fn remove_profile(&mut self, uuid: &str) -> Result<bool> {
        if !self.profiles.contains_key(uuid) {
            return Ok(false);
        }
        if self.profiles.len() <= 1 {
            return Err(Error::state("at least one profile must exist"));
        }
        self.profiles.remove(uuid);
        if self.current_profile.as_deref() == Some(uuid) {
            let fallback = self.profiles.keys().next().cloned();
            self.current_profile = fallback.clone();
            self.current_installation = fallback
                .as_deref()
                .and_then(|uuid| self.profiles.get(uuid))
                .and_then(|profile| {
                    profile
                        .installations
                        .first()
                        .map(|installation| installation.installation_uuid.clone())
                });
        }
        Ok(true)
    }

    /// Switches the current profile, fixing up the current installation.
    pub fn switch_profile(&mut self, uuid: &str) -> Result<()> {
        let installation = self
            .profiles
            .get(uuid)
            .ok_or_else(|| Error::not_found("that profile does not exist"))?
            .installations
            .first()
            .map(|item| item.installation_uuid.clone());
        self.current_profile = Some(uuid.to_owned());
        self.current_installation = installation;
        Ok(())
    }

    pub fn to_json(&self) -> Json {
        let mut profiles = BTreeMap::new();
        for (uuid, profile) in &self.profiles {
            profiles.insert(uuid.clone(), profile.to_json());
        }
        crate::util::json::object([
            ("Version", Json::from(self.version)),
            ("profiles", Json::Object(profiles)),
        ])
    }

    pub fn from_json(json: &Json) -> Result<ProfileStore> {
        let members = match json.get("profiles") {
            None | Some(Json::Null) => BTreeMap::new(),
            Some(Json::Object(map)) => map.clone(),
            Some(other) => {
                return Err(Error::invalid(format!(
                    "the profiles member must be an object, found {}",
                    other.type_name()
                )))
            }
        };

        let mut profiles = BTreeMap::new();
        for (uuid, profile_json) in members {
            let mut profile = Profile::from_json(&uuid, &profile_json)
                .map_err(|error| error.context(format!("profile '{uuid}'")))?;
            profile.uuid = uuid.clone();
            profiles.insert(uuid, profile);
        }

        let mut store = ProfileStore {
            version: json.i64_or("Version", PROFILE_FILE_VERSION)?,
            profiles,
            current_profile: None,
            current_installation: None,
        };
        store.selection();
        Ok(store)
    }

    pub fn from_json_text(text: &str) -> Result<ProfileStore> {
        let json = Json::parse(text)?;
        if !matches!(json, Json::Object(_)) {
            return Err(Error::invalid(
                "the profile file must contain a JSON object",
            ));
        }
        ProfileStore::from_json(&json)
    }

    pub fn to_json_text(&self) -> String {
        self.to_json().to_pretty()
    }

    /// Restores the current profile/installation after loading, tolerating stale uuids.
    fn selection(&mut self) {
        if self
            .current_profile
            .as_deref()
            .map(|uuid| !self.profiles.contains_key(uuid))
            .unwrap_or(true)
        {
            self.current_profile = self.profiles.keys().next().cloned();
        }
        let valid = match (&self.current_profile, &self.current_installation) {
            (Some(profile_uuid), Some(installation_uuid)) => self
                .profiles
                .get(profile_uuid)
                .map(|profile| profile.contains(installation_uuid))
                .unwrap_or(false),
            _ => false,
        };
        if !valid {
            self.current_installation = self
                .current_profile
                .as_deref()
                .and_then(|uuid| self.profiles.get(uuid))
                .and_then(|profile| profile.installations.first())
                .map(|installation| installation.installation_uuid.clone());
        }
    }

    /// Loads `user_profile.json`. A missing file yields an empty store; a corrupt file is an
    /// error the caller can decide to back up and start over from.
    pub fn load(path: &Path) -> Result<ProfileStore> {
        match fs::read_to_string_if_exists(path)? {
            None => Ok(ProfileStore::new()),
            Some(text) => {
                if text.trim().is_empty() {
                    return Ok(ProfileStore::new());
                }
                ProfileStore::from_json_text(&text)
                    .map_err(|error| error.context(format!("could not load {}", path.display())))
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        fs::write_atomic(path, &self.to_json_text())
    }

    /// Loads the store and applies the selection from the launcher settings, then repairs the
    /// data with [`ProfileStore::validate`].
    pub fn load_with_selection(
        path: &Path,
        last_profile: Option<&str>,
        last_installation: Option<&str>,
    ) -> Result<ProfileStore> {
        let mut store = ProfileStore::load(path)?;
        if let Some(profile) = last_profile {
            if store.profiles.contains_key(profile) {
                store.current_profile = Some(profile.to_owned());
            }
        }
        if let (Some(profile), Some(installation)) = (&store.current_profile, last_installation) {
            if store
                .profiles
                .get(profile)
                .map(|profile| profile.contains(installation))
                .unwrap_or(false)
            {
                store.current_installation = Some(installation.to_owned());
            }
        }
        store.selection();
        store.validate();
        Ok(store)
    }

    /// Repairs every profile: fills in uuids, ensures the synthetic entries and stores the
    /// versioning mode for `latest_*` installations.
    /// Repairs every profile and the current selection; returns `true` when anything changed.
    pub fn validate(&mut self) -> bool {
        let mut changed = false;
        for (uuid, profile) in &mut self.profiles {
            if profile.uuid != *uuid {
                profile.uuid = uuid.clone();
                changed = true;
            }
            if profile.validate() {
                changed = true;
            }
        }
        let before = (
            self.current_profile.clone(),
            self.current_installation.clone(),
        );
        self.selection();
        if before
            != (
                self.current_profile.clone(),
                self.current_installation.clone(),
            )
        {
            changed = true;
        }
        changed
    }

    /// Resolves an installation by profile and installation *name*, as `--launch` does.
    pub fn find_installation(
        &self,
        profile_name: &str,
        installation_name: &str,
    ) -> Result<(String, String)> {
        let (profile_uuid, profile) = self
            .profile_by_name(profile_name)
            .ok_or_else(|| Error::not_found(format!("no profile named '{profile_name}'")))?;
        let installation = profile
            .installations
            .iter()
            .find(|installation| {
                installation
                    .display_label()
                    .eq_ignore_ascii_case(installation_name.trim())
                    || installation
                        .directory_label()
                        .eq_ignore_ascii_case(installation_name.trim())
            })
            .ok_or_else(|| {
                Error::not_found(format!(
                    "profile '{profile_name}' has no installation named '{installation_name}'"
                ))
            })?;
        Ok((profile_uuid.clone(), installation.installation_uuid.clone()))
    }

    /// Every installation of a profile with its resolved version.
    pub fn installations_of(
        &self,
        profile_uuid: &str,
        catalog: &[Version],
    ) -> Vec<(Installation, Option<Version>)> {
        let profile = match self.profiles.get(profile_uuid) {
            Some(profile) => profile,
            None => return Vec::new(),
        };
        profile
            .installations
            .iter()
            .map(|installation| {
                let version = installation.resolve(catalog).cloned();
                (installation.clone(), version)
            })
            .collect()
    }

    /// Writes the GDK install record of an installation's version folder.
    pub fn write_install_record(
        &self,
        profile_uuid: &str,
        installation_uuid: &str,
        profiles_directory: &Path,
        record: &crate::model::InstallRecord,
    ) -> Result<()> {
        let profile = self
            .profiles
            .get(profile_uuid)
            .ok_or_else(|| Error::not_found("that profile does not exist"))?;
        let installation = profile
            .get(installation_uuid)
            .ok_or_else(|| Error::not_found("that installation does not exist"))?;
        let directory = installation.game_directory(&profiles_directory.join(profile.directory()));
        write_install_record(&directory, record)
    }

    /// Reads the GDK install record of an installation, if any.
    pub fn read_install_record(
        &self,
        profile_uuid: &str,
        installation_uuid: &str,
        profiles_directory: &Path,
    ) -> Option<crate::model::InstallRecord> {
        let profile = self.profiles.get(profile_uuid)?;
        let installation = profile.get(installation_uuid)?;
        let directory = installation.game_directory(&profiles_directory.join(profile.directory()));
        read_install_record(&directory)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scratch(name: &str) -> std::path::PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "bedrocklauncher-profile-{}-{}",
            std::process::id(),
            name
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn profiles_round_trip_through_json() {
        let mut store = ProfileStore::new();
        let uuid = store
            .add_profile("Main", None, Some("11111111-1111-4111-8111-111111111111"))
            .unwrap();
        store
            .profiles
            .get_mut(&uuid)
            .unwrap()
            .add(Installation::new("My World", "catalog-uuid"));
        let text = store.to_json_text();
        let reloaded = ProfileStore::from_json_text(&text).unwrap();
        assert_eq!(reloaded.profiles.len(), 1);
        let profile = reloaded.profile(&uuid).unwrap();
        assert_eq!(profile.name, "Main");
        assert!(profile.get("latest_release").is_some());
        assert_eq!(reloaded.version, PROFILE_FILE_VERSION);
    }

    #[test]
    fn json_layout_matches_the_csharp_launcher() {
        let mut store = ProfileStore::new();
        store.add_profile("Main", None, Some("uuid-1")).unwrap();
        let json = Json::parse(&store.to_json_text()).unwrap();
        assert_eq!(json.get("Version"), Some(&Json::Number(2.0)));
        let profile = json.at(&["profiles", "uuid-1"]).unwrap();
        assert_eq!(profile.require_str("Name").unwrap(), "Main");
        assert!(matches!(profile.get("Installations"), Some(Json::Array(_))));
    }

    #[test]
    fn validation_adds_synthetic_entries() {
        let json = Json::parse(
            r#"{"Version":2,"profiles":{"p1":{"Name":"Only","ProfilePath":"Only","Installations":[]}}}"#,
        )
        .unwrap();
        let mut store = ProfileStore::from_json(&json).unwrap();
        store.validate();
        let profile = store.profile("p1").unwrap();
        assert_eq!(profile.installations.len(), 2);
        assert!(profile.get("latest_release").is_some());
        assert!(profile.get("latest_preview").is_some());
        assert_eq!(store.current_profile.as_deref(), Some("p1"));
        assert_eq!(
            store.current_installation.as_deref(),
            Some("latest_release")
        );
    }

    #[test]
    fn duplicate_profiles_are_rejected() {
        let mut store = ProfileStore::new();
        store.add_profile("Main", None, None).unwrap();
        assert!(store.add_profile("main", None, None).is_err());
        assert!(store.add_profile("", None, None).is_err());
        assert!(store
            .add_profile("Second", Some("dir"), Some("fixed"))
            .is_ok());
        assert!(store.add_profile("Third", None, Some("fixed")).is_err());
    }

    #[test]
    fn the_last_profile_cannot_be_removed() {
        let mut store = ProfileStore::new();
        let uuid = store.add_profile("Main", None, None).unwrap();
        assert!(store.remove_profile(&uuid).is_err());
        assert_eq!(store.len(), 1);

        let second = store.add_profile("Alt", None, None).unwrap();
        assert!(store.remove_profile(&uuid).unwrap());
        assert_eq!(store.current_profile.as_deref(), Some(second.as_str()));
        assert!(!store.remove_profile("missing").unwrap());
    }

    #[test]
    fn installations_are_protected() {
        let mut profile = Profile::new("Main", "u", "Main");
        profile.validate();
        assert!(profile.remove("latest_release").is_err());
        let mut installation = Installation::new("Mine", "v");
        installation.installation_uuid = "mine".to_owned();
        profile.add(installation);
        assert!(!profile.add(Installation::latest_release()));
        assert!(profile.remove("mine").is_ok());
        assert!(profile.remove("mine").is_err());
    }

    #[test]
    fn names_resolve_for_launch_arguments() {
        let mut store = ProfileStore::new();
        let uuid = store.add_profile("Main", None, None).unwrap();
        let mut installation = Installation::new("Speedrun", "v");
        installation.installation_uuid = "speedrun".to_owned();
        store.profiles.get_mut(&uuid).unwrap().add(installation);

        let (profile, installation) = store.find_installation("main", "speedrun").unwrap();
        assert_eq!(profile, uuid);
        assert_eq!(installation, "speedrun");
        assert!(store.find_installation("nope", "speedrun").is_err());
        assert!(store.find_installation("main", "nope").is_err());
    }

    #[test]
    fn sorting_and_last_played() {
        let mut profile = Profile::new("Main", "u", "Main");
        let mut old = Installation::new("Zeta", "v");
        old.last_played = Timestamp::from_seconds(100);
        let mut new = Installation::new("Alpha", "v");
        new.last_played = Timestamp::from_seconds(200);
        profile.add(old);
        profile.add(new);

        let by_play = profile.sorted(InstallationSort::LatestPlayed);
        assert_eq!(by_play[0].display_name, "Alpha");
        let by_name: Vec<String> = profile
            .sorted(InstallationSort::Name)
            .iter()
            .map(|installation| installation.installation_uuid.clone())
            .collect();
        let first_by_name = profile.sorted(InstallationSort::Name)[0]
            .installation_uuid
            .clone();
        assert_eq!(by_name[0], first_by_name);

        profile.mark_played(&by_name[1]);
        let by_play = profile.sorted(InstallationSort::LatestPlayed);
        assert_eq!(by_play[0].display_name, "Zeta");
    }

    #[test]
    fn loading_missing_files_yields_empty_stores() {
        let root = scratch("missing");
        let store = ProfileStore::load(&root.join("user_profile.json")).unwrap();
        assert!(store.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn saving_and_reloading_keeps_selection() {
        let root = scratch("save");
        let path = root.join("user_profile.json");
        let mut store = ProfileStore::new();
        let uuid = store.add_profile("Main", None, None).unwrap();
        store.save(&path).unwrap();

        let reloaded =
            ProfileStore::load_with_selection(&path, Some(&uuid), Some("latest_release")).unwrap();
        assert_eq!(reloaded.current_profile.as_deref(), Some(uuid.as_str()));
        assert_eq!(
            reloaded.current_installation.as_deref(),
            Some("latest_release")
        );

        // Stale selections fall back to the first profile/installation.
        let fallback =
            ProfileStore::load_with_selection(&path, Some("gone"), Some("gone")).unwrap();
        assert_eq!(fallback.current_profile.as_deref(), Some(uuid.as_str()));
        assert_eq!(
            fallback.current_installation.as_deref(),
            Some("latest_release")
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_files_are_reported() {
        let root = scratch("corrupt");
        let path = root.join("user_profile.json");
        fs::write(&path, "{ not json").unwrap();
        assert!(ProfileStore::load(&path).is_err());
        fs::write(&path, "[]").unwrap();
        assert!(ProfileStore::load(&path).is_err());
        fs::write(&path, "").unwrap();
        assert!(ProfileStore::load(&path).unwrap().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn profile_directories_are_sanitised() {
        let profile = Profile::new("My Profile", "u", "a/b");
        assert_eq!(profile.directory(), "a_b");
        // A pathname that sanitises to nothing falls back to the name.
        let illegal = Profile::new("Odd", "u", "///");
        assert_eq!(illegal.directory(), "Odd");
        let trimmed = Profile::new("Name", "u", "dir.");
        assert_eq!(trimmed.directory(), "dir");
        let unnamed = Profile::new("Name Only", "u", "");
        assert_eq!(unnamed.directory(), "Name Only");
    }
}
