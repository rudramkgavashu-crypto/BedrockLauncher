//! End-to-end tests over the public API.
//!
//! These drive the launcher the same way the binary does: create a data folder, refresh a
//! catalogue, install a build from an archive, register a profile entry, launch it and reload the
//! state. Everything external is a double, so the suite runs offline on any platform.

use std::fs;
use std::path::{Path, PathBuf};

use bedrocklauncher::cli::{self, Cli};
use bedrocklauncher::launcher::download::memory_source;
use bedrocklauncher::launcher::NoProgress;
use bedrocklauncher::model::{GdkPackageIdentity, PackageType, ProfileStore, Version, VersionType};
use bedrocklauncher::net::http::ScriptedTransport;
use bedrocklauncher::system::ScriptedRunner;
use bedrocklauncher::{App, Installation, LauncherPaths, Settings};

const RELEASE_URL: &str = "http://assets1.xboxlive.com/dlp/x/Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe.msixvc";

fn scratch(name: &str) -> PathBuf {
    let mut root = std::env::temp_dir();
    root.push(format!(
        "bedrocklauncher-it-{}-{}",
        std::process::id(),
        name
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

/// A UWP archive with stored entries, a stand-in for a real `.appx`.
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

/// An `App` whose data folder lives in `root`.
fn app<'a>(
    root: &Path,
    runner: &'a ScriptedRunner,
    transport: Option<&'a ScriptedTransport>,
) -> App<'a> {
    let paths = LauncherPaths::new(root, true, "", None);
    paths.prepare().unwrap();
    let profiles = ProfileStore::load_with_selection(&paths.profiles_file(), None, None).unwrap();
    let mut versions = bedrocklauncher::launcher::VersionService::new(paths.clone());
    versions.load().unwrap();
    // The paths above are portable, so the settings have to say so as well: `App::load` reads
    // `PortableMode` from `<exe>/data/settings.json` and would otherwise look in `%APPDATA%`,
    // where the state written by this test is not.
    let settings = Settings {
        portable_mode: true,
        ..Settings::default()
    };
    App::new(
        paths,
        settings,
        profiles,
        versions,
        runner,
        transport.map(|transport| transport as &dyn bedrocklauncher::net::Transport),
    )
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
        "gdk-uuid",
        "1.21.12004.0",
        VersionType::Release,
        "x64",
    );
    version.package_type = PackageType::Gdk;
    version.required_gdk_package = Some(package);
    version
}

#[test]
fn catalogue_install_and_launch_end_to_end() {
    let root = scratch("pipeline");
    let transport = ScriptedTransport::new();
    transport.ok(
        bedrocklauncher::launcher::versions::gdk_links_url(),
        format!(r#"{{"release":{{"1.21.120.4":["{RELEASE_URL}"]}}}}"#),
    );
    let archive = stored_zip(&[
        ("AppxManifest.xml", b"<Package/>".as_slice()),
        ("Minecraft.Windows.exe", b"exe".as_slice()),
    ]);

    let runner = ScriptedRunner::new();
    runner.respond_ok(
        "Get-AppxPackage",
        "Microsoft.MinecraftUWP_1.21.12004.0_x64__8wekyb3d8bbwe|Microsoft.MinecraftUWP_8wekyb3d8bbwe|C:\\WindowsApps\\mc|x64",
    );

    // A store build in the catalogue, so the installation below resolves.
    let layout = LauncherPaths::new(&root, true, "", None);
    layout.prepare().unwrap();
    fs::write(
        layout.winstore_versions_file(),
        r#"[["1.21.50.1","uwp-uuid",0,"x64",0]]"#,
    )
    .unwrap();

    let mut app = app(&root, &runner, Some(&transport));

    // 1. Refresh the GDK catalogue through the real parser.
    let report = app.refresh_versions().unwrap();
    assert!(report.added >= 1, "{}", report.describe());
    let gdk = app
        .versions()
        .versions()
        .into_iter()
        .find(|version| version.package_type == PackageType::Gdk)
        .expect("the refreshed catalogue has a GDK row");
    assert_eq!(gdk.required_gdk_package, gdk_version().required_gdk_package);

    // 2. Install it: the package is "downloaded", Windows accepts it and the record is written.
    let manager = app.package_manager();
    let installed = manager
        .install_gdk(
            &gdk,
            RELEASE_URL,
            &memory_source(vec![1u8; 16], 4),
            &NoProgress,
            4,
            "",
        )
        .unwrap();
    assert!(installed.registered);
    assert!(manager.is_installed(&gdk));

    // 3. Install a UWP build from an unpacked archive and select it in the profile.
    let uwp = Version::new(
        "uwp-uuid",
        "Microsoft.MinecraftUWP",
        "1.21.50.1",
        VersionType::Release,
        "x64",
    );
    app.ensure_first_profile().unwrap();
    let profile_uuid = app.profiles().current_profile.clone().unwrap();
    let archive_path = root.join("downloads").join("1.21.50.1-x64.appx");
    fs::create_dir_all(archive_path.parent().unwrap()).unwrap();
    fs::write(&archive_path, &archive).unwrap();
    let report = manager.install_archive(&uwp, &archive_path).unwrap();
    assert_eq!(report.failed_steps(), 0);
    assert!(manager.is_installed(&uwp));

    // The installation folder mirrors the version folder (`<profile>/<installation>`).
    let profile_dir = app
        .paths()
        .profile_directory(&app.profiles().profile(&profile_uuid).unwrap().directory());
    let mut installation = Installation::new("Survival", "uwp-uuid");
    let game_dir = profile_dir.join(installation.directory_label());
    fs::create_dir_all(&game_dir).unwrap();
    fs::write(game_dir.join("AppxManifest.xml"), b"<Package/>").unwrap();
    fs::write(game_dir.join("Minecraft.Windows.exe"), b"exe").unwrap();
    installation.installation_uuid = "survival".to_owned();
    assert!(app
        .profiles_mut()
        .profile_mut(&profile_uuid)
        .unwrap()
        .add(installation));
    app.save_with_selection().unwrap();

    // The launch pipeline registers the loose package, activates the protocol and records the
    // play time.
    let launched = app.launch(&profile_uuid, "survival", false).unwrap();
    assert_eq!(launched.uri, "minecraft:");
    assert_eq!(launched.installation_name, "Survival");
    assert!(runner.was_called_with("Add-AppxPackage -Register"));
    assert!(runner.was_called_with("minecraft:"));
    let profile = app.profiles().profile(&profile_uuid).unwrap();
    assert!(profile.get("survival").unwrap().last_played.seconds() > 0);

    // 4. The state survives a reload.
    let reloaded = App::load(&root, &runner, None).unwrap();
    assert_eq!(reloaded.profiles().len(), 1);
    assert_eq!(
        reloaded.profiles().current_installation.as_deref(),
        Some("survival")
    );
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

    let root_text = data.display().to_string();
    let run = |command: &str| {
        let args = vec!["--data".to_owned(), root_text.clone(), command.to_owned()];
        cli::run(&Cli::parse(args).unwrap(), &context)
    };

    let list = run("list");
    assert_eq!(list.code, 0, "{}", list.error_text());
    assert!(list.text().contains("1.21.50.1"));
    assert!(list.text().contains("preview-uuid"));

    let status = run("status");
    assert_eq!(status.code, 0, "{}", status.error_text());

    // `paths` reports every folder the launcher uses.
    let paths = run("paths");
    assert_eq!(paths.code, 0, "{}", paths.error_text());
    assert!(paths.text().contains("downloads"));

    let install = cli::run(
        &Cli::parse(vec![
            "--data".to_owned(),
            root_text.clone(),
            "install".to_owned(),
            "nope".to_owned(),
        ])
        .unwrap(),
        &context,
    );
    assert_eq!(install.code, 1);
    assert!(install.error_text().contains("not a known version"));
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
    fs::write(paths.settings_file(), "{ also broken").unwrap();
    let runner = ScriptedRunner::new();
    let app = App::load(&root, &runner, None).unwrap();
    assert_eq!(
        app.settings().current_theme,
        bedrocklauncher::config::settings::DEFAULT_THEME
    );
    let _ = fs::remove_dir_all(&root);
}
