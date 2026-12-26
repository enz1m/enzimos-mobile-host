//! Starting enzimos-mobile in the chroot (its supervisor), and the Wayland fd watcher that wakes the main loop

use super::*;

/// Watch Wayland display + listening socket fds and wake the main ALooper when readable.
/// After each wake the thread waits for the main loop's ack (sent after dispatch) so a
/// still-readable fd can never spin this thread.
pub(super) fn spawn_wayland_fd_watcher(
    fds: Vec<std::os::unix::io::RawFd>,
) -> crossbeam_channel::Sender<()> {
    let (ack_tx, ack_rx) = crossbeam_channel::bounded::<()>(1);
    std::thread::Builder::new()
        .name("wl-fd-watch".into())
        .spawn(move || loop {
            let mut pfds: Vec<libc::pollfd> = fds
                .iter()
                .map(|fd| libc::pollfd { fd: *fd, events: libc::POLLIN, revents: 0 })
                .collect();
            let r = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, 30_000) };
            if matches!(ack_rx.try_recv(), Err(crossbeam_channel::TryRecvError::Disconnected)) {
                break;
            }
            if r > 0 {
                // (not a waker of its own: this thread can outlive the loop, whose looper is then gone)
                crate::hardware_bridge::wake_main();
                // Wait until the main loop dispatched (or 50ms safety timeout)
                let _ = ack_rx.recv_timeout(Duration::from_millis(50));
            } else if r < 0 {
                std::thread::sleep(Duration::from_millis(5));
            }
        })
        .ok();
    ack_tx
}

/// Ensure Arch chroot is mounted and auto-launch `enzimos-mobile` in the background.
pub(super) fn auto_launch_phone_shell() {
    std::thread::Builder::new()
        .name("auto-launch-shell".into())
        .spawn(|| {
            // Brief delay so InitWindow sets the real screen size before shell connects
            std::thread::sleep(Duration::from_millis(800));
            let script = LAUNCH_SCRIPT;
            // (vfork spawn, not `Command`: a fork at the compositor's start, with its threads coming
            // up, could hang before exec, and the phone would come up without its shell)
            match crate::su::output(script) {
                Some(_) => log::info!("Auto-launch enzimos-mobile: supervisor started"),
                None => {
                    log::warn!("Failed to auto-launch enzimos-mobile");
                    // (no root: nothing else can write the boot log; Android's log has it)
                }
            }
        })
        .ok();
}

/// The root script that starts enzimos-mobile under its supervisor (the supervisor itself is a
/// single-quoted `sh -c '…'` inside it)
const LAUNCH_SCRIPT: &str = r#"
mnt=/data/local/tmp/chrootarch
# one launch at a time: two at once (the activity started twice together, as when SystemUI
# restarts) would each stop the old supervisor and start their own, and two shells would run side
# by side. (mkdir: Android's sh opens `exec` fds close-on-exec, so flock can't hold one; a lock left
# by a killed launch is taken over after 30 s)
lock=/data/local/tmp/enzimos-shell-launch.lock
i=0; until mkdir $lock 2>/dev/null; do [ $i -ge 150 ] && break; sleep 0.2; i=$((i + 1)); done
trap "rmdir $lock 2>/dev/null" EXIT
# (in the boot log too: logcat drops the app's early lines at boot)
echo "$(date '+%T') shell launch: asked by the app" >> /data/local/tmp/enzimos-boot.log
if [ ! -x "$mnt/usr/local/bin/enzimos-mobile" ]; then
  echo "$(date '+%T') shell launch: no enzimos-mobile installed" >> /data/local/tmp/enzimos-boot.log
  exit 0
fi
# (no /data remount: it can block indefinitely on f2fs and the chroot does not need dev/suid on /data)
# the app's shared dir (files/shared in device-protected storage, made by the app with its SELinux
# label: it is there before the first unlock after a reboot; not its cache dir,
# which Android empties when storage runs low: the compositor's sockets went with it)
shared=/data/user_de/0/dev.enzim.mobile/files/shared
mkdir -p $mnt/media/sdcard $mnt/var/cache $mnt/androidcache
# (made by the compositor before it starts the shell; Linux users write there too). Sticky: the
# apps run as an ordinary user (enzimos-app-launch), which must not remove or replace the compositor's
# sockets and FIFOs here (the bridge, Wayland, sound), only its own files
chmod 1777 $shared
# the Linux system's root a mount of its own, its mounts along (bubblewrap, the Flatpak apps' sandbox,
# needs one; mountpoint can't tell a self-bind on the same filesystem: mountinfo can)
awk -v m=$mnt '$5 == m {f = 1} END {exit !f}' /proc/self/mountinfo || /system/bin/mount -o rbind $mnt $mnt
# (setuid works in it: Android mounts /data nosuid; bubblewrap and D-Bus's activation helper need it)
/system/bin/mount -o remount,bind,suid $mnt 2>/dev/null || true
# /dev/fuse as on a Linux desktop: fusermount3 opens it as the user it mounts for (the document
# portal for Flatpak apps); SELinux still keeps Android's apps off it
chmod 666 /dev/fuse 2>/dev/null || true
mountpoint -q $mnt/dev || /system/bin/mount -o bind /dev $mnt/dev
mountpoint -q $mnt/proc || /system/bin/mount -t proc none $mnt/proc
mountpoint -q $mnt/sys || /system/bin/mount -t sysfs none $mnt/sys
mountpoint -q $mnt/dev/pts || /system/bin/mount -t devpts none $mnt/dev/pts
# POSIX shared memory (shm_open): Android's /dev has no /dev/shm; Hyprland's keymaps and dmabuf
# format tables live there (without it every client of a nested Hyprland got disconnected)
mkdir -p $mnt/dev/shm; grep -q " $mnt/dev/shm " /proc/mounts || /system/bin/mount -t tmpfs -o mode=1777,nosuid,nodev,size=256m tmpfs $mnt/dev/shm
mountpoint -q $mnt/media/sdcard || /system/bin/mount -o bind /sdcard $mnt/media/sdcard
mountpoint -q $mnt/var/cache || /system/bin/mount -t tmpfs none $mnt/var/cache
# (an older mount, of the cache dir or of the shared dir in credential storage, is moved over to
# the shared dir in device-protected storage)
while grep " $mnt/androidcache " /proc/self/mountinfo | cut -d" " -f4 | grep -qv "^/user_de/"; do
  /system/bin/umount -l $mnt/androidcache || break
done
mountpoint -q $mnt/androidcache || /system/bin/mount -o bind $shared $mnt/androidcache
# Processes that outlive the shell (the session and system buses, PulseAudio, the portals,
# enzimos-phoned) keep the mount namespace they started in. When /androidcache there isn't the shared
# dir (its package renamed: the old package's data deleted; or the bind gone), they see no
# compositor: no Wayland socket for apps started through the session bus (Store), no bridge, no
# sound. Stopped, they start again from this shell (buses, sound) or by D-Bus activation (portals,
# phoned). (The chroot's processes by their root, one of each mount namespace checked: reading
# every process's mount table took seconds)
stale=""
nsl=$(ls -l $(ls -l /proc/[0-9]*/root 2>/dev/null | awk -v m=$mnt '$NF == m {print $(NF-2)}' | sed 's#/root$#/ns/mnt#') 2>/dev/null | awk '{print $(NF-2), $NF}')
for p in $(echo "$nsl" | awk '!seen[$2]++ {print $1}' | cut -d/ -f3); do
  [ "$(grep " /androidcache " /proc/$p/mountinfo 2>/dev/null | tail -1 | cut -d" " -f4)" = "${shared#/data}" ] && continue
  [ -e /proc/$p ] || continue
  stale="$stale $(echo "$nsl" | awk -v n="$(readlink /proc/$p/ns/mnt)" '$2 == n {print $1}' | cut -d/ -f3 | tr '\n' ' ')"
done
if [ -n "$stale" ]; then
  # (their sockets left behind are replaced by whoever starts them again)
  kill -9 $stale 2>/dev/null
  echo "$(date '+%T') shell launch: stopped processes without the shared dir: $stale" >> /data/local/tmp/enzimos-boot.log
fi
# Android's time zone for the Linux side (at every start, so a change made in Android follows):
# without /etc/localtime every Linux app runs in UTC
tz=$(getprop persist.sys.timezone)
if [ -n "$tz" ] && [ -f "$mnt/usr/share/zoneinfo/$tz" ] && [ "$(readlink $mnt/etc/localtime)" != "/usr/share/zoneinfo/$tz" ]; then
  ln -sfn "/usr/share/zoneinfo/$tz" $mnt/etc/localtime
fi
# System D-Bus + Avahi for Files -> Network discovery (avahi-browse). Browsing only: the installer
# sets disable-publishing=yes, so the phone announces nothing. Started once, kept across shell
# restarts; checked by asking them (pgrep -f would match this very script)
if [ -x $mnt/usr/bin/avahi-daemon ]; then
  in_root="/system/bin/chroot $mnt /usr/bin/env -i PATH=/usr/bin:/usr/sbin"
  if ! $in_root /usr/bin/dbus-send --system --print-reply --dest=org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus.GetId >/dev/null 2>&1; then
    mkdir -p $mnt/run/dbus; rm -f $mnt/run/dbus/system_bus_socket $mnt/run/dbus/pid
    $in_root /usr/bin/dbus-daemon --system --fork --nopidfile >/dev/null 2>&1
  fi
  $in_root /usr/bin/avahi-daemon -c >/dev/null 2>&1 || $in_root /usr/bin/avahi-daemon -D >/dev/null 2>&1
fi
# Android's transient status bar (shown, empty, for a moment when a swipe from the top edge pulls
# our Control Center) is drawn see-through: a fabricated overlay makes its colour fully clear, so it
# isn't seen as a faded band over our top bar. It stays across reboots; SystemUI reads it when it
# starts, so it is restarted once when an overlay is new (below)
restart_sysui=""
# overlay <name> <target> <resource> <type> <value>: made and enabled where it isn't; SystemUI is
# restarted only for one that wasn't there at all (its file in /data/resource-cache): early at boot
# the overlay list can miss one that is there, which only needs enabling
overlay() {
  ov=com.android.shell:$1
  cmd overlay list $2 2>/dev/null | grep -q "\[x\] $ov" && return 0
  ls /data/resource-cache/com.android.shell-$1-*.frro >/dev/null 2>&1 || restart_sysui=1
  cmd overlay fabricate --target $2 --name $1 $3 $4 $5 >/dev/null 2>&1
  cmd overlay enable --user 0 $ov >/dev/null 2>&1
  echo "$(date '+%T') shell launch: overlay $1 on" >> /data/local/tmp/enzimos-boot.log
}
# Use the system dialogs again when the module leaves SystemUI installed.
consent_overlay() {
  if pm path com.android.systemui 2>/dev/null | grep -q "^package:"; then
    cmd overlay disable --user 0 com.android.shell:$1 >/dev/null 2>&1
  else
    overlay $1 android android:string/$2 string dev.enzim.mobile/.$3
  fi
}
consent_overlay EnzProjection config_mediaProjectionPermissionDialogComponent ProjectionConsent
overlay EnzClearTransientBars android android:color/system_bar_background_semi_transparent 0x1c 0x00000000
# Android's own lock screen (locked under the shell's) doesn't listen for fingerprints: its requests
# and the shell's (EnzFingerprintRoot) took the sensor from each other, and a finger on an
# under-display sensor reached a request already gone. The shell unlocks Android itself.
[ "$(settings get secure fingerprint_keyguard_enabled 2>/dev/null)" = 0 ] || \
  settings put secure fingerprint_keyguard_enabled 0 >/dev/null 2>&1
# SystemUI's privacy dot unseen: the shell shows its own camera / microphone / location indicators.
# DeviceConfig turns the dot off up to Android 16 (privacy.rs); Android 17 shows it for location
# whatever DeviceConfig says, so the dot is drawn fully clear. (Switching it off with
# config_enablePrivacyDot made SystemUI crash over and over whenever it started with a monitor on:
# that overlay goes where an earlier version left it.)
if cmd overlay list com.android.systemui 2>/dev/null | grep -q "com.android.shell:EnzNoPrivacyDot"; then
  cmd overlay fabricate --unregister com.android.shell:EnzNoPrivacyDot >/dev/null 2>&1 || \
    cmd overlay disable --user 0 com.android.shell:EnzNoPrivacyDot >/dev/null 2>&1
  echo "$(date '+%T') shell launch: overlay EnzNoPrivacyDot removed" >> /data/local/tmp/enzimos-boot.log
fi
overlay EnzClearPrivacyDot com.android.systemui com.android.systemui:color/privacy_chip_background 0x1c 0x00000000
overlay EnzClearPrivacyDotLocation com.android.systemui com.android.systemui:color/privacy_chip_location_only_background 0x1c 0x00000000
# (Android starts SystemUI again at once; the status bar's disable flags are kept by the system)
if [ -n "$restart_sysui" ]; then
  kill $(pidof com.android.systemui) 2>/dev/null
  echo "$(date '+%T') shell launch: SystemUI restarted for its overlays" >> /data/local/tmp/enzimos-boot.log
fi
# The GPU drivers were updated (enzimos-mobile-gpu leaves this mark): the driver is picked again, as
# the installer does, so a new or fixed driver reaches an installed phone. On Android's side: the
# selection reads SurfaceFlinger and starts the Venus server
if [ -f $mnt/opt/enzimos-mobile/gpu.reselect ] && [ -f $mnt/usr/local/lib/enzimos-mobile/gpu/select-driver.sh ]; then
  rm -f $mnt/opt/enzimos-mobile/gpu.reselect
  R=$mnt sh $mnt/usr/local/lib/enzimos-mobile/gpu/select-driver.sh >> /data/local/tmp/enzimos-boot.log 2>&1
  echo "$(date '+%T') shell launch: GPU driver picked again ($(grep ENZ_GPU_DRIVER $mnt/opt/enzimos-mobile/gpu.env))" >> /data/local/tmp/enzimos-boot.log
fi
# Supervisor: restart enzimos-mobile if it ever exits/crashes (5 s backoff on fast crashes)
pidf=/data/local/tmp/enzimos-shell-supervisor.pid
[ -f $pidf ] && kill -9 $(cat $pidf) 2>/dev/null
killall -9 enzimos-mobile 2>/dev/null
sleep 0.2
[ -s /data/local/tmp/enzimos-mobile.log ] && mv -f /data/local/tmp/enzimos-mobile.log /data/local/tmp/enzimos-mobile.prev.log
: > /data/local/tmp/enzimos-mobile.log
nohup sh -c '
echo $$ > /data/local/tmp/enzimos-shell-supervisor.pid
# the shell is the foreground UI: the top-app groups of Android (big cores, schedtune boost),
# inherited by the shell and the apps it starts. In the root groups the scheduler kept its UI
# thread on little cores at ~1.2 GHz: a Home bounce drew at ~47 fps instead of the 60 of the display.
for g in /dev/cpuset/top-app /dev/stune/top-app; do [ -w $g/cgroup.procs ] && echo $$ > $g/cgroup.procs; done
mnt=/data/local/tmp/chrootarch
log=/data/local/tmp/enzimos-mobile.log
while true; do
  # another launch started a supervisor of its own meanwhile (the app started twice in a row: a
  # deploy, boot and its watchdog): this one goes, or two shells would run side by side (one of
  # them still "locked", sending every app that opens back Home)
  [ "$(cat /data/local/tmp/enzimos-shell-supervisor.pid 2>/dev/null)" = "$$" ] || exit 0
  t0=$(date +%s)
  # the compositor makes its Wayland socket a moment after the app starts (first boot: after its
  # shared folder is made): the shell waits for it (up to 20 s) instead of failing and restarting
  i=0; while [ ! -S $mnt/androidcache/wayland-0 ] && [ $i -lt 40 ]; do sleep 0.5; i=$((i + 1)); done
  # the Vulkan driver the installer picked for this GPU (installer/gpu/select-driver.sh), else Turnip
  gpu=$(grep -E "^[A-Z_][A-Z0-9_]*=[^ ]*$" $mnt/opt/enzimos-mobile/gpu.env 2>/dev/null | tr "\n" " ")
  [ -n "$gpu" ] || gpu="VK_ICD_FILENAMES=/opt/turnip/usr/share/vulkan/icd.d/freedreno_icd.aarch64.json WGPU_BACKEND=vulkan MESA_VK_WSI_DEBUG=sw"
  # Venus (the Vulkan driver of Android itself, installer/gpu/venus-server.sh): its server first, also
  # where it is only the driver of apps that share GPU buffers (the browser: gpu-share.env)
  case " $gpu " in *" ENZ_GPU_DRIVER=venus "*|*" ENZ_GPU_SHARE_ENV="*) R=$mnt sh $mnt/opt/venus-server/venus-server.sh start >>$log 2>&1;; esac
  /system/bin/chroot $mnt /usr/bin/env -i \
    HOME=/root USER=root \
    PATH=/usr/local/sbin:/usr/local/bin:/usr/bin \
    XDG_RUNTIME_DIR=/tmp \
    WAYLAND_DISPLAY=/androidcache/wayland-0 \
    ICED_IMAGE_ATLAS_SIZE=512 \
    $gpu \
    /usr/local/bin/enzimos-mobile >>$log 2>&1 </dev/null
  echo "[supervisor] enzimos-mobile exited ($?)" >>$log
  if [ $(stat -c%s $log 2>/dev/null || echo 0) -gt 2097152 ]; then tail -c 262144 $log > $log.tmp; mv $log.tmp $log; fi
  if [ $(( $(date +%s) - t0 )) -lt 5 ]; then sleep 5; else sleep 1; fi
done
' >/dev/null 2>&1 </dev/null &
echo "$(date '+%T') shell launch: supervisor started" >> /data/local/tmp/enzimos-boot.log
"#;

#[cfg(test)]
mod tests {
    /// The supervisor is the script between `nohup sh -c '` and the next `'`: a quote inside it
    /// (an apostrophe in a comment) ends it early and no shell starts
    #[test]
    fn supervisor_script_has_no_single_quote() {
        let s = super::LAUNCH_SCRIPT;
        let start = s.find("nohup sh -c '").expect("supervisor") + "nohup sh -c '".len();
        let end = start + s[start..].find('\'').expect("end of the supervisor");
        assert!(s[end..].starts_with("' >/dev/null"), "the supervisor ends early: {}", &s[end - 80..end + 1]);
    }
}
