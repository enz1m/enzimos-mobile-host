package dev.enzim.mobile;

import android.annotation.SuppressLint;

import java.lang.reflect.Method;
import java.util.HashSet;
import java.util.Set;

/**
 * Desktop mode on a monitor the phone drives itself (DisplayPort over USB-C): Android keeps a newly
 * connected monitor switched off and asks on the phone whether to use it as a desktop or a mirror.
 * enzimOS's desktop takes the monitor instead: this switches the connected external displays on and
 * sets their connection preference, so Android switches them on by itself from then on and never
 * asks. The app then puts its own full-screen window there (EnzMonitor.MonitorPresentation).
 *
 * One-shot, run as root through `app_process` (like VdHelper) when desktop.rs sees a DisplayPort
 * connector become connected: root passes DisplayManagerService's MANAGE_DISPLAYS checks. The
 * monitor reaches DisplayManager a moment after the connector, so it waits for one (up to 5 s).
 * Prints `on <displayId> <uniqueId>` for each display it switched on.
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

        long until = System.currentTimeMillis() + 5000;
        while (System.currentTimeMillis() < until) {
            Set<Integer> enabled = new HashSet<>();
            for (int id : (int[]) ids.invoke(dm, false)) enabled.add(id);
            boolean seen = false;
            for (int id : (int[]) ids.invoke(dm, true)) {
                Object di = info.invoke(dm, id);
                if (di == null || di.getClass().getField("type").getInt(di) != TYPE_EXTERNAL) continue;
                seen = true;
                String uid = (String) di.getClass().getField("uniqueId").get(di);
                // (no question next time: Android switches this monitor on by itself)
                if (uid != null && (int) getPref.invoke(dm, uid) == PREF_ASK) {
                    setPref.invoke(dm, uid, PREF_DESKTOP);
                }
                if (!enabled.contains(id)) {
                    enable.invoke(dm, id);
                    System.out.println("on " + id + " " + uid);
                }
            }
            if (seen) return;
            Thread.sleep(200);
        }
        System.out.println("no monitor");
    }
}
