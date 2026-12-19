#!/system/bin/sh
# enzimOS Mobile, early boot (before Magisk mounts the module's files): Android's SystemUI is left
# out. Its status bar, lock screen, notification shade and wallpaper ran underneath the shell for
# nothing (a few percent of a core and ~330 MB on a Pixel 6 Pro), and its lock screen took the
# fingerprint sensor from the shell's. Its folder is hidden with Magisk's `.replace`, found where
# this phone keeps it. The shell stands in for what Android apps still asked SystemUI for.
#
# /data/adb/enzimos-systemui-on (any content) brings SystemUI back from the next boot on.

MODDIR=${0%/*}
# The marks from before the enzimos names (/data/adb/enzui-*) take the new ones, and the module from
# then (enzui-mobile-os) goes: its files are this one's, and its uninstall script, which gives
# Android's own apps back, must not run
for m in systemui-pending systemui-on android-updates-off package-move; do
    [ -e /data/adb/enzui-$m ] && [ ! -e /data/adb/enzimos-$m ] && mv /data/adb/enzui-$m /data/adb/enzimos-$m
done
[ -e /data/local/tmp/enzui-install.done ] && mv /data/local/tmp/enzui-install.done /data/local/tmp/enzimos-install.done
# (and the logs, pid files and lock the old names left: nothing uses them any more)
for f in enzui-boot.log enzui-statusbar.log enzui-venus.log enzui-venus.pid enzui-screenrecord.log \
    enzui-shell-supervisor.pid enzui-shell-launch.lock enzui-keyboard phone-shell.log phone-shell.prev.log; do
    rm -rf "/data/local/tmp/$f"
done
if [ -d /data/adb/modules/enzui-mobile-os ]; then
    rm -f /data/adb/modules/enzui-mobile-os/uninstall.sh /data/adb/modules/enzui-mobile-os/service.sh \
        /data/adb/modules/enzui-mobile-os/post-fs-data.sh
    touch /data/adb/modules/enzui-mobile-os/disable /data/adb/modules/enzui-mobile-os/remove
fi
overlay="$MODDIR/system/product/overlay/EnzFramework.apk"
rm -f "$overlay"
LOG=/data/local/tmp/enzimos-boot.log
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
pending=/data/adb/enzimos-systemui-pending
[ ! -e "$pending" ] || keep_systemui "fallback: previous status bar/keyguard registration unconfirmed"
[ ! -e /data/adb/enzimos-systemui-on ] || keep_systemui "manual override"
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
