# Magisk's install script. The module from before the enzimos names (enzui-mobile-os) stops at the
# next boot: this one replaces it (its uninstall script, which gives Android's own apps back, never runs)
OLD=/data/adb/modules/enzui-mobile-os
if [ -d "$OLD" ]; then
  rm -f "$OLD/uninstall.sh" "$OLD/service.sh" "$OLD/post-fs-data.sh"
  touch "$OLD/disable" "$OLD/remove"
fi
