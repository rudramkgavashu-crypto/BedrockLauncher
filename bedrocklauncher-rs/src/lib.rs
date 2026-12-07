//! BedrockLauncher - the Rust core of the unofficial Minecraft Bedrock launcher.
//!
//! The original launcher was a WPF application whose logic lived in the view models. This crate
//! keeps that behaviour in a UI-independent library so it can be driven by the CLI
//! (`src/main.rs`) and by any future front end:
//!
//! ```text
//! cli      command line parsing and the maintenance commands
//! config   file locations (%APPDATA%\.minecraft_bedrock), settings
//! model    versions, GDK package identities, installations, profiles and their JSON shapes
//! net      HTTP transport abstraction, catalogue sources, offline cache
//! launcher catalogue refresh, downloads, install/uninstall, launch pipeline
//! system   child processes, Windows package deployment and protocol activation
//! app      the object that wires all of the above together
//! ```
//!
//! The crate has no external dependencies: JSON, MD5/SHA-256 and UTC time formatting are
//! implemented in [`util`].

#![forbid(unsafe_op_in_unsafe_fn)]
#![warn(missing_debug_implementations)]

pub mod app;
pub mod cli;
pub mod config;
pub mod error;
pub mod launcher;
pub mod log;
pub mod model;
pub mod net;
pub mod system;
pub mod util;

pub use app::{App, LaunchReport};
pub use config::{LauncherPaths, Settings};
pub use error::{Error, ErrorKind, Result};
pub use model::{Installation, Profile, ProfileStore, Version, VersionCatalog, VersionType};

/// Version of the launcher itself.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Product name used in window titles and messages.
pub const PRODUCT_NAME: &str = "BedrockLauncher";

/// One-line identification, e.g. `BedrockLauncher 2.0.0 (rust)`.
pub fn version_line() -> String {
    format!("{PRODUCT_NAME} {VERSION} (rust)")
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_line_is_stable() {
        assert!(super::version_line().contains(super::VERSION));
        assert!(super::version_line().starts_with(super::PRODUCT_NAME));
    }
}
