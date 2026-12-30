#!/bin/bash
# Builds Chameleon on this Mac and puts it in ~/Applications. Run it again to update.
set -euo pipefail
cd "$(dirname "$0")/.."

say() { printf '\n%s\n' "$1"; }
stop() { printf '\n%s\n' "$1" >&2; exit 1; }

[ "$(uname -s)" = Darwin ] || stop "This is only for Macs."
xcode-select -p >/dev/null 2>&1 || stop "Apple's build tools are missing. Run this, wait for it to finish, then try again: xcode-select --install"
export PATH="$PATH:$HOME/.cargo/bin"
command -v cargo >/dev/null || stop "Rust is missing. Get it from https://rustup.rs, then try again."

say "Building. The first time takes a while."
cargo build --release --locked -p chameleon -p chameleon-app
built="$(cargo metadata --format-version 1 --no-deps | plutil -extract target_directory raw -o - -)/release"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"

# Made next to where it goes, and swapped in whole: a Mac closes a program whose file changes.
apps="$HOME/Applications"
new="$apps/.Chameleon.new.app"
mkdir -p "$apps"
rm -rf "$new"
mkdir -p "$new/Contents/MacOS" "$new/Contents/Resources"
# The window looks for the command next to itself.
cp "$built/chameleon" "$built/chameleon-app" "$new/Contents/MacOS/"
cp app/icons/icon.icns "$new/Contents/Resources/"
sed "s/VERSION/$version/" mac/Info.plist > "$new/Contents/Info.plist"
plutil -lint -s "$new/Contents/Info.plist"
# Signed by nobody in particular, which is enough on the Mac that built it.
codesign --force --sign - "$new/Contents/MacOS/chameleon"
codesign --force --sign - "$new"
rm -rf "$apps/Chameleon.app"
mv "$new" "$apps/Chameleon.app"

say "Chameleon is in $apps."
if [ "${1:-}" != --no-open ]; then open "$apps/Chameleon.app"; fi
