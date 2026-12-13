package dev.enzim.mobile;

import android.content.Intent;
import android.os.Bundle;
import org.json.JSONObject;

public final class DebugConsent extends SystemConsent {
    private JSONObject deny;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (getSystemService(android.app.KeyguardManager.class).isKeyguardLocked()) { finish(); return; }
        Intent i = getIntent();
        String key = i.getStringExtra("key"), fingerprint = i.getStringExtra("fingerprints");
        String ssid = i.getStringExtra("ssid"), bssid = i.getStringExtra("bssid");
        try {
            if (key != null && fingerprint != null && !fingerprint.isEmpty()) {
                deny = new JSONObject().put("wifi", false);
                confirm("Allow USB debugging?", "This computer will be able to control your phone and access its data.\n\nKey fingerprint\n" + fingerprint,
                        new JSONObject().put("wifi", false).put("key", key));
            } else if (ssid != null && bssid != null) {
                deny = new JSONObject().put("wifi", true);
                confirm("Allow wireless debugging?", "Allow paired computers to debug this phone on this network?\n\n"
                        + ssid + "\n" + bssid, new JSONObject().put("wifi", true).put("ssid", ssid).put("bssid", bssid));
            } else finish();
        } catch (Exception e) { finish(); }
    }

    @Override JSONObject denial() { return deny; }

    static void respond(JSONObject r) throws Exception {
        Object adb = service("adb", "android.debug.IAdbManager");
        Class<?> c = adb.getClass();
        if (r.has("key")) {
            c.getMethod("allowDebugging", boolean.class, String.class).invoke(adb, false, r.getString("key"));
        } else if (r.has("bssid")) {
            try {
                c.getMethod("allowWirelessDebugging", boolean.class, String.class, String.class)
                        .invoke(adb, false, r.getString("bssid"), r.getString("ssid"));
            } catch (NoSuchMethodException older) {
                c.getMethod("allowWirelessDebugging", boolean.class, String.class).invoke(adb, false, r.getString("bssid"));
            }
        } else c.getMethod(r.getBoolean("wifi") ? "denyWirelessDebugging" : "denyDebugging").invoke(adb);
    }
}
