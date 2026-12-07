//! Domain types shared by the catalogs, the profile store, the package manager and the UI.
//!
//! Everything here is plain data plus the derived values the C# launcher computed with
//! `[JsonIgnore]` getters (`IsInstalled`, `DisplayName`, `GameDirectory`, ...). The JSON shape is
//! kept compatible with files written by the C# launcher so existing installations keep working.

pub mod catalog;
pub mod gdk;
pub mod installation;
pub mod profile;
pub mod version;

pub use catalog::{CatalogEntry, VersionCatalog};
pub use gdk::{GdkPackageIdentity, InstallRecord};
pub use installation::{
    has_playable_files, read_install_record, write_install_record, Installation, InstallationSort,
    VersioningMode,
};
pub use profile::{Profile, ProfileStore};
pub use version::{
    PackageType, Version, VersionType, FIRST_GDK_VERSION, LATEST_BETA_UUID, LATEST_PREVIEW_UUID,
    LATEST_RELEASE_UUID, MICROSOFT_PUBLISHER_ID,
};
