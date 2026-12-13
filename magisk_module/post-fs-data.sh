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
    # PackageManager may assign a fresh UID when the package returns, even
    # after a manual override or an OS update from an older module.
    [ ! -e "$MODDIR/$d/.replace" ] || touch "$MODDIR/.restore-systemui"
    rm -rf "${MODDIR:?}/$d"
done
keep_systemui() {
    echo "$(date '+%T') post-fs-data: SystemUI kept ($1)" >> "$LOG"
    exit 0
}

# Arm before masking. Even an interrupted boot or a helper that never starts leaves
# recovery armed. Only the registered bar's keyguard callback clears this file.
pending=/data/adb/enzui-systemui-pending
[ ! -e "$pending" ] || keep_systemui "fallback: previous status bar/keyguard registration unconfirmed"
[ ! -e /data/adb/enzui-systemui-on ] || keep_systemui "manual override"
sdk=$(getprop ro.build.version.sdk)
[ "$sdk" = 37 ] || keep_systemui "unverified SDK $sdk"
for apk in etc/EnzFramework.apk app/EnzKeyguard/EnzKeyguard.apk priv-app/CompositorApp/CompositorApp.apk; do
    [ -s "$MODDIR/system/$apk" ] || keep_systemui "missing $apk"
done
for real in /system/priv-app/SystemUI /system_ext/priv-app/SystemUI /product/priv-app/SystemUI; do
    [ -f "$real/SystemUI.apk" ] || continue
    case $real in
        /system/*) d=$real ;;
        *) d=/system$real ;;
    esac
    touch "$pending" || keep_systemui "cannot arm recovery"
    if ! { mkdir -p "$MODDIR$d" "${overlay%/*}" &&
           cp "$MODDIR/system/etc/EnzFramework.apk" "$overlay" &&
           touch "$MODDIR$d/.replace"; }; then
        rm -f "$overlay" "$MODDIR$d/.replace"
        keep_systemui "failed to stage replacement"
    fi
    rm -f "$MODDIR/.restore-systemui"
    echo "$(date '+%T') post-fs-data: SystemUI left out ($real), recovery armed" >> "$LOG"
    exit 0
done
keep_systemui "no supported SystemUI path"
