#!/bin/sh
# Builds the launcher from source and installs it into a folder of your choice.
#
#   ./install.sh                 -> installs to ~/.local/bin
#   ./install.sh /usr/local/bin  -> installs there (needs permission)
#
# The crate has no dependencies, so nothing is downloaded: a Rust toolchain (1.74 or newer) is the
# only requirement. On Windows, run the same steps from a shell: `cargo build --release` and copy
# `target/release/bedrocklauncher.exe` wherever you want it.

set -eu

here=$(cd "$(dirname "$0")" && pwd)
destination=${1:-"${HOME}/.local/bin"}

if ! command -v cargo >/dev/null 2>&1; then
    echo "cargo was not found. Install Rust from https://rustup.rs and run this script again." >&2
    exit 1
fi

echo "Building the launcher (this takes about a minute)..."
(cd "$here" && cargo build --release)

binary="$here/target/release/bedrocklauncher"
if [ ! -f "$binary" ]; then
    echo "The build did not produce $binary" >&2
    exit 1
fi

mkdir -p "$destination"
cp "$binary" "$destination/bedrocklauncher"
chmod +x "$destination/bedrocklauncher"

echo "Installed to $destination/bedrocklauncher"
"$destination/bedrocklauncher" --version
case ":${PATH}:" in
    *":${destination}:"*) ;;
    *) echo "Note: $destination is not on your PATH." ;;
esac
