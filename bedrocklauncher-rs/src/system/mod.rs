//! Host integration: child processes and Windows package deployment.

pub mod process;
pub mod windows;

pub use process::{CommandRunner, ProcessOutput, ScriptedRunner, SystemRunner};
pub use windows::{editor_uri, launch_uri, PackageDeployer, RegisteredPackage};
