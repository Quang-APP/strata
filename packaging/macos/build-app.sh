#!/bin/sh
# Builds Strata.app on a Mac, for that Mac's own chip.
# Needs Rust (https://rustup.rs) and the Command Line Tools: xcode-select --install
# usage: packaging/macos/build-app.sh            makes dist/Strata.app and dist/Strata.zip
#        packaging/macos/build-app.sh --both     one app for Apple silicon and Intel
#        packaging/macos/build-app.sh --install  also copies it to /Applications
set -eu
cd "$(dirname "$0")/../.."
[ "$(uname)" = Darwin ] || { echo "This only works on a Mac." >&2; exit 1; }
command -v cargo >/dev/null || { echo "Rust is missing. Get it from https://rustup.rs" >&2; exit 1; }
xcrun --find clang >/dev/null 2>&1 || { echo "Run this first: xcode-select --install" >&2; exit 1; }

both= install=
for option in "$@"; do
    case $option in
        --both) both=1 ;;
        --install) install=1 ;;
        *) echo "Unknown option: $option" >&2; exit 1 ;;
    esac
done
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
export MACOSX_DEPLOYMENT_TARGET=12.0
app=dist/Strata.app
# Built next to the old one, which stays until the new one is complete.
draft=dist/draft/Strata.app
mkdir -p dist
[ -d dist/draft ] && rm -r dist/draft
mkdir -p "$draft/Contents/MacOS" "$draft/Contents/Resources"

if [ -n "$both" ]; then
    rustup target add aarch64-apple-darwin x86_64-apple-darwin
    cargo build --release --target aarch64-apple-darwin
    cargo build --release --target x86_64-apple-darwin
    lipo -create -output "$draft/Contents/MacOS/strata" \
        target/aarch64-apple-darwin/release/strata target/x86_64-apple-darwin/release/strata
else
    cargo build --release
    cp target/release/strata "$draft/Contents/MacOS/strata"
fi
sed "s/VERSION/$version/g" packaging/macos/Info.plist >"$draft/Contents/Info.plist"
cp packaging/macos/strata.icns "$draft/Contents/Resources/"
cp LICENSE "$draft/Contents/Resources/LICENSE.txt"
cp assets/fonts/*OFL.txt "$draft/Contents/Resources/"
plutil -lint "$draft/Contents/Info.plist" >/dev/null
# Signed for this Mac only. Apple's chips refuse a program with no signature at all.
codesign --force --sign - "$draft"
codesign --verify --strict "$draft"
[ -d "$app" ] && rm -r "$app"
mv "$draft" "$app"
rmdir dist/draft
ditto -c -k --keepParent "$app" dist/Strata.zip
echo "Made $app ($(du -sh "$app" | cut -f1))"

if [ -n "$install" ]; then
    # Replaces only an app that is Strata.
    if [ -e /Applications/Strata.app ]; then
        id=$(defaults read /Applications/Strata.app/Contents/Info CFBundleIdentifier 2>/dev/null || true)
        [ "$id" = app.strata.Strata ] || { echo "/Applications/Strata.app is another app, so it stays." >&2; exit 1; }
        rm -r /Applications/Strata.app
    fi
    ditto "$app" /Applications/Strata.app
    echo "Installed in /Applications"
fi
