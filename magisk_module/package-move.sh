#!/system/bin/sh
# The Android app's move from its old package name (com.example.compositorapp) to dev.enzim.mobile.
#
#   package-move.sh stage     the old app's settings (alarms, reminders, scheduled texts, sounds,
#                             its own flags) copied aside, while it is still installed
#   package-move.sh restore   the old app removed (its copy in /data outlives its system copy), then
#                             the copied settings put into the new app, once (service.sh, at boot)
#   package-move.sh restore-ce  the settings kept in credential storage, after the first unlock
#
# An update stages before the restart that swaps the system copies (enzimos-update, the installer):
# Android deletes a package's data when its last copy goes. Accounts of type dev.enzim.dav stay: the
# new app is their authenticator too.
OLD=com.example.compositorapp
NEW=dev.enzim.mobile
STAGE=/data/adb/enzimos-package-move

stage() {
    pm path $OLD >/dev/null 2>&1 || return 0
    [ -e $STAGE/staged ] && return 0
    mkdir -p $STAGE/de $STAGE/ce && chmod 700 $STAGE
    [ -d /data/user_de/0/$OLD/shared_prefs ] && cp -a /data/user_de/0/$OLD/shared_prefs $STAGE/de/
    # (credential storage: readable once the phone was unlocked since it started)
    [ -d /data/user/0/$OLD/shared_prefs ] && cp -a /data/user/0/$OLD/shared_prefs $STAGE/ce/
    touch $STAGE/staged
    echo "package move: $OLD's settings staged"
}

# the staged settings of one storage (de / ce) into the new app's folder, once
put() {
    kind=$1 dir=$2 how=${3:--f}
    [ -e $STAGE/restored-$kind ] && return 0
    [ -d $STAGE/$kind/shared_prefs ] || { touch $STAGE/restored-$kind; return 0; }
    [ -d "$dir" ] || return 1
    uid=$(stat -c %u "$dir") || return 1
    mkdir -p "$dir/shared_prefs"
    cp $how $STAGE/$kind/shared_prefs/* "$dir/shared_prefs/" 2>/dev/null
    chown -R "$uid:$uid" "$dir/shared_prefs" && chmod 771 "$dir/shared_prefs"
    restorecon -R "$dir/shared_prefs" 2>/dev/null
    touch $STAGE/restored-$kind
    echo "package move: $kind settings restored into $NEW"
}

restore() {
    if pm path $OLD >/dev/null 2>&1; then
        stage
        pm uninstall $OLD >/dev/null 2>&1 && echo "package move: $OLD removed"
    fi
    [ -e $STAGE/staged ] || return 0
    pm path $NEW >/dev/null 2>&1 || return 0
    if [ ! -e $STAGE/restored-de ]; then
        # (the app reads its settings when it starts: stopped while they go in, then started again
        # with a new shell, as an update's restart does)
        am force-stop $NEW 2>/dev/null
        killall -9 enzimos-mobile 2>/dev/null
        put de /data/user_de/0/$NEW
        # its alarms, reminders and scheduled texts set again from the restored settings
        am broadcast -a android.intent.action.BOOT_COMPLETED -n $NEW/.EnzAlarmReceiver >/dev/null 2>&1
        am start -n $NEW/.CompositorActivity >/dev/null 2>&1
    fi
    done_check
}

# credential storage (Sounds' choices) once the phone is unlocked: the app keeps running, so only
# files it hasn't made itself go in
restore_ce() {
    [ -e $STAGE/staged ] && [ ! -e $STAGE/restored-ce ] || return 0
    pm path $NEW >/dev/null 2>&1 || return 0
    i=0
    while [ "$(getprop sys.user.0.ce_available)" != true ] && [ $i -lt 720 ]; do sleep 5; i=$((i + 1)); done
    [ "$(getprop sys.user.0.ce_available)" = true ] && put ce /data/user/0/$NEW -n
    done_check
}

done_check() {
    [ -e $STAGE/restored-de ] && [ -e $STAGE/restored-ce ] && rm -rf $STAGE && echo "package move: done"
    return 0
}

case "$1" in
    stage) stage ;;
    restore) restore ;;
    restore-ce) restore_ce ;;
    *) echo "usage: package-move.sh stage|restore|restore-ce" >&2; exit 2 ;;
esac
