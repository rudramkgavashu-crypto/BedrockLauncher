//! Launching the game and managing installed versions.

pub mod download;
pub mod package;
pub mod versions;

pub use download::{
    download, memory_source, ChunkSource, DownloadJob, DownloadOutcome, DownloadProgress,
    NoProgress, ProgressSink, RecordingProgress,
};
pub use package::{choose_gdk_source, copy_directory, PackageManager};
pub use versions::{CatalogSource, RefreshReport, VersionService};
