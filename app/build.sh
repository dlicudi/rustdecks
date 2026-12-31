#!/bin/bash
# Build an ad-hoc signed app for this Mac. No Node toolchain or server.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --locked --release
out="$PWD/target/mac"
mkdir -p "$out"
stage="$(mktemp -d "$out/build.XXXXXXXX")"
bundle="$stage/RustDecks.app"
resources="$bundle/Contents/Resources"
mkdir -p "$bundle/Contents/MacOS" "$resources/examples" "$stage/AppIcon.iconset"
swiftc -module-cache-path "$out/modules" -O app/main.swift -o "$bundle/Contents/MacOS/RustDecks"
swift -module-cache-path "$out/modules" app/icon.swift "$stage/AppIcon.iconset"
iconutil -c icns "$stage/AppIcon.iconset" -o "$resources/AppIcon.icns"
cp target/release/rustdecks "$resources/rustdecks"
cp -R app/web "$resources/"
cp LICENSE THIRD-PARTY-NOTICES.md "$resources/"
cp assets/fonts/*.txt "$resources/"
for profile in examples/*.yaml; do
    [[ "$profile" == examples/demo.yaml ]] && continue
    target/release/rustdecks check "$profile"
    cp "$profile" "$resources/examples/"
done
version="$(awk -F'"' '/^version = / {print $2; exit}' Cargo.toml)"
cat > "$bundle/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.dlicudi.rustdecks</string>
<key>CFBundleExecutable</key><string>RustDecks</string>
<key>CFBundleName</key><string>RustDecks</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleIconFile</key><string>AppIcon</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>NSLocalNetworkUsageDescription</key><string>Find X-Plane on your network and connect the Loupedeck to your aircraft.</string>
</dict></plist>
PLIST
plutil -lint "$bundle/Contents/Info.plist"
codesign --force --sign - "$resources/rustdecks"
codesign --sign - "$bundle"
codesign --verify --deep --strict "$bundle"
echo "$bundle"
