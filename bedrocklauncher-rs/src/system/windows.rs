//! Windows integration: package deployment through PowerShell/Gaming Services and protocol
//! activation.
//!
//! The C# launcher used the `Windows.Management.Deployment` WinRT API. This rewrite drives the
//! same operations through documented PowerShell cmdlets (`Add-AppxPackage`,
//! `Get-AppxPackage`, `Remove-AppxPackage`) and the `explorer.exe` protocol handler, so the Rust
//! binary needs no COM interop. Everything goes through [`CommandRunner`], which keeps the logic
//! testable on any platform.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::model::gdk::{GdkPackageIdentity, InstallRecord};
use crate::model::{has_playable_files, Version, VersionType};
use crate::system::process::{run_powershell, CommandRunner};

/// Quoting for a single PowerShell string literal.
fn ps(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// Info about one registered package (the subset the launcher cares about).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredPackage {
    pub full_name: String,
    pub family_name: String,
    pub install_location: String,
    pub architecture: String,
}

impl RegisteredPackage {
    pub fn identity(&self) -> Option<GdkPackageIdentity> {
        GdkPackageIdentity::parse(&self.full_name)
    }

    pub fn install_location(&self) -> Option<&str> {
        if self.install_location.trim().is_empty() {
            None
        } else {
            Some(self.install_location.trim())
        }
    }

    /// The install folder as a path, when Windows reported one.
    pub fn install_path(&self) -> Option<PathBuf> {
        self.install_location().map(PathBuf::from)
    }
}

/// Runs a fixed set of deployment operations.
#[allow(missing_debug_implementations)] // holds trait objects (runner, transport)
pub struct PackageDeployer<'a> {
    runner: &'a dyn CommandRunner,
}

impl<'a> PackageDeployer<'a> {
    pub fn new(runner: &'a dyn CommandRunner) -> PackageDeployer<'a> {
        PackageDeployer { runner }
    }

    /// Lists the packages of a family (`Get-AppxPackage -Name <family>`).
    pub fn list_packages(&self, family_name: &str) -> Result<Vec<RegisteredPackage>> {
        let script = format!(
            "Get-AppxPackage -PackageTypeFilter Any | Where-Object {{ $_.PackageFamilyName -eq {} }} | \
             ForEach-Object {{ $_.PackageFullName + '|' + $_.PackageFamilyName + '|' + $_.InstallLocation + '|' + $_.Architecture }}",
            ps(family_name)
        );
        let output = run_powershell(self.runner, &script)?;
        Ok(parse_package_list(&output))
    }

    /// Installs a loose (development) package or an MSIXVC package.
    ///
    /// Loose packages use `-Register`, which the C# launcher's `DevelopmentMode` deployment option
    /// matched. MSIXVC packages are installed through Gaming Services, so they are staged with
    /// `-Path` and no development flag.
    pub fn install_package(&self, package: &Path, loose: bool) -> Result<()> {
        let path = package.display().to_string();
        let script = if loose {
            format!(
                "Add-AppxPackage -Register {} -DisableDevelopmentMode:$false",
                ps(&(path.clone() + "\\AppxManifest.xml"))
            )
        } else {
            format!("Add-AppxPackage -Path {}", ps(&path))
        };
        run_powershell(self.runner, &script).map(|_| ())
    }

    /// Installs an extracted UWP version folder (registering its manifest).
    pub fn register_loose_package(&self, version_directory: &Path) -> Result<()> {
        let manifest = version_directory.join("AppxManifest.xml");
        if !manifest.exists() {
            return Err(Error::not_found(format!(
                "{} has no AppxManifest.xml to register",
                version_directory.display()
            )));
        }
        self.install_package(version_directory, true)
    }

    /// Installs a downloaded GDK package.
    pub fn install_gdk_package(&self, package: &Path) -> Result<()> {
        if !package.exists() {
            return Err(Error::not_found(format!(
                "{} does not exist",
                package.display()
            )));
        }
        self.install_package(package, false)
    }

    /// Removes a package by full name (`Remove-AppxPackage`, current user only).
    pub fn remove_package(&self, full_name: &str) -> Result<()> {
        let script = format!(
            "Remove-AppxPackage -Package {} -ErrorAction Stop",
            ps(full_name)
        );
        run_powershell(self.runner, &script).map(|_| ())
    }

    /// Waits until the package shows up in the deployment list and returns it.
    ///
    /// Deployment is asynchronous; the C# launcher polled the package manager. The poll count is
    /// small and the caller decides how to report a timeout.
    pub fn wait_for_package(
        &self,
        identity: &GdkPackageIdentity,
        attempts: usize,
    ) -> Result<RegisteredPackage> {
        let mut last_error = None;
        for _ in 0..attempts.max(1) {
            match self.list_packages(&identity.family_name()) {
                Ok(packages) => {
                    if let Some(found) = packages.iter().find(|package| {
                        package
                            .identity()
                            .map(|parsed| &parsed == identity)
                            .unwrap_or(false)
                    }) {
                        return Ok(found.clone());
                    }
                    last_error = None;
                }
                Err(error) => last_error = Some(error),
            }
        }
        match last_error {
            Some(error) => Err(error),
            None => Err(Error::state(format!(
                "{} did not register within the expected time",
                identity.full_name()
            ))),
        }
    }

    /// Activates an application through its protocol handler.
    pub fn activate_uri(&self, uri: &str) -> Result<()> {
        self.runner
            .spawn_detached("explorer.exe", &[uri.to_owned()])
    }

    /// Opens a folder in Explorer.
    pub fn open_directory(&self, directory: &Path) -> Result<()> {
        self.runner
            .spawn_detached("explorer.exe", &[directory.display().to_string()])
    }
}

/// Parses `full|family|location|architecture` lines.
pub fn parse_package_list(output: &str) -> Vec<RegisteredPackage> {
    output
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() {
                return None;
            }
            let mut parts = line.splitn(4, '|');
            let full_name = parts.next()?.trim().to_owned();
            let family_name = parts.next().unwrap_or("").trim().to_owned();
            let install_location = parts.next().unwrap_or("").trim().to_owned();
            let architecture = parts.next().unwrap_or("").trim().to_ascii_lowercase();
            if full_name.is_empty() || family_name.is_empty() {
                return None;
            }
            Some(RegisteredPackage {
                full_name,
                family_name,
                install_location,
                architecture,
            })
        })
        .collect()
}

/// URI used to start the game (`minecraft:` or `minecraft-preview:`).
pub fn launch_uri(version_type: VersionType) -> String {
    format!("{}:", version_type.uri_scheme())
}

/// URI used to start Creator Tools, as documented by Mojang (case-sensitive).
pub fn editor_uri(version_type: VersionType) -> String {
    format!("{}://creator/?Editor=true", version_type.uri_scheme())
}

/// True when the version's channel supports Creator Tools.
pub fn supports_editor(version: &Version) -> bool {
    let minimum = match version.version_type {
        VersionType::Preview => crate::model::version::FIRST_EDITOR_PREVIEW,
        _ => crate::model::version::FIRST_EDITOR_RELEASE,
    };
    match (
        version.number(),
        crate::util::text::VersionNumber::parse_prefix(minimum),
    ) {
        (Some(number), Some(minimum)) => number >= minimum,
        _ => false,
    }
}

/// A short, user-facing description of why a version cannot be launched yet.
pub fn launch_blocker(version: &Version, version_directory: &Path) -> Option<String> {
    if version.package_type == crate::model::PackageType::Gdk {
        if version.required_gdk_package.is_none() {
            return Some(format!(
                "Minecraft {} has no GDK package recorded in the catalogue and cannot be launched.",
                version.name
            ));
        }
        if !has_playable_files(version_directory, version) {
            return Some(format!(
                "The {} package of Minecraft {} has not been downloaded yet.",
                version.package_type, version.name
            ));
        }
    } else if !has_playable_files(version_directory, version) {
        return Some(format!(
            "Minecraft {} is not installed in {}.",
            version.name,
            version_directory.display()
        ));
    }
    None
}

/// Builds the info line the launcher shows after a successful launch.
pub fn launch_summary(version: &Version, editor: bool) -> String {
    if editor {
        format!("Creator Tools is starting for Minecraft {}", version.name)
    } else {
        format!("Minecraft {} is starting", version.name)
    }
}

/// Attempts to determine whether a GDK package installed by Windows is the required one.
///
/// The C# launcher validated `InstalledPackageFullName == required` and wrote a metadata record.
/// This helper expresses the same decision.
pub fn validate_install(
    required: &GdkPackageIdentity,
    installed: &RegisteredPackage,
    launch_helper_sha256: &str,
) -> Result<InstallRecord> {
    let parsed = installed
        .identity()
        .ok_or_else(|| Error::state("the installed package has an unreadable identity"))?;
    if &parsed != required {
        return Err(Error::state(format!(
            "Windows installed {} but {} was required",
            parsed.full_name(),
            required.full_name()
        )));
    }
    let install_location = installed
        .install_location()
        .ok_or_else(|| Error::state("Windows did not report an install location"))?;
    Ok(InstallRecord {
        minecraft_version: String::new(),
        version_uuid: String::new(),
        version_type: String::new(),
        package_type: "GDK".to_owned(),
        required_package_full_name: required.full_name(),
        installed_package_full_name: parsed.full_name(),
        package_family_name: parsed.family_name(),
        architecture: parsed.architecture().to_owned(),
        install_location: install_location.to_owned(),
        launch_helper_sha256: launch_helper_sha256.to_owned(),
        installed_via: "Windows/GamingServices".to_owned(),
        validated_utc: crate::util::Timestamp::now().to_iso8601(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{PackageType, Version};
    use crate::system::process::{ProcessOutput, ScriptedRunner};
    use std::path::Path;

    fn identity() -> GdkPackageIdentity {
        GdkPackageIdentity::new(
            "Microsoft.MinecraftUWP",
            [1, 21, 12004, 0],
            "x64",
            "8wekyb3d8bbwe",
        )
        .unwrap()
    }

    #[test]
    fn uris_and_editor_support() {
        assert_eq!(launch_uri(VersionType::Release), "minecraft:");
        assert_eq!(launch_uri(VersionType::Preview), "minecraft-preview:");
        assert_eq!(
            editor_uri(VersionType::Preview),
            "minecraft-preview://creator/?Editor=true"
        );

        let new_release = Version::new("a", "a", "1.21.50", VersionType::Release, "x64");
        assert!(supports_editor(&new_release));
        let old_release = Version::new("b", "b", "1.21.40.1", VersionType::Release, "x64");
        assert!(!supports_editor(&old_release));
        let preview = Version::new("c", "c", "1.19.80.20", VersionType::Preview, "x64");
        assert!(supports_editor(&preview));
        assert!(!supports_editor(&Version::new(
            "d",
            "d",
            "wat",
            VersionType::Release,
            "x64"
        )));
    }

    #[test]
    fn package_lists_are_parsed() {
        let output = "Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe|Microsoft.MinecraftUWP_8wekyb3d8bbwe|C:\\Program Files\\WindowsApps\\x|X64\n\n";
        let packages = parse_package_list(output);
        assert_eq!(packages.len(), 1);
        assert_eq!(packages[0].architecture, "x64");
        assert_eq!(
            packages[0].install_location(),
            Some("C:\\Program Files\\WindowsApps\\x")
        );
        assert_eq!(packages[0].identity(), Some(identity()));
        assert!(parse_package_list("junk").is_empty());
    }

    #[test]
    fn installs_register_loose_packages() {
        let runner = ScriptedRunner::new();
        let deployer = PackageDeployer::new(&runner);
        let directory = std::env::temp_dir().join("bedrocklauncher-uwp-register");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("AppxManifest.xml"), "<Package/>").unwrap();

        deployer.register_loose_package(&directory).unwrap();
        let invocations = runner.invocations();
        assert!(invocations[0]
            .1
            .iter()
            .any(|arg| arg.contains("Add-AppxPackage -Register")));

        let empty = std::env::temp_dir().join("bedrocklauncher-empty-register");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(deployer.register_loose_package(&empty).is_err());
        let _ = std::fs::remove_dir_all(&directory);
        let _ = std::fs::remove_dir_all(&empty);
    }

    #[test]
    fn gdk_install_requires_the_file() {
        let runner = ScriptedRunner::new();
        let deployer = PackageDeployer::new(&runner);
        assert!(deployer
            .install_gdk_package(Path::new("/nope/x.msixvc"))
            .is_err());

        let file = std::env::temp_dir().join("bedrocklauncher-test.msixvc");
        std::fs::write(&file, b"x").unwrap();
        deployer.install_gdk_package(&file).unwrap();
        assert!(runner.was_called_with("Add-AppxPackage -Path"));
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn failures_surface_as_process_errors() {
        let runner = ScriptedRunner::new();
        runner.respond(
            "Add-AppxPackage",
            ProcessOutput {
                status: 1,
                stdout: String::new(),
                stderr: "0x80073CF3".to_owned(),
            },
        );
        let deployer = PackageDeployer::new(&runner);
        let file = std::env::temp_dir().join("bedrocklauncher-fail.msixvc");
        std::fs::write(&file, b"x").unwrap();
        let error = deployer.install_gdk_package(&file).unwrap_err();
        assert!(error.to_string().contains("0x80073CF3"));
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn waits_for_installed_packages() {
        let runner = ScriptedRunner::new();
        runner.respond_ok(
            "Get-AppxPackage",
            "Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe|Microsoft.MinecraftUWP_8wekyb3d8bbwe|C:\\x|x64",
        );
        let deployer = PackageDeployer::new(&runner);
        let found = deployer.wait_for_package(&identity(), 2).unwrap();
        assert_eq!(found.full_name, identity().full_name());

        let empty = ScriptedRunner::new();
        let deployer = PackageDeployer::new(&empty);
        let error = deployer.wait_for_package(&identity(), 2).unwrap_err();
        assert_eq!(error.kind(), crate::error::ErrorKind::State);
    }

    #[test]
    fn install_validation_compares_identities() {
        let installed = RegisteredPackage {
            full_name: identity().full_name(),
            family_name: identity().family_name(),
            install_location: "C:\\games".to_owned(),
            architecture: "x64".to_owned(),
        };
        let record = validate_install(&identity(), &installed, "abc").unwrap();
        assert_eq!(record.install_location, "C:\\games");
        assert_eq!(record.launch_helper_sha256, "abc");

        let mut other = installed.clone();
        other.full_name = "junk".to_owned();
        assert!(validate_install(&identity(), &other, "").is_err());

        let mismatch = RegisteredPackage {
            full_name: "Microsoft.MinecraftUWP_1.21.12005.0_x64__8wekyb3d8bbwe".to_owned(),
            ..installed.clone()
        };
        assert!(validate_install(&identity(), &mismatch, "").is_err());

        let no_location = RegisteredPackage {
            install_location: String::new(),
            ..installed
        };
        assert!(validate_install(&identity(), &no_location, "").is_err());
    }

    #[test]
    fn launch_blockers_explain_missing_files() {
        let root = std::env::temp_dir().join("bedrocklauncher-blocker");
        let _ = std::fs::remove_dir_all(&root);
        let version = Version::new("u", "u", "1.21.120.4", VersionType::Release, "x64");
        let blocker = launch_blocker(&version, &root).unwrap();
        assert!(blocker.contains("is not installed"));

        let mut gdk = version.clone();
        gdk.package_type = PackageType::Gdk;
        let blocker = launch_blocker(&gdk, &root).unwrap();
        assert!(blocker.contains("no GDK package"));
        assert!(launch_summary(&version, false).contains("is starting"));
        assert!(launch_summary(&version, true).contains("Creator Tools"));
    }
}
