//! Installing and removing versions.
//!
//! Two flows exist, mirroring the C# `PackageHandler`:
//!
//! * **UWP** builds are downloaded as a `.appx`/zip archive and extracted into the version folder;
//!   the loose manifest is then registered with Windows when the version is played.
//! * **GDK** builds are a single `.msixvc` package whose file name *is* its identity. The package
//!   is downloaded into the version folder, Windows installs it, and the launcher verifies the
//!   installed identity before writing `metadata.json`.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::launcher::download::{
    download, ChunkSource, DownloadJob, DownloadOutcome, ProgressSink,
};
use crate::launcher::versions::VersionService;
use crate::model::gdk::{GdkPackageIdentity, InstallRecord};
use crate::model::{has_playable_files, write_install_record, PackageType, Version};
use crate::system::windows::{validate_install, PackageDeployer};
use crate::system::CommandRunner;
use crate::util::fs;

/// State of an installation step, used for the UI status strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Pending,
    Running,
    Done,
    Failed,
}

impl StepState {
    pub fn as_str(self) -> &'static str {
        match self {
            StepState::Pending => "pending",
            StepState::Running => "running",
            StepState::Done => "done",
            StepState::Failed => "failed",
        }
    }
}

/// Progress through an install/uninstall operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallReport {
    pub version: String,
    pub directory: PathBuf,
    pub download: Option<DownloadOutcome>,
    pub registered: bool,
    pub steps: Vec<(String, StepState)>,
}

impl InstallReport {
    fn new(version: &Version, directory: PathBuf) -> InstallReport {
        InstallReport {
            version: version.name.clone(),
            directory,
            download: None,
            registered: false,
            steps: Vec::new(),
        }
    }

    fn step(&mut self, name: impl Into<String>, state: StepState) {
        self.steps.push((name.into(), state));
    }

    pub fn failed_steps(&self) -> usize {
        self.steps
            .iter()
            .filter(|(_, state)| *state == StepState::Failed)
            .count()
    }

    pub fn describe(&self) -> String {
        if self.failed_steps() > 0 {
            return format!("Minecraft {} failed to install", self.version);
        }
        let mut text = format!("Minecraft {} installed", self.version);
        if let Some(download) = &self.download {
            text.push_str(&format!(" ({})", download.describe()));
        }
        text
    }
}

/// Installer for the current launcher session.
#[allow(missing_debug_implementations)] // holds trait objects (runner, transport)
pub struct PackageManager<'a> {
    paths: crate::config::LauncherPaths,
    runner: &'a dyn CommandRunner,
}

impl<'a> PackageManager<'a> {
    pub fn new(
        paths: crate::config::LauncherPaths,
        runner: &'a dyn CommandRunner,
    ) -> PackageManager<'a> {
        PackageManager { paths, runner }
    }

    pub fn deployer(&self) -> PackageDeployer<'a> {
        PackageDeployer::new(self.runner)
    }

    /// Folder that holds the game files for a version (`<data>/versions/<version>`).
    pub fn version_directory(&self, version: &Version) -> PathBuf {
        self.paths.version_directory(&version.folder_name())
    }

    /// True when the version can be played from its folder.
    pub fn is_installed(&self, version: &Version) -> bool {
        has_playable_files(&self.version_directory(version), version)
    }

    /// Installs a UWP build: downloads the `.appx` archive through `source`, unpacks it into the
    /// version folder and writes the package id marker the launcher uses to recognise the folder.
    pub fn install_uwp(
        &self,
        version: &Version,
        url: &str,
        source: &dyn ChunkSource,
        progress: &dyn ProgressSink,
        chunk_size: usize,
    ) -> Result<InstallReport> {
        if version.package_type != PackageType::Uwp {
            return Err(Error::invalid("install_uwp needs a UWP version"));
        }
        let directory = self.version_directory(version);
        fs::create_dir_all(&directory)?;
        // Nothing is written next to a folder that already holds the game.
        if has_playable_files(&directory, version) {
            let mut report = InstallReport::new(version, directory);
            report.step("already installed", StepState::Done);
            return Ok(report);
        }

        let archive = self
            .paths
            .data_root()
            .join("downloads")
            .join(format!("{}-{}.appx", version.name, version.architecture));
        let job = DownloadJob::new(url, archive.clone());
        let outcome = download(&job, source, progress, chunk_size, 1_000_000).map_err(|error| {
            error.context(format!("could not download Minecraft {}", version.name))
        })?;
        let mut report = self.unpack_into(&archive, &directory, version)?;
        report.download = Some(outcome);
        Ok(report)
    }

    /// Installs a UWP build from an archive that is already on disk (the `.appx` kept in
    /// `<data>/downloads`).
    pub fn install_archive(&self, version: &Version, archive: &Path) -> Result<InstallReport> {
        if version.package_type != PackageType::Uwp {
            return Err(Error::invalid("install_archive needs a UWP version"));
        }
        if !archive.is_file() {
            return Err(Error::not_found(format!(
                "{} does not exist",
                archive.display()
            )));
        }
        let directory = self.version_directory(version);
        fs::create_dir_all(&directory)?;
        if has_playable_files(&directory, version) {
            let mut report = InstallReport::new(version, directory);
            report.step("already installed", StepState::Done);
            return Ok(report);
        }
        self.unpack_into(archive, &directory, version)
    }

    /// Installs a version whose files are already in `source_directory` (an unpacked package,
    /// e.g. produced by the archiver or placed there by the user). This is the path the CLI takes,
    /// and the one tests exercise.
    pub fn install_from_directory(
        &self,
        version: &Version,
        source_directory: &Path,
    ) -> Result<InstallReport> {
        if !source_directory.is_dir() {
            return Err(Error::not_found(format!(
                "{} is not a directory",
                source_directory.display()
            )));
        }
        let directory = self.version_directory(version);
        let mut report = InstallReport::new(version, directory.clone());
        // Copying onto itself (the staged folder is the version folder) must not recurse.
        let same = directory.exists()
            && source_directory
                .canonicalize()
                .ok()
                .zip(directory.canonicalize().ok())
                .map(|(left, right)| left == right)
                .unwrap_or(false);
        report.step("prepare folder", StepState::Running);
        fs::create_dir_all(&directory)?;
        if !same {
            copy_directory(source_directory, &directory)?;
        }
        report.step("prepare folder", StepState::Done);
        self.finish_uwp_install(version, &directory, &mut report)?;
        Ok(report)
    }

    /// Unpacks `archive` into the version folder and verifies the result.
    fn unpack_into(
        &self,
        archive: &Path,
        directory: &Path,
        version: &Version,
    ) -> Result<InstallReport> {
        let mut report = InstallReport::new(version, directory.to_path_buf());
        report.step("download package", StepState::Done);
        match self.extract_archive(archive, directory) {
            // A `package` is either a folder or an archive, both handled by [`extract_archive`].
            Ok(_entries) => report.step("extract files", StepState::Done),
            Err(error) => {
                report.step("extract files", StepState::Failed);
                return Err(error.context("the package could not be extracted"));
            }
        }
        self.finish_uwp_install(version, directory, &mut report)?;
        Ok(report)
    }

    fn finish_uwp_install(
        &self,
        version: &Version,
        directory: &Path,
        report: &mut InstallReport,
    ) -> Result<()> {
        fs::write_atomic(directory.join("PackageID.txt"), &version.package_id)?;
        report.step("write package marker", StepState::Done);

        if !has_playable_files(directory, version) {
            report.step("verify files", StepState::Failed);
            return Err(Error::state(format!(
                "Minecraft {} was downloaded but the game files are incomplete (Minecraft.Windows.exe and AppxManifest.xml are required)",
                version.name
            )));
        }
        report.step("verify files", StepState::Done);
        Ok(())
    }

    /// Extracts an `.appx`/zip with the built-in ZIP reader.
    pub fn extract_archive(&self, archive: &Path, destination: &Path) -> Result<usize> {
        let archive = crate::util::zip::ZipArchive::open_file(archive)
            .map_err(|error| error.context(format!("could not open {}", archive.display())))?;
        archive.extract_to(destination)
    }

    /// Installs a GDK build: downloads the exact package into the version folder, lets Windows
    /// install it, verifies the identity and records the result.
    pub fn install_gdk(
        &self,
        version: &Version,
        url: &str,
        source: &dyn ChunkSource,
        progress: &dyn ProgressSink,
        chunk_size: usize,
        launch_helper_sha256: &str,
    ) -> Result<InstallReport> {
        let package = version.required_gdk_package.clone().ok_or_else(|| {
            Error::state(format!(
                "Minecraft {} has no GDK package recorded in the catalogue",
                version.name
            ))
        })?;

        let directory = self.version_directory(version);
        fs::create_dir_all(&directory)?;
        let mut report = InstallReport::new(version, directory.clone());
        report.step("prepare folder", StepState::Done);

        let package_path = directory.join(package.package_file_name());
        let job = DownloadJob::new(url, package_path.clone());
        report.step("download package", StepState::Running);
        let outcome = download(&job, source, progress, chunk_size, 1_000_000).map_err(|error| {
            error.context(format!("could not download {}", package.full_name()))
        })?;
        report.step("download package", StepState::Done);
        report.download = Some(outcome);

        if !package_path.exists() {
            report.step("verify package", StepState::Failed);
            return Err(Error::state(format!(
                "{} was expected in {}",
                package.package_file_name(),
                directory.display()
            )));
        }
        report.step("verify package", StepState::Done);

        report.step("install with Windows", StepState::Running);
        let deployer = self.deployer();
        if let Err(error) = deployer.install_gdk_package(&package_path) {
            report.step("install with Windows", StepState::Failed);
            return Err(error);
        }
        report.step("install with Windows", StepState::Done);

        report.step("verify installed package", StepState::Running);
        let installed = deployer.wait_for_package(&package, 5).map_err(|error| {
            report.step("verify installed package", StepState::Failed);
            error
        })?;
        let mut record = validate_install(&package, &installed, launch_helper_sha256)?;
        record.minecraft_version = version.name.clone();
        record.version_uuid = version.uuid.clone();
        record.version_type = version.version_type.as_str().to_owned();
        write_install_record(&directory, &record)?;
        report.step("verify installed package", StepState::Done);
        report.registered = true;
        Ok(report)
    }

    /// Removes a version folder. Windows packages of GDK builds are deregistered first.
    pub fn uninstall(&self, version: &Version, keep_package: bool) -> Result<PathBuf> {
        let directory = self.version_directory(version);

        if version.package_type == PackageType::Gdk {
            if let Some(record) = crate::model::installation::read_install_record(&directory) {
                if !keep_package {
                    self.deployer()
                        .remove_package(&record.installed_package_full_name)?;
                }
            }
        }

        if directory.exists() {
            std::fs::remove_dir_all(&directory).map_err(|error| {
                Error::io(format!("could not delete {}", directory.display()), error)
            })?;
        }
        Ok(directory)
    }

    /// Opens a version folder in Explorer.
    pub fn open_directory(&self, version: &Version) -> Result<()> {
        let directory = self.version_directory(version);
        fs::create_dir_all(&directory)?;
        self.deployer().open_directory(&directory)
    }
}

/// Recursively copies a directory tree, creating `destination` as needed.
pub fn copy_directory(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)?;
    let entries = std::fs::read_dir(source)
        .map_err(|error| Error::io(format!("could not list {}", source.display()), error))?;
    for entry in entries {
        let entry = entry
            .map_err(|error| Error::io(format!("could not list {}", source.display()), error))?;
        let path = entry.path();
        let target = destination.join(entry.file_name());
        let file_type = entry
            .file_type()
            .map_err(|error| Error::io(format!("could not inspect {}", path.display()), error))?;
        if file_type.is_dir() {
            copy_directory(&path, &target)?;
        } else if file_type.is_file() {
            fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

/// Resolves the URL the downloader should use for a GDK version.
///
/// Only resources that name exactly the required package (and therefore the same bytes) are
/// considered, so a stale mirror can never install a different build.
pub fn choose_gdk_source<'a>(catalog: &'a VersionService, version: &Version) -> Result<&'a str> {
    let package = version
        .required_gdk_package
        .as_ref()
        .ok_or_else(|| Error::state("this GDK version has no required package"))?;
    let entry = catalog.catalog().find(&version.uuid).ok_or_else(|| {
        Error::not_found(format!("{} is not in the version catalogue", version.name))
    })?;
    let usable: Vec<&String> = entry
        .download_urls
        .iter()
        .filter(|url| {
            GdkPackageIdentity::parse_from_url(url)
                .map(|parsed| &parsed == package)
                .unwrap_or(false)
        })
        .collect();
    usable.first().map(|url| url.as_str()).ok_or_else(|| {
        Error::state(format!(
            "no downloadable resource matches the {} package of Minecraft {}",
            package.full_name(),
            version.name
        ))
    })
}

/// Picks the package file a GDK version should have after a successful download.
pub fn expected_package_file(version: &Version) -> Option<PathBuf> {
    version
        .required_gdk_package
        .as_ref()
        .map(|package| PathBuf::from(package.package_file_name()))
}

/// Builds the install record for a version that Windows already installed, for the
/// "import existing install" flow.
pub fn record_for_existing(
    version: &Version,
    installed: &crate::system::RegisteredPackage,
    launch_helper_sha256: &str,
) -> Result<InstallRecord> {
    let required = version
        .required_gdk_package
        .as_ref()
        .ok_or_else(|| Error::state("this GDK version has no required package"))?;
    let mut record = validate_install(required, installed, launch_helper_sha256)?;
    record.minecraft_version = version.name.clone();
    record.version_uuid = version.uuid.clone();
    record.version_type = version.version_type.as_str().to_owned();
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launcher::download::{memory_source, RecordingProgress};
    use crate::model::catalog::CatalogEntry;
    use crate::model::{VersionCatalog, VersionType};
    use crate::system::{RegisteredPackage, ScriptedRunner};
    use std::fs as std_fs;

    const URL: &str = "http://assets1.xboxlive.com/dlp/x/Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc";

    fn scratch(name: &str) -> PathBuf {
        let mut root = std::env::temp_dir();
        root.push(format!(
            "bedrocklauncher-package-{}-{}",
            std::process::id(),
            name
        ));
        let _ = std_fs::remove_dir_all(&root);
        std_fs::create_dir_all(&root).unwrap();
        root
    }

    fn gdk_version() -> Version {
        let package = GdkPackageIdentity::new(
            "Microsoft.MinecraftUWP",
            [1, 21, 12004, 0],
            "x64",
            "8wekyb3d8bbwe",
        )
        .unwrap();
        let mut version = Version::new(
            "gdk-uuid",
            "pkg-id",
            "1.21.120.4",
            VersionType::Release,
            "x64",
        );
        version.package_type = PackageType::Gdk;
        version.required_gdk_package = Some(package);
        version
    }

    #[test]
    fn gdk_install_flow_writes_record() {
        let root = scratch("gdk-install");
        let paths = crate::config::LauncherPaths::new(&root, true, "", None);
        paths.prepare().unwrap();
        let runner = ScriptedRunner::new();
        runner.respond_ok(
            "Get-AppxPackage",
            "Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe|Microsoft.MinecraftUWP_8wekyb3d8bbwe|C:\\WindowsApps\\mc|x64",
        );
        let manager = PackageManager::new(paths.clone(), &runner);
        let version = gdk_version();
        let progress = RecordingProgress::new();

        let report = manager
            .install_gdk(
                &version,
                "https://example.invalid/pkg.msixvc",
                &memory_source(vec![1u8; 32], 8),
                &progress,
                8,
                "helper-sha",
            )
            .unwrap();
        assert!(report.registered);
        assert_eq!(report.failed_steps(), 0);
        assert!(report.describe().contains("installed"));
        assert!(manager.is_installed(&version));

        let directory = manager.version_directory(&version);
        let record = crate::model::installation::read_install_record(&directory).unwrap();
        assert_eq!(record.minecraft_version, "1.21.120.4");
        assert_eq!(record.launch_helper_sha256, "helper-sha");
        assert!(record.documents(&version.required_gdk_package.clone().unwrap()));
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn gdk_install_requires_a_package_identity() {
        let root = scratch("gdk-none");
        let paths = crate::config::LauncherPaths::new(&root, true, "", None);
        let runner = ScriptedRunner::new();
        let manager = PackageManager::new(paths, &runner);
        let mut version = gdk_version();
        version.required_gdk_package = None;
        let error = manager
            .install_gdk(
                &version,
                "https://example.invalid/pkg.msixvc",
                &memory_source(b"x".to_vec(), 8),
                &crate::launcher::download::NoProgress,
                8,
                "",
            )
            .unwrap_err();
        assert!(error.to_string().contains("no GDK package"));
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn gdk_install_fails_when_windows_rejects_it() {
        let root = scratch("gdk-reject");
        let paths = crate::config::LauncherPaths::new(&root, true, "", None);
        let runner = ScriptedRunner::new();
        runner.respond_fail("Add-AppxPackage", "0x80073D02");
        let manager = PackageManager::new(paths, &runner);
        let error = manager
            .install_gdk(
                &gdk_version(),
                "https://example.invalid/pkg.msixvc",
                &memory_source(b"x".to_vec(), 8),
                &crate::launcher::download::NoProgress,
                8,
                "",
            )
            .unwrap_err();
        assert!(error.to_string().contains("0x80073D02"));
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn uwp_installs_from_an_unpacked_folder() {
        let root = scratch("uwp");
        let paths = crate::config::LauncherPaths::new(&root, true, "", None);
        paths.prepare().unwrap();
        let runner = ScriptedRunner::new();
        let version = Version::new("u", "pkg", "1.21.50.1", VersionType::Release, "x64");
        let manager = PackageManager::new(paths, &runner);

        let staged = root.join("staged");
        std_fs::create_dir_all(&staged).unwrap();
        std_fs::write(staged.join("Minecraft.Windows.exe"), b"exe").unwrap();
        std_fs::write(staged.join("AppxManifest.xml"), b"<Package/>").unwrap();

        let report = manager.install_from_directory(&version, &staged).unwrap();
        assert_eq!(report.failed_steps(), 0);
        assert_eq!(report.describe(), "Minecraft 1.21.50.1 installed");
        assert!(manager.is_installed(&version));
        assert_eq!(
            std_fs::read_to_string(manager.version_directory(&version).join("PackageID.txt"))
                .unwrap(),
            "pkg"
        );

        // Installing again is a no-op that still reports success.
        let again = manager.install_from_directory(&version, &staged).unwrap();
        assert_eq!(again.failed_steps(), 0);

        // A folder without the game files is rejected.
        let empty = root.join("empty");
        std_fs::create_dir_all(&empty).unwrap();
        let other = Version::new("u2", "pkg2", "1.21.60.1", VersionType::Release, "x64");
        let error = manager.install_from_directory(&other, &empty).unwrap_err();
        assert!(error.to_string().contains("incomplete"));
        assert!(manager
            .install_from_directory(&other, &root.join("absent"))
            .is_err());
        let _ = std_fs::remove_dir_all(&root);
    }

    /// Builds a ZIP archive with stored entries (enough for the .appx extraction tests).
    fn stored_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut output = Vec::new();
        let mut directory = Vec::new();
        for (name, content) in files {
            let offset = output.len() as u32;
            let crc = crate::util::zip::crc32(content);
            output.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            output.extend_from_slice(&20u16.to_le_bytes());
            output.extend_from_slice(&0u16.to_le_bytes());
            output.extend_from_slice(&0u16.to_le_bytes());
            output.extend_from_slice(&0u16.to_le_bytes());
            output.extend_from_slice(&0u16.to_le_bytes());
            output.extend_from_slice(&crc.to_le_bytes());
            output.extend_from_slice(&(content.len() as u32).to_le_bytes());
            output.extend_from_slice(&(content.len() as u32).to_le_bytes());
            output.extend_from_slice(&(name.len() as u16).to_le_bytes());
            output.extend_from_slice(&0u16.to_le_bytes());
            output.extend_from_slice(name.as_bytes());
            output.extend_from_slice(content);

            directory.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            directory.extend_from_slice(&20u16.to_le_bytes());
            directory.extend_from_slice(&20u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&crc.to_le_bytes());
            directory.extend_from_slice(&(content.len() as u32).to_le_bytes());
            directory.extend_from_slice(&(content.len() as u32).to_le_bytes());
            directory.extend_from_slice(&(name.len() as u16).to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u32.to_le_bytes());
            directory.extend_from_slice(&offset.to_le_bytes());
            directory.extend_from_slice(name.as_bytes());
        }
        let directory_offset = output.len() as u32;
        let directory_size = directory.len() as u32;
        output.extend_from_slice(&directory);
        output.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        output.extend_from_slice(&0u16.to_le_bytes());
        output.extend_from_slice(&0u16.to_le_bytes());
        output.extend_from_slice(&(files.len() as u16).to_le_bytes());
        output.extend_from_slice(&(files.len() as u16).to_le_bytes());
        output.extend_from_slice(&directory_size.to_le_bytes());
        output.extend_from_slice(&directory_offset.to_le_bytes());
        output.extend_from_slice(&0u16.to_le_bytes());
        output
    }

    #[test]
    fn uwp_downloads_and_extracts_archives() {
        let root = scratch("uwp-download");
        let paths = crate::config::LauncherPaths::new(&root, true, "", None);
        paths.prepare().unwrap();
        let runner = ScriptedRunner::new();
        let version = Version::new("u", "pkg", "1.21.50.1", VersionType::Release, "x64");
        let manager = PackageManager::new(paths.clone(), &runner);

        let archive = stored_zip(&[
            ("AppxManifest.xml", b"<Package/>"),
            ("Minecraft.Windows.exe", b"exe"),
            ("Assets/logo.png", b"png"),
        ]);
        let progress = RecordingProgress::new();
        let report = manager
            .install_uwp(
                &version,
                "https://example.invalid/minecraft.appx",
                &memory_source(archive.clone(), 64),
                &progress,
                64,
            )
            .unwrap();
        assert_eq!(report.failed_steps(), 0);
        assert!(report.download.is_some());
        assert!(manager.is_installed(&version));
        let directory = manager.version_directory(&version);
        assert!(directory.join("Assets/logo.png").exists());

        // The archive is kept under <data>/downloads for re-installs.
        assert!(paths
            .data_root()
            .join("downloads")
            .join("1.21.50.1-x64.appx")
            .exists());

        // A second run short-circuits.
        let again = manager
            .install_uwp(
                &version,
                "https://example.invalid/minecraft.appx",
                &memory_source(archive, 64),
                &crate::launcher::download::NoProgress,
                64,
            )
            .unwrap();
        assert!(again
            .steps
            .iter()
            .any(|(name, _)| name == "already installed"));
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn uwp_archives_without_game_files_are_rejected() {
        let root = scratch("uwp-bad");
        let paths = crate::config::LauncherPaths::new(&root, true, "", None);
        paths.prepare().unwrap();
        let runner = ScriptedRunner::new();
        let version = Version::new("u", "pkg", "1.21.50.1", VersionType::Release, "x64");
        let manager = PackageManager::new(paths, &runner);
        let archive = stored_zip(&[("readme.txt", b"nothing useful")]);
        let error = manager
            .install_uwp(
                &version,
                "https://example.invalid/minecraft.appx",
                &memory_source(archive, 16),
                &crate::launcher::download::NoProgress,
                16,
            )
            .unwrap_err();
        assert!(error.to_string().contains("incomplete"));
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn install_rejects_the_wrong_package_type() {
        let root = scratch("wrong-type");
        let paths = crate::config::LauncherPaths::new(&root, true, "", None);
        let runner = ScriptedRunner::new();
        let manager = PackageManager::new(paths, &runner);
        let version = Version::new("u", "pkg", "1.21.50.1", VersionType::Release, "x64");
        let error = manager
            .install_gdk(
                &version,
                "https://example.invalid/pkg.msixvc",
                &memory_source(b"x".to_vec(), 8),
                &crate::launcher::download::NoProgress,
                8,
                "",
            )
            .unwrap_err();
        assert_eq!(error.kind(), crate::error::ErrorKind::State);
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn uninstall_removes_the_folder() {
        let root = scratch("uninstall");
        let paths = crate::config::LauncherPaths::new(&root, true, "", None);
        let runner = ScriptedRunner::new();
        let manager = PackageManager::new(paths, &runner);
        let version = Version::new("u", "pkg", "1.21.50.1", VersionType::Release, "x64");
        let directory = manager.version_directory(&version);
        std_fs::create_dir_all(&directory).unwrap();
        std_fs::write(directory.join("file"), b"x").unwrap();
        manager.uninstall(&version, false).unwrap();
        assert!(!directory.exists());
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn gdk_source_selection_is_strict() {
        let root = scratch("source");
        let paths = crate::config::LauncherPaths::new(&root, true, "", None);
        paths.prepare().unwrap();
        let mut service = VersionService::new(paths.clone());
        let version = gdk_version();
        let package = version.required_gdk_package.clone().unwrap();
        service.add_store_versions(vec![]);
        let mut catalog = VersionCatalog::new();
        catalog.merge_gdk(CatalogEntry::gdk(
            "1.21.120.4",
            "gdk-uuid",
            VersionType::Release,
            "x64",
            &package,
            vec![URL.to_owned(), "http://cdn/deadbeef.msixvc".to_owned()],
        ));
        // Install the catalog through the public API by saving and reloading.
        std_fs::write(paths.gdk_versions_file(), catalog.to_json_text()).unwrap();
        service.load().unwrap();

        let chosen = choose_gdk_source(&service, &version).unwrap();
        assert_eq!(chosen, URL);

        let mut unknown = version.clone();
        unknown.uuid = "missing".to_owned();
        assert!(choose_gdk_source(&service, &unknown).is_err());
        let _ = std_fs::remove_dir_all(&root);
    }

    #[test]
    fn expected_files_and_records() {
        let version = gdk_version();
        assert_eq!(
            expected_package_file(&version).unwrap(),
            PathBuf::from("Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc")
        );
        let installed = RegisteredPackage {
            full_name: "Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe".to_owned(),
            family_name: "Microsoft.MinecraftUWP_8wekyb3d8bbwe".to_owned(),
            install_location: "C:\\WindowsApps\\mc".to_owned(),
            architecture: "x64".to_owned(),
        };
        let record = record_for_existing(&version, &installed, "sha").unwrap();
        assert_eq!(record.version_uuid, "gdk-uuid");
        assert_eq!(record.minecraft_version, "1.21.120.4");
        assert_eq!(record.version_type, "Release");
        let uwp = Version::new("u", "p", "1.21.50.1", VersionType::Release, "x64");
        assert!(record_for_existing(&uwp, &installed, "").is_err());
        let _ = Path::new("");
    }
}
