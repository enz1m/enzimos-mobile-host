#!/system/bin/sh
# enzUI Mobile OS, early boot (before Magisk mounts the module's files): Android's SystemUI is left
# out. Its status bar, lock screen, notification shade and wallpaper ran underneath the shell for
# nothing (a few percent of a core and ~330 MB on a Pixel 6 Pro), and its lock screen took the
# fingerprint sensor from the shell's. Its folder is hidden with Magisk's `.replace`, found where
# this phone keeps it. The shell stands in for what Android apps still asked SystemUI for.
#
# /data/adb/enzui-systemui-on (any content) brings SystemUI back from the next boot on.

MODDIR=${0%/*}
overlay="$MODDIR/system/product/overlay/EnzFramework.apk"
rm -f "$overlay"
LOG=/data/local/tmp/enzui-boot.log
for d in system/priv-app/SystemUI system/system_ext/priv-app/SystemUI system/product/priv-app/SystemUI; do
    rm -rf "$MODDIR/$d"
done
if [ -e /data/adb/enzui-systemui-on ]; then
    echo "$(date '+%T') post-fs-data: SystemUI kept (/data/adb/enzui-systemui-on)" >> $LOG
    exit 0
fi
for real in /system/priv-app/SystemUI /system_ext/priv-app/SystemUI /product/priv-app/SystemUI; do
    [ -f "$real/SystemUI.apk" ] || continue
    case $real in
        /system/*) d=$real ;;
        *) d=/system$real ;;
    esac
    mkdir -p "$MODDIR$d" && touch "$MODDIR$d/.replace"
    if [ -f "$MODDIR/system/etc/EnzFramework.apk" ]; then
        mkdir -p "${overlay%/*}" && cp "$MODDIR/system/etc/EnzFramework.apk" "$overlay"
    fi
    echo "$(date '+%T') post-fs-data: SystemUI left out ($real)" >> $LOG
done
