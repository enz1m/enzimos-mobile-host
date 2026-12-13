#!/system/bin/sh
# First of all: unmount the phone's folders from the Linux home, so removing the rootfs later can't
# take the user's photos and downloads with it
MODDIR=${0%/*}
for r in /data/enzui/rootfs /data/local/tmp/chrootarch; do
    [ -f "$MODDIR/unlink-storage.sh" ] && sh "$MODDIR/unlink-storage.sh" "$r"
done
# Cleanly restore the stock LineageOS apps if enzUI Mobile OS module is removed (Phone and Messaging
# before their roles go back to them below)
for pkg in com.android.launcher3 org.lineageos.jelly org.lineageos.eleven org.lineageos.twelve \
           org.lineageos.glimpse com.android.contacts com.android.deskclock com.android.calculator2 \
           org.lineageos.etar org.lineageos.camelot com.android.dialer com.android.messaging; do
    pm enable "$pkg" 2>/dev/null || true
done
cmd package set-home-activity com.android.launcher3/.uioverrides.QuickstepLauncher 2>/dev/null || true
cmd statusbar send-disable-flag none 2>/dev/null || true
# Android's own lock screen and its default lock delay; Android's privacy dots
locksettings set-disabled false 2>/dev/null || true
settings delete secure lock_screen_lock_after_timeout 2>/dev/null || true
for k in lock_screen_show_notifications lock_screen_allow_private_notifications media_controls_lock_screen \
         lockscreen_show_wallet lockscreen_show_controls lock_screen_weather_enabled; do
    settings delete secure $k 2>/dev/null || true
done
settings delete secure fingerprint_keyguard_enabled 2>/dev/null || true
device_config delete privacy camera_mic_icons_enabled 2>/dev/null || true
device_config delete privacy location_indicators_enabled 2>/dev/null || true
# the overlays the shell made: Android's transient bars and SystemUI's privacy dot as they were
for ov in EnzProjection EnzClearTransientBars EnzNoPrivacyDot EnzClearPrivacyDot EnzClearPrivacyDotLocation; do
    cmd overlay fabricate --unregister com.android.shell:$ov 2>/dev/null \
        || cmd overlay disable --user 0 com.android.shell:$ov 2>/dev/null || true
done
# Calls: hand the Dialer role back to the stock Phone app (its call screen)
if [ "$(cmd role get-role-holders android.app.role.DIALER 2>/dev/null | tr -d '[:space:]')" = "dev.enzim.mobile" ]; then
    cmd role add-role-holder android.app.role.DIALER com.android.dialer 2>/dev/null || true
fi
# Links: the browser role back to the stock browser
if [ "$(cmd role get-role-holders android.app.role.BROWSER 2>/dev/null | tr -d '[:space:]')" = "dev.enzim.mobile" ]; then
    cmd role add-role-holder android.app.role.BROWSER org.lineageos.jelly 2>/dev/null || true
fi
# Texts: hand the SMS role back to the stock Messaging app (else incoming texts would be dropped)
if [ "$(cmd role get-role-holders android.app.role.SMS 2>/dev/null | tr -d '[:space:]')" = "dev.enzim.mobile" ]; then
    cmd role add-role-holder android.app.role.SMS com.android.messaging 2>/dev/null || true
fi
