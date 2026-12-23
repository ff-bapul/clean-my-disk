#!/bin/bash
# Build "dist/Clean My Disk.app" and a zip of it.
# The app runs on both Apple Silicon and Intel Macs if both Rust targets are installed:
#   rustup target add aarch64-apple-darwin x86_64-apple-darwin
# Otherwise it runs only on this Mac's processor type.
# To sign with your Apple Developer ID: SIGN_ID="Developer ID Application: ..." packaging/macos.sh
set -euo pipefail
cd "$(dirname "$0")/.."

export MACOSX_DEPLOYMENT_TARGET=11.0
binaries=()
kind=""
for arch in aarch64 x86_64; do
    target=$arch-apple-darwin
    if [ -d "$(rustc --print sysroot)/lib/rustlib/$target/lib" ]; then
        cargo build --release --target "$target"
        binaries+=("target/$target/release/clean_my_disk")
        kind=$arch
    fi
done
[ ${#binaries[@]} -eq 2 ] && kind=universal
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app="dist/Clean My Disk.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create "${binaries[@]}" -output "$app/Contents/MacOS/clean_my_disk"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/icon.iconset"
sips -s format png packaging/icon.svg --out "$work/icon.png" >/dev/null
for size in 16 32 128 256 512; do
    sips -z $size $size "$work/icon.png" --out "$work/icon.iconset/icon_${size}x${size}.png" >/dev/null
    sips -z $((size * 2)) $((size * 2)) "$work/icon.png" --out "$work/icon.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$work/icon.iconset" -o "$app/Contents/Resources/icon.icns"

why="Clean My Disk looks for duplicate and big files here."
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Clean My Disk</string>
<key>CFBundleIdentifier</key><string>local.clean-my-disk</string>
<key>CFBundleExecutable</key><string>clean_my_disk</string>
<key>CFBundleIconFile</key><string>icon</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSDesktopFolderUsageDescription</key><string>$why</string>
<key>NSDocumentsFolderUsageDescription</key><string>$why</string>
<key>NSDownloadsFolderUsageDescription</key><string>$why</string>
<key>NSRemovableVolumesUsageDescription</key><string>$why</string>
<key>NSNetworkVolumesUsageDescription</key><string>$why</string>
</dict></plist>
PLIST
plutil -lint "$app/Contents/Info.plist"

if [ -n "${SIGN_ID:-}" ]; then
    codesign --force --options runtime --timestamp --sign "$SIGN_ID" "$app"
else
    codesign --force --sign - "$app"
fi
zip="dist/Clean-My-Disk-$version-$kind.zip"
rm -f "$zip"
ditto -c -k --keepParent "$app" "$zip"
echo "Built $app and $zip"
