package dev.enzim.mobile;

import android.content.Context;
import android.net.wifi.SoftApConfiguration;
import android.net.wifi.WifiManager;
import android.util.Log;

import org.json.JSONObject;

import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * The Wi-Fi hotspot for Settings → Network & Internet → Hotspot (Android's tethering, which needs
 * TETHER_PRIVILEGED and OVERRIDE_WIFI_CONFIG: the app is privileged). System APIs reached by
 * reflection; any failure is reported, nothing else changes.
 *
 *   hotspot.state                     {on, ssid, passphrase, open}
 *   hotspot.set {on}                  start / stop sharing the mobile connection over Wi-Fi
 *   hotspot.config {ssid, passphrase} its name and password (WPA2; 8–63 characters)
 */
final class EnzHotspot {
    private static final String TAG = "EnzHotspot";
    private static final int TETHERING_WIFI = 0;

    private EnzHotspot() {}

    /** The hotspot's settings (a system API) */
    private static SoftApConfiguration softAp(WifiManager wm) throws Exception {
        return (SoftApConfiguration) WifiManager.class.getMethod("getSoftApConfiguration").invoke(wm);
    }

    static JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        WifiManager wm = c.getSystemService(WifiManager.class);
        if (wm == null) return EnzServices.fail("no Wi-Fi");
        switch (what) {
            case "state": {
                JSONObject o = EnzServices.ok();
                boolean on = false;
                try {
                    on = (boolean) WifiManager.class.getMethod("isWifiApEnabled").invoke(wm);
                } catch (Throwable t) {
                    Log.w(TAG, "isWifiApEnabled: " + t);
                }
                o.put("on", on);
                try {
                    SoftApConfiguration cfg = softAp(wm);
                    String ssid = cfg.getWifiSsid() != null ? cfg.getWifiSsid().toString() : "";
                    if (ssid.length() >= 2 && ssid.startsWith("\"") && ssid.endsWith("\"")) ssid = ssid.substring(1, ssid.length() - 1);
                    o.put("ssid", ssid);
                    o.put("passphrase", cfg.getPassphrase() == null ? "" : cfg.getPassphrase());
                    o.put("open", cfg.getSecurityType() == SoftApConfiguration.SECURITY_TYPE_OPEN);
                } catch (Throwable t) {
                    return EnzServices.fail("the hotspot's settings can't be read: " + t.getMessage());
                }
                return o;
            }
            case "set": {
                Object tm = c.getSystemService(Class.forName("android.net.TetheringManager"));
                if (tm == null) return EnzServices.fail("no tethering on this phone");
                if (!r.optBoolean("on")) {
                    tm.getClass().getMethod("stopTethering", int.class).invoke(tm, TETHERING_WIFI);
                    return EnzServices.ok();
                }
                Class<?> cbClass = Class.forName("android.net.TetheringManager$StartTetheringCallback");
                final String[] error = {null};
                final CountDownLatch done = new CountDownLatch(1);
                Object cb = Proxy.newProxyInstance(cbClass.getClassLoader(), new Class<?>[] {cbClass}, (proxy, m, args) -> {
                    if (m.getName().equals("onTetheringFailed")) error[0] = "Android refused (" + (args != null && args.length > 0 ? args[0] : "?") + ")";
                    if (m.getName().equals("onTetheringStarted") || m.getName().equals("onTetheringFailed")) done.countDown();
                    return null;
                });
                java.util.concurrent.Executor now = Runnable::run;
                // startTethering(TetheringRequest, Executor, StartTetheringCallback): the system API
                Class<?> reqClass = Class.forName("android.net.TetheringManager$TetheringRequest");
                Class<?> reqBuilder = Class.forName("android.net.TetheringManager$TetheringRequest$Builder");
                Object request = reqBuilder.getMethod("build").invoke(reqBuilder.getConstructor(int.class).newInstance(TETHERING_WIFI));
                Method start = tm.getClass().getMethod("startTethering", reqClass, java.util.concurrent.Executor.class, cbClass);
                start.invoke(tm, request, now, cb);
                done.await(10, TimeUnit.SECONDS);
                return error[0] == null ? EnzServices.ok() : EnzServices.fail(error[0]);
            }
            case "config": {
                String ssid = r.optString("ssid").trim();
                String pass = r.optString("passphrase");
                if (ssid.isEmpty() || ssid.length() > 32) return EnzServices.fail("a name of 1–32 characters");
                if (pass.length() < 8 || pass.length() > 63) return EnzServices.fail("a password of 8–63 characters");
                SoftApConfiguration old = softAp(wm);
                Class<?> b = Class.forName("android.net.wifi.SoftApConfiguration$Builder");
                Object builder = b.getConstructor(SoftApConfiguration.class).newInstance(old);
                b.getMethod("setSsid", String.class).invoke(builder, ssid);
                b.getMethod("setPassphrase", String.class, int.class).invoke(builder, pass, SoftApConfiguration.SECURITY_TYPE_WPA2_PSK);
                SoftApConfiguration next = (SoftApConfiguration) b.getMethod("build").invoke(builder);
                boolean ok = (boolean) WifiManager.class.getMethod("setSoftApConfiguration", SoftApConfiguration.class).invoke(wm, next);
                return ok ? handle(c, "state", r) : EnzServices.fail("Android didn't take it");
            }
            default:
                return EnzServices.fail("unknown hotspot op " + what);
        }
    }
}
