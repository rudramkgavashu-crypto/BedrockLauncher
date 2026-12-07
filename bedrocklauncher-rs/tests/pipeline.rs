//! End-to-end tests over the public API.
//!
//! These tests drive the launcher exactly like the binary does: they create a data folder, write
//! catalogues, register a profile, install a build from a ZIP payload, launch it and inspect the
//! files that end up on disk. Everything external is a double, so the suite runs anywhere.

use std::fs;
use std::path::{Path, PathBuf};

use bedrocklauncher::cli::{self, Cli};
use bedrocklauncher::launcher::download::memory_source;
use bedrocklauncher::model::{GdkPackageIdentity, PackageType, ProfileStore, Version, VersionType};
use bedrocklauncher::net::http::ScriptedTransport;
use bedrocklauncher::system::ScriptedRunner;
use bedrocklauncher::{App, LauncherPaths, Settings};

const RELEASE_URL: &str = "http://assets1.xboxlive.com/dlp/x/Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc";

fn scratch(name: &str) -> PathBuf {
    let mut root = std::env::temp_dir();
    root.push(format!("bedrocklauncher-it-{}-{}", std::process::id(), name));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

/// Creates a ZIP archive with stored entries (a stand-in for a real `.appx`).
fn stored_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut output = Vec::new();
    let mut directory = Vec::new();

    for (name, content) in files {
        let offset = output.len() as u32;
        let crc = bedrocklauncher::util::zip::crc32(content);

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

/// A launcher whose data folder lives in `root`.
fn app<'a>(root: &Path, runner: &'a ScriptedRunner, transport: Option<&'a ScriptedTransport>) -> App<'a> {
    let paths = LauncherPaths::new(root, true, "", None);
    paths.prepare().unwrap();
    let profiles = ProfileStore::load_with_selection(&paths.profiles_file(), None, None).unwrap();
    let mut versions = bedrocklauncher::launcher::VersionService::new(paths.clone());
    versions.load().unwrap();
    App::new(paths, Settings::default(), profiles, versions, runner, transport)
}

fn gdk_version() -> Version {
    let package =
        GdkPackageIdentity::new("Microsoft.MinecraftUWP", [1, 21, 12004, 0], "x64", "8wekyb3d8bbwe").unwrap();
    let mut version = Version::new("gdk-uuid", "gdk-uuid", "1.21.120.4", VersionType::Release, "x64");
    version.package_type = PackageType::Gdk;
    version.required_gdk_package = Some(package);
    version
}

#[test]
fn catalogues_refresh_install_and_launch_end_to_end() {
    let root = scratch("pipeline");
    let transport = ScriptedTransport::new();
    transport.ok(
        bedrocklauncher::launcher::versions::gdk_links_url(),
        format!(r#"{{"release":{{"1.21.120.4":["{}"]}}}}"#, RELEASE_URL),
    );
    let archive = stored_zip(&[
        ("AppxManifest.xml", b"<Package/>"),
        ("Minecraft.Windows.exe", b"exe"),
    ]);
    transport.ok("https://example.test/minecraft.appx", archive);

    let runner = ScriptedRunner::new();
    runner.respond_ok(
        "Get-AppxPackage",
        "Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe|Microsoft.MinecraftUWP_8wekyb3d8bbwe|C:\\WindowsApps\\mc|x64",
    );

    let mut app = app(&root, &runner, Some(&transport));

    // 1. Refresh the GDK catalogue.
    let report = app.refresh_versions().unwrap();
    assert_eq!(report.added, 1);
    assert_eq!(app.versions().versions().len(), 1);
    let gdk = gdk_version();
    assert_eq!(
        app.versions().find("gdk-uuid").unwrap().required_gdk_package,
        gdk.required_gdk_package
    );

    // 2. Install it: the package is downloaded, "Windows" accepts it and the record is written.
    let manager = app.package_manager();
    let design = manager
        .install_gdk(
            &gdk,
            RELEASE_URL,
            &memory_source(vec![1u8; 16], 4),
            &bedrocklauncher::launcher::NoProgress,
            4,
            "helper-sha",
        )
        .unwrap();
    assert!(design.registered);
    assert!(manager.is_installed(&gdk));
    let record = bedrocklauncher::model::read_install_record(&manager.version_directory(&gdk)).unwrap();
    assert_eq!(record.minecraft_version, "1.21.120.4");
    assert!(record.required_package_full_name.ends_with("_x64__8wekyb3d8bbwe"));

    // 3. Install a UWP build as well, so both install paths and the launch pipeline run.
    let uri = "https://example.test/minecraft.appx";
    app.ensure_first_profile().unwrap();
    let profile_uuid = app.profiles().current_profile.clone().unwrap();

    // The GDK files live in `<data>/versions`, the installation folder is used for UWP builds, so
    // a UWP installation is installed from the downloaded archive to exercise that path too.
    let uwp = Version::new("uwp-uuid", "uwp-uuid", "1.21.50.1", VersionType::Release, "x64");
    let report = manager
        .install_uwp(
            &uwp,
            uri,
            &memory_source(transport.fetch(uri).unwrap().body, 8),
            &bedrocklauncher::launcher::NoProgress,
            8,
        )
        .unwrap();
    assert_eq!(report.failed_steps(), 0);

    let mut uwp_installation = bedrocklauncher::Installation::new("Survival", "uwp-uuid");
    uwp_installation.installation_uuid = "survival".to_owned();
    // UWP installations keep their files in the profile folder, not in `versions/`.
    let profile_dir = app
        .paths()
        .profile_directory(&app.profiles().profile(&profile_uuid).unwrap().directory());
    let target = uwp_installation.game_directory(&profile_dir);
    fs::create_dir_all(&target).unwrap();
    for (name, content) in [("AppxManifest.xml", &b"<Package/>"[..]), ("Minecraft.Windows.exe", b"exe")] {
        fs::write(target.join(name), content).unwrap();
    }

    app.profiles_mut()
        .profile_mut(&profile_uuid)
        .unwrap()
        .add(uwp_installation.clone());
    app.save().unwrap();

    // 4. Launch it.
    let launched = app.launch(&profile_uuid, "survival", false).unwrap();
    assert_eq!(launched.uri, "minecraft:");
    assert_eq!(launched.version.uuid, "uwp-uuid");
    assert!(runner.was_called_with("minecraft:"));
    assert!(app.profiles().profile(&profile_uuid).unwrap().get("survival").is_some());

    // 5. The state survives a reload.
    let reloaded = App::load(&root, &runner, None).unwrap();
    assert_eq!(reloaded.profiles().len(), 1);
    assert_eq!(reloaded.profiles().current_installation.as_deref(), Some("survival"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn command_line_runs_against_a_data_folder() {
    let root = scratch("cli");
    let data = root.join("data");
    fs::create_dir_all(&data).unwrap();
    fs::write(
        data.join("winstore_versions.json"),
        r#"[["1.21.50.1","release-uuid",0,"x64",0],["1.21.60.20","preview-uuid",2,"x64",0]]"#,
    )
    .unwrap();

    let runner = ScriptedRunner::new();
    let transport = ScriptedTransport::new();
    let context = cli::commands::Context::new(&root, &runner, Some(&transport));

    let args: Vec<String> = vec!["--data".into(), data.display().to_string(), "list".into()];
    let output = cli::run(&Cli::parse(args).unwrap(), &context);
    assert_eq!(output.code, 0, "{}", output.error_text());
    assert!(output.text().contains("1.21.50.1"));
    assert!(output.text().contains("preview-uuid"));

    let args: Vec<String> = vec!["--data".into(), data.display().to_string(), "profiles".into()];
    let output = cli::run(&Cli::parse(args).unwrap(), &context);
    assert_eq!(output.code, 0, "{}", output.error_text());

    let args: Vec<String> = vec!["--data".into(), data.display().to_string(), "install".into(), "nope".into()];
    let output = cli::run(&Cli::parse(args).unwrap(), &context);
    assert_eq!(output.code, 1);
    assert!(output.error_text().contains("not a known version"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn corrupt_state_is_reported_not_fatal() {
    let root = scratch("corrupt");
    let paths = LauncherPaths::new(&root, true, "", None);
    paths.prepare().unwrap();
    fs::write(paths.profiles_file(), "{ this is not json").unwrap();
    assert!(ProfileStore::load(&paths.profiles_file()).is_err());

    // Settings fall back to defaults, so the launcher still starts.
    fs::create_dir_all(paths.settings_file().parent().unwrap()).unwrap();
    fs::write(paths.settings_file(), "{ also broken").unwrap();
    let runner = ScriptedRunner::new();
    let app = App::load(&root, &runner, None).unwrap();
    assert_eq!(app.settings().current_theme, bedrocklauncher::config::settings::DEFAULT_THEME);
    let _ = fs::remove_dir_all(&root);
}
