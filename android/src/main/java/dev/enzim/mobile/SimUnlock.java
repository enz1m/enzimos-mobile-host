package dev.enzim.mobile;

import android.os.IBinder;
import android.telephony.TelephonyManager;
import java.util.function.Consumer;

/** Runs in the status bar helper. A slot may have changed cards while the pad was open. */
final class SimUnlock {
    private final Consumer<String> emit;
    private String previous = "";
    private int pending = -1;
    private int skipped = -1;

    SimUnlock(Consumer<String> emit) {
        this.emit = emit;
    }

    private static Object service(String name, String iface) throws Exception {
        Object binder = Class.forName("android.os.ServiceManager").getMethod("getService", String.class).invoke(null, name);
        return Class.forName("com.android.internal.telephony." + iface + "$Stub")
                .getMethod("asInterface", IBinder.class).invoke(null, binder);
    }

    void watch() {
        try {
            Class.forName("android.os.SystemProperties").getMethod("addChangeCallback", Runnable.class)
                    .invoke(null, (Runnable) () -> scan(false));
        } catch (Exception ignored) {}
        scan(true);
    }

    private int subscription(int slot) throws Exception {
        Object subs = service("isub", "ISub");
        return (int) subs.getClass().getMethod("getSubId", int.class).invoke(subs, slot);
    }

    private int state(Object phone, int slot) throws Exception {
        return (int) phone.getClass().getMethod("getSimStateForSlotIndex", int.class).invoke(phone, slot);
    }

    private synchronized void scan(boolean force) {
        try {
            String states = (String) Class.forName("android.os.SystemProperties")
                    .getMethod("get", String.class).invoke(null, "gsm.sim.state");
            if (!force && previous.equals(states)) return;
            previous = states;
            String[] slots = states.split(",", -1);
            for (int i = 0; i < slots.length; i++) {
                if (!slots[i].equals("PIN_REQUIRED") && !slots[i].equals("PUK_REQUIRED")) continue;
                int mode = state(service("phone", "ITelephony"), i);
                int sub = subscription(i);
                if (sub < 0 || sub == skipped || (mode != TelephonyManager.SIM_STATE_PIN_REQUIRED
                        && mode != TelephonyManager.SIM_STATE_PUK_REQUIRED)) continue;
                pending = sub;
                emit.accept("sim " + i + " " + sub + " " + mode + " -1");
                return;
            }
            pending = -1;
            skipped = -1;
            emit.accept("simend");
        } catch (Exception e) {
            previous = "";
            System.err.println("SIM state unavailable: " + e.getClass().getSimpleName());
        }
    }

    synchronized void answer(String[] f) {
        if (f.length == 1) { scan(true); return; }
        try {
            int slot = Integer.parseInt(f[1]), sub = Integer.parseInt(f[2]);
            if (sub < 0 || sub != pending) return;
            if (f[3].equals("later")) { skipped = sub; scan(true); return; }
            Object phone = service("phone", "ITelephony");
            int mode = state(phone, slot);
            if (subscription(slot) != sub || mode != Integer.parseInt(f[3])) { scan(true); return; }
            int[] result;
            if (mode == TelephonyManager.SIM_STATE_PIN_REQUIRED && f.length == 5 && f[4].matches("[0-9]{4,8}")) {
                result = (int[]) phone.getClass().getMethod("supplyPinReportResultForSubscriber", int.class, String.class)
                        .invoke(phone, sub, f[4]);
            } else if (mode == TelephonyManager.SIM_STATE_PUK_REQUIRED && f.length == 6
                    && f[4].matches("[0-9]{8}") && f[5].matches("[0-9]{4,8}")) {
                result = (int[]) phone.getClass().getMethod("supplyPukReportResultForSubscriber", int.class, String.class, String.class)
                        .invoke(phone, sub, f[4], f[5]);
            } else return;
            if (result[0] == 0) { skipped = sub; scan(true); }
            else emit.accept("sim " + slot + " " + sub + " " + mode + " " + (result[0] == 1 ? result[1] : -2));
        } catch (Exception e) {
            emit.accept("simerror");
        }
    }
}
