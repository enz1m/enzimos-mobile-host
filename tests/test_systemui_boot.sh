#!/bin/bash
# The generated scripts call the mock functions below.
# shellcheck disable=SC1091,SC2329
# Exercise the real early boot hook against a private module and a fake system partition.
set -eu
cd "$(dirname "$0")/.."
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
mod=$root/module
mkdir -p "$mod" "$root/data/adb" "$root/data/local/tmp" "$root/system_ext/priv-app/SystemUI"
touch "$root/system_ext/priv-app/SystemUI/SystemUI.apk"
sed -e "s|/data/|$root/data/|g" \
    -e "s|for real in .*; do|for real in /system_ext/priv-app/SystemUI; do|" \
    -e "s|\[ -f \"\$real/|[ -f \"$root\$real/|" \
    -e "s|^MODDIR=.*|MODDIR=$mod|" \
    magisk_module/post-fs-data.sh > "$mod/post-fs-data.sh"
boot() {
    ( getprop() { echo "$test_sdk"; }; . "$mod/post-fs-data.sh" )
}
mask=$mod/system/system_ext/priv-app/SystemUI/.replace
overlay=$mod/system/product/overlay/EnzFramework.apk
pending=$root/data/adb/enzimos-systemui-pending
kept() { [[ ! -e $mask && ! -e $overlay ]]; }
test_sdk=37
boot
kept
for apk in etc/EnzFramework.apk app/EnzKeyguard/EnzKeyguard.apk priv-app/CompositorApp/CompositorApp.apk; do
    mkdir -p "$mod/system/${apk%/*}"
    echo apk > "$mod/system/$apk"
done
boot
[[ -e $mask && -s $overlay && -e $pending ]]
boot
kept
grep -q 'fallback: previous' "$root/data/local/tmp/enzimos-boot.log"
boot
kept
rm "$pending"
boot
[[ -e $mask && -e $pending ]]
rm "$pending"
for test_sdk in 35 36 38 ''; do
    boot
    kept
    [[ ! -e $pending ]]
done
test_sdk=37
touch "$root/data/adb/enzimos-systemui-on"
boot
kept
echo "SystemUI boot tests passed"

# A fresh UID can lack the runtime defaults required to create KeyguardService.
# Exercise the repair block with PackageManager responses, including an explicit denial.
sed -n '/^if .*\.restore-systemui/,/^fi$/p' magisk_module/service.sh | sed "s@/data/adb/@$root/data/adb/@g" > "$root/repair"
export MODDIR=$mod
pm() {
    case "$1" in
        path) echo "package:$apk_path" ;;
        grant) echo "$*" >> "$root/grants" ;;
    esac
}
dumpsys() {
    echo '    User 0: installed=true'
    echo '      android.permission.BLUETOOTH_CONNECT: granted=false, flags=[ USER_SENSITIVE_WHEN_GRANTED]'
    echo "      android.permission.READ_CONTACTS: granted=false, flags=[ $decision]"
}
apk_path=/data/app/other/base.apk
decision=USER_SET
. "$root/repair"
[[ ! -e $root/grants && -e $mod/.restore-systemui ]]
apk_path=/system_ext/priv-app/SystemUI/SystemUI.apk
. "$root/repair"
[[ $(cat "$root/grants") = 'grant --user 0 com.android.systemui android.permission.BLUETOOTH_CONNECT' ]]
[[ ! -e $mod/.restore-systemui ]]
touch "$mod/.restore-systemui"
decision=USER_SENSITIVE_WHEN_GRANTED
. "$root/repair"
[[ $(wc -l < "$root/grants") = 3 ]]
echo "SystemUI permission recovery tests passed"
