#!/system/bin/sh
# Undo link-storage.sh: unmount the Android folders from the Linux home (they stay on the phone).
# Run before deleting or backing up the rootfs, or the phone's photos go with it.
ROOTFS="${1:-/data/local/tmp/chrootarch}"
for name in Pictures DCIM Downloads Documents Music Videos; do
    # (and desktop mode's binds of them in the desktop user's home: desktop-session.sh; the apps'
    # user's binds of /data/media/0: link-storage.sh)
    for t in "$ROOTFS/home/alarm/$name" "$ROOTFS/home/enzimos/$name" "$ROOTFS/root/$name"; do
        mountpoint -q "$t" 2>/dev/null && umount "$t" 2>/dev/null || umount -l "$t" 2>/dev/null
    done
done
# the apps' read-only view of the theme (enzimos-app-launch)
t="$ROOTFS/home/enzimos/.config/enzui"
mountpoint -q "$t" 2>/dev/null && { umount "$t" 2>/dev/null || umount -l "$t" 2>/dev/null; }
exit 0
