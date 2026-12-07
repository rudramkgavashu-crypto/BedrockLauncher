# BedrockLauncher (Rust)

The Rust rewrite of the launcher core. It reads and writes the same files as the C# launcher
(`settings.json`, `user_profile.json`, `winstore_versions.json`, `gdk_versions.json`,
`gdk_links_versions.json`, `metadata.json`), so an existing installation keeps working.

```
bedrocklauncher-rs/
├── src/
│   ├── app.rs            Application runtime (settings + profiles + catalogues + launch pipeline)
│   ├── cli/              Command line front end
│   ├── config/           Data folders and settings.json
│   ├── error.rs          One error type with a stable category
│   ├── launcher/         Catalogue refresh, resumable downloads, install/uninstall
│   ├── log.rs            Levelled logger
│   ├── model/            Versions, GDK identities, installations, profiles, catalogues
│   ├── net/              HTTP transport trait, remote sources, offline cache
│   ├── system/           Child processes, Windows package deployment, protocol activation
│   └── util/             JSON, MD5/SHA-256, ZIP/DEFLATE, UTC timestamps, file and text helpers
├── tests/pipeline.rs     End-to-end tests over the public API
├── tools/check.py        Static checks for editing without a Rust toolchain
├── Cargo.toml
└── README.md
```

## No external dependencies

The crate only uses `std`. JSON, MD5, SHA-256, DEFLATE/ZIP reading and UTC time formatting are
implemented in `src/util`, which keeps the build reproducible, the review surface small, and lets
the whole test suite run without a network or a package registry.

## Install

Prebuilt binaries are attached to every
[release](https://github.com/rudramkgavashu-crypto/BedrockLauncher/releases):
`bedrocklauncher-windows-x64.zip` (unpack and run `bedrocklauncher.exe`) and
`bedrocklauncher-linux-x64`.

From source, `./install.sh [destination]` builds and installs the binary (default
`~/.local/bin`); it only needs a Rust toolchain, nothing is downloaded.

## Build and test

```bash
cd bedrocklauncher-rs
cargo build --release
cargo test            # 181 unit tests + 3 end-to-end tests
cargo clippy --all-targets -- -D warnings
cargo fmt --all -- --check
cargo run -- --help
```

The suite is offline by design: HTTP and child processes sit behind the `Transport` and
`CommandRunner` traits, and the tests install scripted doubles.

## Commands

```
bedrocklauncher list [--releases|--betas|--previews]   List known versions
bedrocklauncher install <version>                      Install a version
bedrocklauncher download <version>                     Fetch its package into <data>/downloads
bedrocklauncher launch [<profile> <installation>]      Launch the game
bedrocklauncher profiles                               Show profiles and installations
bedrocklauncher status                                 Short overview
bedrocklauncher refresh                                Refresh the GDK and Store catalogues
bedrocklauncher cache [--clear]                        Inspect or clear the download cache
bedrocklauncher paths                                  Print the folders in use
```

Start-up switches from the original launcher are still accepted: `--console`, `--nowindow`,
`--editor`, `--launch <profile> <installation>`, `--closeOnLaunch`, `--keepOpenOnLaunch`.

The binary is a console application: it prints its result and exits with `0` (success) or `1`
(failure), `2` for a bad command line. Run it from a shortcut with `--nowindow --launch ...` to
start a game without typing anything.

Started **without** a command (double-clicking `bedrocklauncher.exe`, or running it from a terminal
with nothing else on the line) the launcher opens an interactive session instead of exiting, so the
window stays open:

```
bedrocklauncher> status
BedrockLauncher 2.0.0 (rust)
Data folder:   C:\Users\you\AppData\Roaming\.minecraft_bedrock
...
bedrocklauncher> exit
```

Every command above works there, `help` prints the usage text, `exit`/`quit` (or Ctrl+Z then
Enter) closes the window. Pass `--nowindow` to keep the old print-and-exit behaviour, which is what
a script or a pipe gets anyway.

## Installing a build

* **GDK builds** (1.21.120 and newer) carry their exact package in the catalogue, so
  `install <version>` downloads the `.msixvc` and hands it to Windows, then verifies the identity
  Windows reports before writing `metadata.json`.
* **Store builds** (older UWP releases) live on a CDN whose file id is only known to the Store
  service. `download <version>` says so explicitly; put the `.appx` archive in
  `<data>/downloads/<version>-<arch>.appx` (or the unpacked package in
  `<data>/downloads/<version>-<arch>-unpacked/`) and run `install` again. The archive is unpacked
  by the launcher's own ZIP reader.

`refresh` fetches the GDK links and, while `FetchVersionsFromMicrosoftStore` is on, the Store
catalogue too; a Store outage is reported as a warning and does not undo the GDK refresh.

## How launching works

1. The installation is resolved against the current catalogue (`latest_release` and
   `latest_preview` always follow the newest build of their channel).
2. The version folder must contain playable files. UWP builds need `Minecraft.Windows.exe` plus
   `AppxManifest.xml` or `MicrosoftGame.Config`; GDK builds need the exact `.msixvc` package or a
   `metadata.json` record that documents the required package.
3. UWP builds are registered with Windows (`Add-AppxPackage -Register`), then the game is started
   through its protocol (`minecraft:` or `minecraft-preview:`, or `minecraft://creator/?Editor=true`
   for Creator Tools).
4. The play timestamp and selection are written back to the profile file and settings.

GDK builds are installed by Windows (Gaming Services) from a package whose *file name* is its
identity (`Name_Version_Architecture__PublisherId.msixvc`). The launcher only accepts a resource
when that identity matches the requirement recorded in the catalogue, and it verifies the
installed identity before writing `metadata.json`.

## Data

| File | Purpose |
| --- | --- |
| `data/settings.json` (next to the executable) | User preferences |
| `<data>/user_profile.json` | Profiles and installations |
| `<data>/winstore_versions.json` | UWP builds from the Store catalogue |
| `<data>/gdk_versions.json` | GDK builds with their required package |
| `<data>/gdk_links_versions.json` | Last downloaded GDK link document |
| `<data>/versions/<version>/` | Extracted UWP build, or the downloaded `.msixvc` |
| `<data>/installations/<profile>/<installation>/` | Per-installation game data |
| `<data>/downloads/` | Downloaded `.appx`/`.msixvc` packages (base for extracting a UWP build) |
| `<data>/cache/` | Remote documents (patch notes, news, GDK links) |

`<data>` is `%APPDATA%\.minecraft_bedrock` unless `PortableMode` is enabled (then it is `data/`
next to the executable) or `FixedDirectory` is set.

## License

GPL-3.0-or-later, like the rest of the repository.
