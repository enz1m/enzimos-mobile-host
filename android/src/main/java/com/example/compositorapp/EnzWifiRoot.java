package com.example.compositorapp;

import android.annotation.SuppressLint;
import android.os.Bundle;
import android.os.IBinder;

import java.lang.reflect.Method;
import java.util.List;

/**
 * A saved Wi-Fi network's MAC address privacy (Android Settings → Wi-Fi → network → Privacy), for
 * Settings → Wi-Fi in the shell: Android's own Settings app is hidden behind it. Runs as root through
 * `app_process` (like EnzPhoneRoot): root passes the Wi-Fi service's NETWORK_SETTINGS checks.
 *
 *   EnzWifiRoot mac <ssid hex>              → "mac <0-3>"  (0 device MAC, 1 persistent random,
 *                                              2 per-connection random, 3 automatic: Android decides)
 *   EnzWifiRoot setmac <ssid hex> <0|3>     → sets it and reconnects (a new MAC needs a new connection)
 *
 * Prints "ok" (after the answer, if any) or "err <message>". The SSID comes hex-encoded (any bytes
 * through a shell command line).
 */
@SuppressLint({"PrivateApi", "DiscouragedPrivateApi", "BlockedPrivateApi"})
public final class EnzWifiRoot {
    // AppOps resolves the package name "root" to uid 0
    private static final String PKG = "root";

    public static void main(String[] args) {
        try {
            if (args.length < 2) throw new IllegalArgumentException("usage");
            String ssid = "\"" + new String(hex(args[1]), "UTF-8") + "\"";
            Object wifi = wifiService();
            Object cfg = find(wifi, ssid);
            if (cfg == null) { System.out.println("err not a saved network"); return; }
            Class<?> wc = cfg.getClass();
            if (args[0].equals("mac")) {
                System.out.println("mac " + wc.getMethod("getMacRandomizationSetting").invoke(cfg));
            } else if (args[0].equals("setmac")) {
                int mode = Integer.parseInt(args[2]);
                if (mode != 0 && mode != 3) throw new IllegalArgumentException("mode 0 or 3");
                wc.getMethod("setMacRandomizationSetting", int.class).invoke(cfg, mode);
                int netId = (Integer) wc.getField("networkId").get(cfg);
                Object r = call(wifi, "addOrUpdateNetwork", cfg);
                if (r instanceof Integer && (Integer) r < 0) { System.out.println("err Android didn't save it"); return; }
                // the new MAC only takes effect on a new connection
                call(wifi, "disconnect");
                call(wifi, "enableNetwork", netId, true);
                call(wifi, "reconnect");
            } else {
                throw new IllegalArgumentException("unknown op " + args[0]);
            }
            System.out.println("ok");
        } catch (Throwable t) {
            Throwable c = t.getCause() != null ? t.getCause() : t;
            System.out.println("err " + c);
        } finally {
            System.out.flush();
            System.exit(0);
        }
    }

    private static Object wifiService() throws Exception {
        Class<?> sm = Class.forName("android.os.ServiceManager");
        IBinder b = (IBinder) sm.getMethod("getService", String.class).invoke(null, "wifi");
        return Class.forName("android.net.wifi.IWifiManager$Stub")
                .getMethod("asInterface", IBinder.class).invoke(null, b);
    }

    /** The saved network with this SSID (quoted), with its privileged fields */
    private static Object find(Object wifi, String ssid) throws Exception {
        Object slice = call(wifi, "getPrivilegedConfiguredNetworks");
        @SuppressWarnings("unchecked")
        List<Object> list = (List<Object>) slice.getClass().getMethod("getList").invoke(slice);
        for (Object c : list) {
            if (ssid.equals(c.getClass().getField("SSID").get(c))) return c;
        }
        return null;
    }

    /**
     * Call an IWifiManager method whatever this Android's signature: the given arguments first, then
     * the package name, attribution tag (null) and an extras Bundle with our attribution source, in the
     * order the method declares them
     */
    private static Object call(Object wifi, String name, Object... given) throws Exception {
        Method best = null;
        for (Method m : wifi.getClass().getMethods()) {
            if (m.getName().equals(name) && m.getParameterCount() >= given.length
                    && (best == null || m.getParameterCount() > best.getParameterCount())) best = m;
        }
        if (best == null) throw new NoSuchMethodException(name);
        Class<?>[] t = best.getParameterTypes();
        Object[] a = new Object[t.length];
        int g = 0;
        boolean pkgDone = false;
        for (int i = 0; i < t.length; i++) {
            if (g < given.length && matches(t[i], given[g])) {
                a[i] = given[g++];
            } else if (t[i] == String.class) {
                a[i] = pkgDone ? null : PKG;
                pkgDone = true;
            } else if (t[i] == Bundle.class) {
                a[i] = extras();
            } else if (t[i] == int.class) {
                a[i] = 0;
            } else if (t[i] == boolean.class) {
                a[i] = false;
            } else {
                a[i] = null;
            }
        }
        return best.invoke(wifi, a);
    }

    private static boolean matches(Class<?> type, Object v) {
        if (v == null) return !type.isPrimitive();
        if (type == int.class) return v instanceof Integer;
        if (type == boolean.class) return v instanceof Boolean;
        return type.isInstance(v);
    }

    /** WifiManager.EXTRA_PARAM_KEY_ATTRIBUTION_SOURCE: the Wi-Fi service checks the caller by it */
    private static Bundle extras() {
        Bundle b = new Bundle();
        try {
            Class<?> asb = Class.forName("android.content.AttributionSource$Builder");
            Object builder = asb.getConstructor(int.class).newInstance(0);
            asb.getMethod("setPackageName", String.class).invoke(builder, PKG);
            Object src = asb.getMethod("build").invoke(builder);
            b.putParcelable("EXTRA_PARAM_KEY_ATTRIBUTION_SOURCE", (android.os.Parcelable) src);
        } catch (Throwable ignored) {
            // (an Android without attribution sources doesn't look for it)
        }
        return b;
    }

    private static byte[] hex(String s) {
        byte[] out = new byte[s.length() / 2];
        for (int i = 0; i < out.length; i++) out[i] = (byte) Integer.parseInt(s.substring(2 * i, 2 * i + 2), 16);
        return out;
    }
}
