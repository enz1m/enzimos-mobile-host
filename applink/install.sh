#!/bin/bash
# Build and install App Link (the PC side, an enzUI app) for this user:
# ~/.local/bin/enzim-applink + an "App Link" menu entry. Needs the Rust toolchain (rustup), the
# enzUI / iced forks (fetched by cargo), and GStreamer 1.22+ with an H.264 decoder
# (Arch: gst-plugins-base gst-plugins-bad gst-libav; GPU decoding: gst-plugin-va).
set -e
here=$(cd "$(dirname "$0")" && pwd)
target=${CARGO_TARGET_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/enzui-mobile-build/applink-desktop-target}
(cd "$here/desktop" && CARGO_TARGET_DIR="$target" CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4} cargo build --release)
install -Dm755 "$target/release/enzim-applink" "$HOME/.local/bin/enzim-applink"
install -d "$HOME/.local/share/applications"
# the entries and program from before App Link took its dev.enzim ID and enzim- name
rm -f "$HOME/.local/share/applications/"org.enzim*.AppLink.desktop "$HOME/.local/bin/enz-applink"
cat > "$HOME/.local/share/applications/dev.enzim.AppLink.desktop" <<DESK
[Desktop Entry]
Type=Application
Name=App Link
GenericName=Phone apps
Comment=Open your phone's Android apps in windows on this PC
Exec=$HOME/.local/bin/enzim-applink
Icon=phone
Categories=Utility;Network;
Keywords=phone;android;mirror;stream;
StartupWMClass=dev.enzim.AppLink
DBusActivatable=false
DESK
echo "App Link installed: open it from your app menu, or run enzim-applink"
