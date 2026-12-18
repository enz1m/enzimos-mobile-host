#!/system/bin/sh
# Link Android's shared storage folders into the Linux user's home (enzimOS Mobile).
#
#   ~/Pictures  <-> Pictures        ~/DCIM    <-> DCIM (camera)
#   ~/Downloads <-> Download        ~/Music   <-> Music
#   ~/Documents <-> Documents       ~/Videos  <-> Movies
#
# Root's home: bind mounts of the FUSE view (/storage/emulated/0/...), not of /data/media: through
# FUSE the files root creates get Android's owners (media_rw) and permissions, so Android apps can
# read them. The apps' user (enzimos) gets binds of /data/media/0 itself (see below).
# MediaProvider doesn't index root's writes; enzimos-mobile watches these folders and asks Android to
# scan what changes (storage_sync.rs).
#
# Idempotent: already-linked folders are skipped. Waits for credential-encrypted storage (with an
# Android PIN it only opens at the first unlock after boot). Usage: link-storage.sh <rootfs> [--now]
#
# DANGER: once linked, deleting the rootfs (rm -rf) or a home deletes the phone's photos and downloads.
# Unmount first (uninstall.sh / unlink-storage).

ROOTFS="${1:-/data/local/tmp/chrootarch}"
HOME_DIR="$ROOTFS/root"
SRC=/storage/emulated/0
PAIRS="Pictures:Pictures DCIM:DCIM Downloads:Download Documents:Documents Music:Music Videos:Movies"

log() { echo "link-storage: $*"; }

# Wait for the user's storage (CE unlocked + the FUSE daemon serving it); every 5 s until ready
if [ "$2" != "--now" ]; then
    while [ "$(getprop sys.user.0.ce_available)" != "true" ] || [ ! -d "$SRC/Download" ]; do
        sleep 5
    done
fi
[ -d "$SRC/Download" ] || { log "shared storage not available"; exit 1; }
[ -d "$HOME_DIR" ] || { log "no $HOME_DIR"; exit 1; }

# link_home <home> <source root> <owner uid or empty>: bind the Android folders into one home
link_home() {
    home=$1; root=$2; owner=$3
    for pair in $PAIRS; do
        name=${pair%%:*}
        android=${pair#*:}
        target="$home/$name"
        source="$root/$android"
        mkdir -p "$SRC/$android"
        if mountpoint -q "$target" 2>/dev/null; then
            continue
        fi
        if [ -e "$target" ] && [ ! -d "$target" ]; then
            log "$target is not a folder, left alone"
            continue
        fi
        mkdir -p "$target"
        [ -n "$owner" ] && chown "$owner:$owner" "$target"
        # Anything already in the Linux folder moves to the Android side first (it would be hidden
        # under the mount). Copied through FUSE (Android owners), removed only when the copy worked.
        if [ -n "$(ls -A "$target" 2>/dev/null)" ]; then
            log "moving existing $name into $android"
            if cp -a "$target"/. "$SRC/$android"/ 2>/dev/null || cp -r "$target"/. "$SRC/$android"/; then
                rm -rf "$target"/* "$target"/.[!.]* "$target"/..?* 2>/dev/null
            else
                log "copy of $name failed, not linking it"
                continue
            fi
        fi
        if mount -o bind "$source" "$target"; then
            log "linked $target -> $android"
        else
            log "linking $target failed"
        fi
    done

    # Freedesktop user folders (file pickers, browsers' download folder, …). Only keys still at
    # their defaults are set, so the user's own choices stay.
    CFG="$home/.config"
    mkdir -p "$CFG"
    DIRS="$CFG/user-dirs.dirs"
    [ -f "$DIRS" ] || : > "$DIRS"
    setkey() {
        grep -q "^$1=" "$DIRS" || echo "$1=\"\$HOME/$2\"" >> "$DIRS"
    }
    setkey XDG_DOWNLOAD_DIR Downloads
    setkey XDG_PICTURES_DIR Pictures
    setkey XDG_DOCUMENTS_DIR Documents
    setkey XDG_MUSIC_DIR Music
    setkey XDG_VIDEOS_DIR Videos
    # xdg-user-dirs-update must not "reset" them on login
    grep -q '^enabled=' "$CFG/user-dirs.conf" 2>/dev/null || echo "enabled=False" >> "$CFG/user-dirs.conf"

    # File-picker bookmarks (GTK 3/4): the camera roll (and, for root, the whole phone storage)
    BM="$CFG/gtk-3.0/bookmarks"
    mkdir -p "$CFG/gtk-3.0"
    [ -f "$BM" ] || : > "$BM"
    rel=${home#$ROOTFS}
    grep -q "file://$rel/DCIM" "$BM" || echo "file://$rel/DCIM Camera" >> "$BM"
    if [ -z "$owner" ]; then
        grep -q "file:///media/sdcard" "$BM" || echo "file:///media/sdcard Phone storage" >> "$BM"
    else
        chown "$owner:$owner" "$CFG" "$DIRS" "$CFG/user-dirs.conf" "$CFG/gtk-3.0" "$BM"
    fi
}

# root (the shell, Terminal, Store): the FUSE view, so its files get Android's owners
link_home "$HOME_DIR" "$SRC" ""
# the ordinary user the apps run as (enzui, enzimos-app-launch): FUSE answers only root, shell and
# system, so its folders are binds of the folder behind it, /data/media/0 (media_rw, setgid,
# group-writable), which enzimos reaches through its media_rw group. Android sees its files at once.
U_LINE=$(grep '^enzimos:' "$ROOTFS/etc/passwd" 2>/dev/null)
if [ -n "$U_LINE" ] && [ -d /data/media/0 ]; then
    U_ID=$(echo "$U_LINE" | cut -d: -f3)
    mkdir -p "$ROOTFS/home/enzimos" && chown "$U_ID:$U_ID" "$ROOTFS/home/enzimos"
    link_home "$ROOTFS/home/enzimos" /data/media/0 "$U_ID"
fi
exit 0
