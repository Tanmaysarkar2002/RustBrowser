#!/usr/bin/env bash
# Package a release build of Ferro for Linux: a .deb (Debian, Ubuntu and
# their relatives) and a .tar.gz (any other distribution).
#
#   cargo build --release -p ferro
#   ./scripts/package-linux.sh 0.1.0        # → dist/ferro_0.1.0_amd64.deb, dist/ferro-0.1.0-linux-x64.tar.gz
#
# Chromium's sandbox needs either unprivileged user namespaces or its setuid
# helper, chrome-sandbox. Ubuntu 23.10 and later restrict the namespaces, so
# the .deb installs chrome-sandbox owned by root with the setuid bit, as
# Chrome's own package does. Ferro never runs without the sandbox.
set -euo pipefail

version=${1:?usage: package-linux.sh VERSION [TARGET_DIR]}
target=${2:-target/release}
out=dist
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

[ -x "$target/ferro" ] || { echo "no $target/ferro (cargo build --release -p ferro first)" >&2; exit 1; }
# CEF's runtime files, where cef-dll-sys unpacked them: in its build-script
# output folder, which Cargo reports. (It also copies them next to the
# binary, but finds that folder by counting up from its output folder, and
# newer Cargo versions lay build folders out differently.)
cef_out=$(cargo build --release --locked -p ferro --message-format=json 2>/dev/null \
    | jq -r 'select(.reason=="build-script-executed" and (.package_id|contains("cef-dll-sys"))) | .out_dir')
cef=
for d in "$cef_out"/cef_*/; do [ -e "$d/libcef.so" ] && cef=${d%/}; done
for f in libcef.so chrome-sandbox icudtl.dat resources.pak v8_context_snapshot.bin locales CREDITS.html; do
    [ -e "$cef/$f" ] || { echo "no CEF runtime file $f (CEF_DIR=${cef:-not found})" >&2; exit 1; }
done

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

# The browser and CEF's runtime files, side by side (ferro finds libcef.so
# through its $ORIGIN rpath). Optional files are copied when the CEF build
# has them.
app=$stage/ferro
mkdir -p "$app"
cp "$target/ferro" "$app/"
cp -r "$cef/locales" "$app/"
for f in libcef.so chrome-sandbox icudtl.dat resources.pak chrome_100_percent.pak \
    chrome_200_percent.pak v8_context_snapshot.bin libEGL.so libGLESv2.so \
    libvk_swiftshader.so vk_swiftshader_icd.json libvulkan.so.1; do
    [ -e "$cef/$f" ] && cp "$cef/$f" "$app/"
done
# CEF ships libcef.so with debug symbols (about 1.5 GB); users need none.
strip --strip-unneeded "$app/ferro" "$app"/*.so*
cp LICENSE-MIT LICENSE-APACHE "$app/"
# Chromium's and CEF's licences, as CEF ships them.
cp "$cef/CREDITS.html" "$app/CREDITS-chromium.html"
cp apps/ferro/assets/logo-256.png "$app/ferro.png"

mkdir -p "$out"

# --- .tar.gz -------------------------------------------------------------
tarname=ferro-$version-linux-x64
cat > "$app/INSTALL.txt" <<EOF
Ferro $version for Linux (x86-64)

On Debian or Ubuntu, use the .deb instead: it sets up everything below.

1. Extract this folder anywhere, for example ~/ferro.
2. Chromium's sandbox needs its helper to be owned by root and setuid
   (Ubuntu 23.10 and later, and other systems that restrict user namespaces):
     sudo chown root:root chrome-sandbox && sudo chmod 4755 chrome-sandbox
3. Run ./ferro

Ferro keeps its profile in ~/.local/share/ferro. Browsing data is encrypted
with a key kept in your system keychain (GNOME Keyring or KWallet); without
one, history and bookmarks last until Ferro closes.
EOF
tar -C "$stage" --transform "s,^ferro,$tarname," -czf "$out/$tarname.tar.gz" ferro
rm "$app/INSTALL.txt"

# --- .deb ----------------------------------------------------------------
deb=$stage/deb
mkdir -p "$deb/opt" "$deb/usr/bin" "$deb/usr/share/applications" \
    "$deb/usr/share/icons/hicolor/256x256/apps" "$deb/usr/share/doc/ferro" "$deb/DEBIAN"
cp -r "$app" "$deb/opt/ferro"
chmod 4755 "$deb/opt/ferro/chrome-sandbox"
ln -s /opt/ferro/ferro "$deb/usr/bin/ferro"
mv "$deb/opt/ferro/ferro.png" "$deb/usr/share/icons/hicolor/256x256/apps/ferro.png"
cp LICENSE-MIT LICENSE-APACHE "$deb/usr/share/doc/ferro/"
cat > "$deb/usr/share/applications/ferro.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Ferro
GenericName=Web Browser
Comment=A web browser that saves memory without losing your work
Exec=ferro
Icon=ferro
Terminal=false
Categories=Network;WebBrowser;
StartupNotify=true
EOF
size=$(du -sk "$deb" | cut -f1)
# Shared libraries ferro and libcef.so link to. Each has its pre-2024 name as
# an alternative, so the package installs on Ubuntu 22.04 and Debian 12 too.
cat > "$deb/DEBIAN/control" <<EOF
Package: ferro
Version: $version
Architecture: amd64
Maintainer: Ferro contributors <noreply@github.com>
Installed-Size: $size
Section: web
Priority: optional
Homepage: https://github.com/Tanmaysarkar2002/RustBrowser
Depends: libc6 (>= 2.35), libasound2t64 | libasound2, libatk-bridge2.0-0t64 | libatk-bridge2.0-0, libatk1.0-0t64 | libatk1.0-0, libatspi2.0-0t64 | libatspi2.0-0, libcairo2, libcups2t64 | libcups2, libdbus-1-3, libexpat1, libgbm1, libgcc-s1, libglib2.0-0t64 | libglib2.0-0, libnspr4, libnss3, libpango-1.0-0, libudev1, libx11-6, libxcb1, libxcomposite1, libxdamage1, libxext6, libxfixes3, libxkbcommon0, libxrandr2
Recommends: gnome-keyring | kwalletmanager, xdg-utils
Description: Web browser that saves memory without losing your work
 Ferro is a desktop browser written in Rust on top of Chromium (CEF). It
 puts background tabs to sleep and keeps what you typed in them, blocks
 ads and trackers, and keeps history and bookmarks encrypted.
EOF
dpkg-deb --root-owner-group --build "$deb" "$out/ferro_${version}_amd64.deb" >/dev/null

ls -l "$out/$tarname.tar.gz" "$out/ferro_${version}_amd64.deb"
