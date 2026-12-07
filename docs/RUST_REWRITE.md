# Rust rewrite

`bedrocklauncher-rs/` contains the Rust rewrite of the launcher core. This page explains what it
replaces, what it keeps compatible, and how it is verified.

## Scope

The original WPF application is split into three layers:

| Layer | Original | Rust rewrite |
| --- | --- | --- |
| Launcher logic | `Classes/`, `Handlers/`, `Downloaders/`, the UpdateProcessor module | `bedrocklauncher-rs/src/{model,launcher,app,net,config,system}` |
| Front end | `MainWindow.xaml`, `Pages/**` | `bedrocklauncher-rs/src/cli` (command line) |
| Platform glue | WinRT `Windows.Management.Deployment`, registry-free appx handling | `bedrocklauncher-rs/src/system` (PowerShell + protocol activation) |

The C# projects stay in the repository so the rewrite can be compared behaviour by behaviour; the
Rust crate is independent of them and builds on its own.

## Compatibility

The Rust code reads and writes exactly the files the C# launcher produces:

* `data/settings.json` - every member and default of `LauncherSettings`,
* `<data>/user_profile.json` - profiles, installations, synthetic "Latest Release"/"Latest
  Preview" entries, `VersioningMode` numbers and `LastPlayed` timestamps,
* `<data>/winstore_versions.json`, `<data>/gdk_versions.json`, `<data>/community_versions.json` -
  the positional array layout of `VersionInfoJson`, including the optional GDK identity and URL
  list, and tolerant reading of old four-field rows,
* `<data>/versions/<version>/metadata.json` - the GDK install record, including the legacy
  `packageFullName` key,
* GDK catalogue UUIDs use the same `md5("gdk:<type>:<version>:<arch>")` derivation with .NET
  `Guid` byte order, so existing installations keep resolving to the same versions.

## Design decisions

* **No dependencies.** JSON, MD5, SHA-256, UTC timestamps, DEFLATE/ZIP reading and the CLI parser
  are implemented in `src/util` and `src/cli`. `cargo build` therefore works offline, and the CI
  job rejects any `[dependencies]` entry.
* **Traits at the edges.** `Transport` (HTTP), `CommandRunner` (child processes), `ChunkSource`
  (downloads) and `ProgressSink` keep the logic testable: the test suite runs the full launch,
  install and refresh pipelines against scripted doubles on Linux and Windows.
* **Catalogue refresh is additive.** `refresh` merges the GDK links and the Store build list;
  an existing row is never re-pointed, and a Store outage is a warning rather than a failure.
* **Strict GDK handling.** A GDK version is only launchable when the catalogue records the exact
  required package and a resource whose *file name is that identity* exists. Installs are verified
  against the package Windows reports before `metadata.json` is written; conflicting discoveries
  are reported, never merged.
* **Atomic files.** Settings, profiles, catalogues and install records are written to a temporary
  file and renamed (with the replace step Windows needs), so an interrupted write cannot corrupt
  launcher state.

## Verification

The crate builds warning-free with `rustc 1.88`: `cargo build --all-targets --release`,
`cargo test --all-targets` (183 unit tests + 3 end-to-end tests), `cargo clippy --all-targets --
-D warnings` and `cargo fmt --all -- --check` all pass locally, and the release binary answers
`--version`, `--help`, `status` and `paths`.

`.github/workflows/rust.yml` repeats the same steps on Ubuntu and Windows:

1. dependency guard (fails if `[dependencies]` gains an entry),
2. `cargo build --all-targets --release`,
3. `cargo test --all-targets --release`,
4. smoke tests of the binary (`--version`, `--help`, `status`, `paths`),
5. `rustfmt` and `clippy` in a separate, advisory job.

Unit tests live next to the code they cover (`#[cfg(test)] mod tests`); the integration tests in
`bedrocklauncher-rs/tests/` exercise the public API end to end.
