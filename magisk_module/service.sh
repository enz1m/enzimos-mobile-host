#!/system/bin/sh
# enzimOS Mobile early-boot service (Magisk / KernelSU universal module)

MODDIR=${0%/*}
LOG=/data/local/tmp/enzimos-boot.log
exec >>"$LOG" 2>&1
echo "=== enzimOS Mobile boot: $(date) ==="

# Root for CompositorApp (it starts the Linux side), before it asks: granted here at every boot, as
# soon as the package manager answers (before the app starts as the home screen). The installer
# grants it too, but the app's uid can change at the first boot after an install (the module's
# system copy and the installed one are reconciled): without a grant for the new uid Magisk would
# show a prompt nobody is there to answer, and the shell would never start
i=0
while [ $i -lt 120 ]; do
    uid=$(pm list packages -U dev.enzim.mobile 2>/dev/null | sed -n 's/.*uid:\([0-9]*\).*/\1/p' | head -n 1)
    [ -n "$uid" ] && break
    sleep 0.5; i=$((i + 1))
done
if [ -n "$uid" ]; then
    magisk --sqlite "REPLACE INTO policies (uid,policy,until,logging,notification) VALUES($uid,2,0,1,0)" \
        && echo "$(date '+%T') root allowed for the app (uid $uid)"
fi

# Wait for Android boot_completed
while [ "$(getprop sys.boot_completed)" != "1" ]; do
    sleep 1
done
sleep 2

# Returning after a masked boot, SystemUI can get a new UID without its default
# runtime grants. Its keyguard then crashes during Bluetooth and contacts setup.
# Restrict repair to the stock APK and leave user and policy decisions intact.
# Wait for boot completion so the runtime permission state is visible. A
# module upgrade can also replace the directory containing the old mask.
if [ -e "$MODDIR/.restore-systemui" ] || [ -e /data/adb/enzimos-systemui-pending ]; then
    echo "SystemUI recovery: checking returning package"
    case "$(pm path --user 0 com.android.systemui | head -n 1)" in
        package:/system/priv-app/SystemUI/SystemUI.apk|package:/system_ext/priv-app/SystemUI/SystemUI.apk|package:/product/priv-app/SystemUI/SystemUI.apk)
            grants=$(dumpsys package com.android.systemui | sed -n '/^    User 0:/,/^    User [1-9]/p')
            if [ -z "$grants" ]; then
                echo "SystemUI recovery: package permission state unavailable"
            fi
            for perm in BLUETOOTH_CONNECT READ_CONTACTS; do
                line=$(printf '%s\n' "$grants" | grep -F "android.permission.$perm: granted=false, flags=[")
                case "$line" in
                    ""|*USER_SET*|*USER_FIXED*|*POLICY_FIXED*|*SYSTEM_FIXED*) continue ;;
                esac
                if pm grant --user 0 com.android.systemui "android.permission.$perm"; then
                    echo "SystemUI recovery: restored $perm"
                else
                    echo "SystemUI recovery: could not restore $perm"
                fi
            done
            rm -f "$MODDIR/.restore-systemui"
            ;;
    esac
fi

# 0. Ensure SELinux rules are active (works even when module was installed manually without preinit mirror)
if [ -f "$MODDIR/sepolicy.rule" ]; then
    SEPOL_BIN=$(command -v magiskpolicy || command -v supolicy || echo /data/adb/magisk/magiskpolicy)
    [ -x "$SEPOL_BIN" ] && "$SEPOL_BIN" --live --apply "$MODDIR/sepolicy.rule" || true
fi

# Android's own system updates (LineageOS's updater) off, until an update has been tested with
# enzimOS: it replaces the boot image, and with it the Magisk root enzimOS runs on. Once per phone (the
# marker): turned back on by hand (`pm enable org.lineageos.updater`) it stays on. A ROM without that
# updater marks it done; a failure changes nothing and is tried again at the next boot
UPD_MARK=/data/adb/enzimos-android-updates-off
if [ ! -e $UPD_MARK ]; then
    if pm list packages -e 2>/dev/null | grep -qx 'package:org.lineageos.updater'; then
        pm disable-user --user 0 org.lineageos.updater >/dev/null 2>&1 \
            && echo "Android's system updater turned off (LineageOS)" && touch $UPD_MARK
    elif pm list packages 2>/dev/null | grep -q .; then
        touch $UPD_MARK
    fi
fi

# 1. Mount the Arch Linux ARM rootfs (the path CompositorApp's shell supervisor uses)
ROOTFS=""
[ -d /data/local/tmp/chrootarch/usr ] && ROOTFS=/data/local/tmp/chrootarch

if [ -n "$ROOTFS" ]; then
    echo "Mounting Linux rootfs at $ROOTFS"
    mkdir -p "$ROOTFS/proc" "$ROOTFS/sys" "$ROOTFS/dev" "$ROOTFS/dev/pts" "$ROOTFS/androidcache" "$ROOTFS/media/sdcard"
    # the Linux system's root a mount of its own (recursive: its own mounts come along): bubblewrap,
    # the sandbox Flatpak apps run in, can't set up inside a root that isn't one. (mountpoint can't
    # tell a self-bind on the same filesystem: /proc/self/mountinfo can)
    awk -v m="$ROOTFS" '$5 == m {f = 1} END {exit !f}' /proc/self/mountinfo || mount -o rbind "$ROOTFS" "$ROOTFS"
    # and setuid works in it (Android mounts /data nosuid): bubblewrap, D-Bus's activation helper and
    # the other setuid programs of Arch Linux work as they do on a desktop (its default accounts'
    # passwords are locked: enzimos-mobile-shell)
    mount -o remount,bind,suid "$ROOTFS" 2>/dev/null || true
    # /dev/fuse as on a Linux desktop (0666; Android makes it root's alone): fusermount3 opens it as
    # the user it mounts for (the document portal, which shares files with Flatpak apps). Only a
    # mount through setuid fusermount3 does anything with it; SELinux still keeps Android's apps off it
    chmod 666 /dev/fuse 2>/dev/null || true
    mountpoint -q "$ROOTFS/proc" || mount -t proc proc "$ROOTFS/proc"
    mountpoint -q "$ROOTFS/sys" || mount -t sysfs sysfs "$ROOTFS/sys"
    mountpoint -q "$ROOTFS/dev" || mount -o bind /dev "$ROOTFS/dev"
    mountpoint -q "$ROOTFS/dev/pts" || mount -o bind /dev/pts "$ROOTFS/dev/pts"
    # the app's shared dir (not its cache dir: Android empties that when storage runs low, and the
    # compositor's sockets went with it). Only the app makes it (a root-made dir would lack the
    # app's SELinux categories and the app couldn't write there): until it exists the phone
    # shell's launcher mounts it
    SHARED=/data/user_de/0/dev.enzim.mobile/files/shared
    # (an older mount, of the cache dir or of the shared dir in credential storage, is replaced)
    while grep " $ROOTFS/androidcache " /proc/self/mountinfo | cut -d" " -f4 | grep -qv "^/user_de/"; do
        umount -l "$ROOTFS/androidcache" || break
    done
    if [ -d $SHARED ]; then
        chmod 1777 $SHARED  # sticky: see shell_launch.rs
        mountpoint -q "$ROOTFS/androidcache" || mount -o bind $SHARED "$ROOTFS/androidcache"
    fi
    [ -d /sdcard ] && { mountpoint -q "$ROOTFS/media/sdcard" || mount -o bind /sdcard "$ROOTFS/media/sdcard"; }
    # Android's Pictures / DCIM / Download / Documents / Music / Movies in the Linux home (waits for
    # the user's storage to unlock, in the background)
    [ -f "$MODDIR/link-storage.sh" ] && sh "$MODDIR/link-storage.sh" "$ROOTFS" &
fi

# 2. Pre-authorize CompositorApp in Magisk superuser DB (no prompt/denied toast on boot)
APP_UID=$(stat -c %u /data/data/dev.enzim.mobile 2>/dev/null)
if [ -n "$APP_UID" ]; then
    MAGISK_BIN=$(command -v magisk || echo /debug_ramdisk/magisk)
    if [ -x "$MAGISK_BIN" ]; then
        "$MAGISK_BIN" --sqlite "REPLACE INTO policies (uid, policy, until, logging, notification) VALUES ($APP_UID, 2, 0, 0, 0);" || true
    fi
fi

# 2b. The app's move to its new package name: the old one removed, its settings carried over (once)
# (credential storage's part in the background: it waits for the first unlock)
if [ -f "$MODDIR/package-move.sh" ]; then
    sh "$MODDIR/package-move.sh" restore
    sh "$MODDIR/package-move.sh" restore-ce &
fi

# 3. Configure CompositorApp as sole Home / Dialer / NotificationListener & strip stock UI clutter
cmd package set-home-activity dev.enzim.mobile/.CompositorActivity || true
cmd notification allow_listener dev.enzim.mobile/.EnzNotificationListener || true
cmd role add-role-holder android.app.role.DIALER dev.enzim.mobile || true
# Runtime permissions for the in-process bridge queries (Contacts, Call log, SMS)
for perm in READ_CONTACTS READ_CALL_LOG READ_SMS SEND_SMS RECEIVE_SMS RECEIVE_MMS RECEIVE_WAP_PUSH \
            READ_PHONE_STATE READ_PHONE_NUMBERS CALL_PHONE POST_NOTIFICATIONS BLUETOOTH_CONNECT BLUETOOTH_ADVERTISE READ_CALENDAR WRITE_CALENDAR \
            WRITE_CONTACTS CAMERA ACCESS_FINE_LOCATION ACCESS_COARSE_LOCATION ACTIVITY_RECOGNITION RECORD_AUDIO \
            READ_MEDIA_IMAGES READ_MEDIA_VIDEO READ_MEDIA_AUDIO WRITE_CALL_LOG; do
    pm grant dev.enzim.mobile "android.permission.$perm" 2>/dev/null || true
done
# Settings → SIMs: mobile data used this month (usage stats access)
appops set dev.enzim.mobile GET_USAGE_STATS allow 2>/dev/null || true
appops set dev.enzim.mobile SCHEDULE_EXACT_ALARM allow 2>/dev/null || true
# Android apps' own calls (WhatsApp, Signal…) on the shell's call screen (EnzInCallService)
appops set dev.enzim.mobile MANAGE_ONGOING_CALLS allow 2>/dev/null || true
# enzimOS is the default SMS app (EnzSms stores incoming texts, the shell's Messages app is the UI;
# without a default SMS app incoming texts are dropped). Taken over from nobody or the stock
# Messaging app; another SMS app the user picked is left alone. uninstall.sh gives it back.
SMS_HOLDER="$(cmd role get-role-holders android.app.role.SMS 2>/dev/null | tr -d '[:space:]')"
if [ -z "$SMS_HOLDER" ] || [ "$SMS_HOLDER" = "com.android.messaging" ]; then
    cmd role add-role-holder android.app.role.SMS dev.enzim.mobile 2>/dev/null || true
fi

# enzimOS is the browser too (links from Android apps open in the Linux browser, EnzOpen): taken over
# from nobody or the stock browser; another browser the user picked is left alone
BROWSER_HOLDER="$(cmd role get-role-holders android.app.role.BROWSER 2>/dev/null | tr -d '[:space:]')"
if [ -z "$BROWSER_HOLDER" ] || [ "$BROWSER_HOLDER" = "org.lineageos.jelly" ]; then
    cmd role add-role-holder android.app.role.BROWSER dev.enzim.mobile 2>/dev/null || true
fi

# Disable the stock LineageOS apps the shell replaces (100% reversible in uninstall.sh): launcher,
# browser, gallery, music, contacts, clock, calculator, calendar, PDF viewer (what Android apps open
# goes to the shell's and the Linux apps instead: EnzOpen). Settings, the camera, the recorder, the
# file picker (DocumentsUI) and SIM Toolkit stay: nothing replaces them.
for pkg in com.android.launcher3 org.lineageos.jelly org.lineageos.eleven org.lineageos.twelve \
           org.lineageos.glimpse com.android.contacts com.android.deskclock com.android.calculator2 \
           org.lineageos.etar org.lineageos.camelot; do
    pm disable-user --user 0 "$pkg" 2>/dev/null || true
done
# the stock Messaging app only while enzimOS holds the SMS role. The stock Phone app stays: Telecom's
# fallback call screen (if enzimOS's can't come up, an emergency call included); the shell hides it and
# its notifications instead.
[ "$(cmd role get-role-holders android.app.role.SMS 2>/dev/null | tr -d '[:space:]')" = dev.enzim.mobile ] \
    && pm disable-user --user 0 com.android.messaging 2>/dev/null

# LineageOS's Trust onboarding ("Discover Trust") marked as seen: its screens are Android's
# Settings, which enzimOS replaces (the app's notification listener hides the rest of Trust's notices)
content insert --uri content://lineagesettings/system --bind name:s:trust_interface_hinted --bind value:s:1 2>/dev/null || true

# Disable Android's swipe-only keyguard when no Android PIN/pattern is set
# (safe no-op if the user has configured an Android PIN/pattern/password)
locksettings set-disabled true 2>/dev/null || true
# (only then: with a PIN set, "dismiss" raises Android's PIN bouncer over the shell's lock screen,
# which after a reboot unlocks Android itself with that PIN)
if [ "$(locksettings get-disabled 2>/dev/null)" = true ]; then
    wm dismiss-keyguard 2>/dev/null || true
fi
# With the keyguard disabled, SystemUI's delayed "lock" step (5 s after screen-off) dismisses it
# again and that wakes the dozing screen (WAKE_REASON_GESTURE / BOUNCER_DOZING): the phone never
# stayed asleep. Locking right at screen-off avoids the wake-up.
settings put secure lock_screen_lock_after_timeout 0 2>/dev/null || true
# Android's own lock screen stays locked under the shell's (it guards the Android PIN, fingerprints,
# encrypted storage). On a wake the shell covers it within ~50 ms; when the phone is sluggish it can
# show for a split second first: then it should show nothing — no notifications, media, wallet /
# device controls or weather on it (the app blackens its wallpaper). The shell's own lock screen
# and notifications don't use these.
for k in lock_screen_show_notifications lock_screen_allow_private_notifications media_controls_lock_screen \
         lockscreen_show_wallet lockscreen_show_controls lock_screen_weather_enabled; do
    settings put secure $k 0 2>/dev/null || true
done

# 4. Ensure CompositorActivity has a live listening wayland-0 socket (clean stale sockets from prior boot / Direct Boot)
if ! grep -q "dev.enzim.mobile/files/shared/wayland-0" /proc/net/unix 2>/dev/null; then
    am force-stop dev.enzim.mobile 2>/dev/null || true
    rm -f /data/user_de/0/dev.enzim.mobile/files/shared/wayland-0 \
          /data/user_de/0/dev.enzim.mobile/files/shared/wayland-0.lock \
          /data/user_de/0/dev.enzim.mobile/files/shared/android-bridge.sock
    am start -n dev.enzim.mobile/.CompositorActivity || true
fi

# enzimos-mobile itself is started (and restarted if it exits) by CompositorActivity's supervisor
# (auto_launch_phone_shell in android/src/main/rust/src/lib.rs) once the Wayland socket is up
echo "=== enzimOS Mobile ready ==="

# 5. Watchdog: the shell should be up within a minute and a half of boot. If the app comes up
# without starting it (possible on the first boot after an install), the screen stays blank: the
# app is started again then (its start launches the shell)
(
    i=0
    while [ $i -lt 45 ]; do
        pidof enzimos-mobile >/dev/null && exit 0
        sleep 2; i=$((i + 1))
    done
    echo "$(date '+%T') watchdog: no shell after 90 s, starting the app again" >> /data/local/tmp/enzimos-boot.log
    am force-stop dev.enzim.mobile 2>/dev/null
    sleep 1
    am start -n dev.enzim.mobile/.CompositorActivity >/dev/null 2>&1
) &
