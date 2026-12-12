package dev.enzim.mobile;

import android.annotation.SuppressLint;

import java.lang.reflect.Method;
import java.util.HashSet;
import java.util.Set;

/**
 * Desktop mode on a monitor the phone drives itself (DisplayPort over USB-C): Android keeps a newly
 * connected monitor switched off and asks on the phone whether to use it as a desktop or a mirror.
 * enzUI's desktop takes the monitor instead: this helper switches each connected external display
 * on as it comes, and sets its connection preference so Android doesn't ask for it again. The app
 * then puts its own full-screen window on it (CompositorActivity.MonitorPresentation).
 *
 * Runs as root through `app_process` (like VdHelper), kept running while desktop mode is on: root
 * passes DisplayManagerService's MANAGE_DISPLAYS checks. Ends when its stdin closes (the compositor
 * stopped it or went away). Prints one line per monitor it switched on: `on <displayId> <uniqueId>`.
 */
@SuppressLint({"PrivateApi", "DiscouragedPrivateApi"})
public final class EnzMonitorRoot {
    /** Display.TYPE_EXTERNAL (hidden) */
    static final int TYPE_EXTERNAL = 2;
    /** DisplayManager.EXTERNAL_DISPLAY_CONNECTION_PREFERENCE_ASK / _DESKTOP (hidden) */
    static final int PREF_ASK = 0;
    static final int PREF_DESKTOP = 1;

    public static void main(String[] args) throws Exception {
        Class<?> g = Class.forName("android.hardware.display.DisplayManagerGlobal");
        Object dm = g.getMethod("getInstance").invoke(null);
        Method ids = g.getMethod("getDisplayIds", boolean.class);
        Method info = g.getMethod("getDisplayInfo", int.class);
        Method enable = g.getMethod("enableConnectedDisplay", int.class);
        Method getPref = g.getMethod("getExternalDisplayConnectionPreference", String.class);
        Method setPref = g.getMethod("setExternalDisplayConnectionPreference", String.class, int.class);

        // the compositor closes our stdin to stop us (and it closes when the compositor dies)
        Thread watch = new Thread(() -> {
            try {
                while (System.in.read() >= 0) { }
            } catch (Exception ignored) { }
            System.exit(0);
        }, "stdin");
        watch.setDaemon(true);
        watch.start();

        Set<Integer> done = new HashSet<>();
        while (true) {
            try {
                Set<Integer> enabled = new HashSet<>();
                for (int id : (int[]) ids.invoke(dm, false)) enabled.add(id);
                Set<Integer> all = new HashSet<>();
                for (int id : (int[]) ids.invoke(dm, true)) {
                    all.add(id);
                    if (enabled.contains(id)) continue;
                    Object di = info.invoke(dm, id);
                    if (di == null || di.getClass().getField("type").getInt(di) != TYPE_EXTERNAL) continue;
                    String uid = (String) di.getClass().getField("uniqueId").get(di);
                    // (no question next time: Android switches this monitor on by itself)
                    if (uid != null && (int) getPref.invoke(dm, uid) == PREF_ASK) {
                        setPref.invoke(dm, uid, PREF_DESKTOP);
                    }
                    enable.invoke(dm, id);
                    if (done.add(id)) {
                        System.out.println("on " + id + " " + uid);
                        System.out.flush();
                    }
                }
                // (a monitor unplugged and plugged in again is reported again)
                done.retainAll(all);
            } catch (Throwable t) {
                System.err.println("monitor: " + t);
            }
            // Android's question comes as soon as a monitor connects: answered within a moment
            Thread.sleep(400);
        }
    }
}
