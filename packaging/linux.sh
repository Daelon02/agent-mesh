#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' crates/ui-iced/Cargo.toml)
arch=$(dpkg --print-architecture)
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
root="$stage/pkg"
mkdir -p "$root/DEBIAN" target/installers
install -Dm755 target/release/agent-mesh "$root/usr/bin/agent-mesh"
install -Dm644 crates/ui-iced/assets/app-icon.svg "$root/usr/share/icons/hicolor/scalable/apps/agent-mesh.svg"
install -Dm644 packaging/agent-mesh.desktop "$root/usr/share/applications/agent-mesh.desktop"
desktop-file-validate "$root/usr/share/applications/agent-mesh.desktop"
ldd "$root/usr/bin/agent-mesh" > "$stage/libs"
if grep -q 'not found' "$stage/libs"; then cat "$stage/libs"; exit 1; fi
mkdir -p "$stage/debian"
touch "$stage/debian/control"
deps=$(cd "$stage" && dpkg-shlibdeps -O -e"$root/usr/bin/agent-mesh" | sed 's/^shlibs:Depends=//')
test -n "$deps"
cat > "$root/DEBIAN/control" <<EOF
Package: agent-mesh
Version: $version
Architecture: $arch
Section: utils
Priority: optional
Maintainer: Agent Mesh <Daelon02@users.noreply.github.com>
Depends: $deps, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libx11-6, libxcursor1, libxi6, libxrandr2
Recommends: gnome-keyring | org.freedesktop.secrets, xdg-desktop-portal
Description: Native desktop workspace for coordinating AI agents
EOF
out="target/installers/agent-mesh_${version}_${arch}.deb"
dpkg-deb --root-owner-group --build "$root" "$out"
dpkg-deb --info "$out"
dpkg-deb -x "$out" "$stage/check"
cmp target/release/agent-mesh "$stage/check/usr/bin/agent-mesh"
