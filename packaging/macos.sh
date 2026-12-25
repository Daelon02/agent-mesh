#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' crates/ui-iced/Cargo.toml)
arch=${1:-$(uname -m)}
case "$arch" in
  arm64|x86_64) ;;
  *) echo "Unsupported architecture" >&2; exit 1 ;;
esac
binary=${2:-target/release/agent-mesh}
output=${3:-target/installers}
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
app="$stage/Agent Mesh.app"
icons="$stage/AgentMesh.iconset"
id=com.github.daelon02.agentmesh
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$icons" "$output"
install -m755 "$binary" "$app/Contents/MacOS/agent-mesh"
lipo "$app/Contents/MacOS/agent-mesh" -verify_arch "$arch"
qlmanage -t -s 1024 -o "$stage" crates/ui-iced/assets/app-icon.svg
test -s "$stage/app-icon.svg.png"
for size in 16 32 128 256 512; do
  for scale in 1 2; do
    px=$((size * scale))
    suffix=''
    if [[ $scale == 2 ]]; then suffix='@2x'; fi
    sips -z "$px" "$px" "$stage/app-icon.svg.png" --out "$icons/icon_${size}x${size}${suffix}.png" >/dev/null
  done
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/AgentMesh.icns"
cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>agent-mesh</string>
<key>CFBundleIdentifier</key><string>$id</string>
<key>CFBundleName</key><string>Agent Mesh</string>
<key>CFBundleIconFile</key><string>AgentMesh.icns</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>$version</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSLocalNetworkUsageDescription</key><string>Connect your paired devices to Remote Control.</string>
</dict></plist>
EOF
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
out="$output/Agent-Mesh-$version-macOS-$arch.pkg"
pkgbuild --component "$app" --install-location /Applications --identifier "$id.pkg" --version "$version" "$out"
pkgutil --expand-full "$out" "$stage/check"
cmp "$app/Contents/MacOS/agent-mesh" "$(find "$stage/check" -path '*/Contents/MacOS/agent-mesh' -type f -print)"
