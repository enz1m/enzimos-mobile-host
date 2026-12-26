package dev.enzim.mobile;

import android.app.KeyguardManager;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import org.json.JSONObject;

/**
 * A computer asks to debug this phone (Android's AdbDebuggingManager starts this instead of its own
 * dialog). The shell asks the user; a request that comes while the phone is locked waits and is
 * shown after unlocking. Nothing is ever allowed while locked, and no answer in time is a denial.
 */
public final class DebugConsent extends Service {
    private static final long WAIT_MS = 10 * 60 * 1000;
    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static final Object LOCK = new Object();
    private static final Runnable EXPIRE = () -> decide(EnzServices.ctx(), null, "deny");

    /** What the shell is told, and what goes to Android when allowed */
    private static JSONObject ask, grant;
    private static long last;

    @Override public IBinder onBind(Intent i) { return null; }

    @Override public int onStartCommand(Intent i, int flags, int startId) {
        if (i != null) request(i);
        stopSelf(startId);
        return START_NOT_STICKY;
    }

    private static void request(Intent i) {
        String key = i.getStringExtra("key"), fingerprint = i.getStringExtra("fingerprints");
        String ssid = i.getStringExtra("ssid"), bssid = i.getStringExtra("bssid");
        try {
            synchronized (LOCK) {
                JSONObject a = new JSONObject().put("type", "android_prompt").put("event", "adb").put("id", ++last);
                if (key != null && fingerprint != null && !fingerprint.isEmpty()) {
                    grant = new JSONObject().put("wifi", false).put("key", key);
                    ask = a.put("wifi", false).put("fingerprint", fingerprint).put("computer", computer(key));
                } else if (ssid != null && bssid != null) {
                    grant = new JSONObject().put("wifi", true).put("ssid", ssid).put("bssid", bssid);
                    ask = a.put("wifi", true).put("ssid", ssid).put("bssid", bssid);
                } else return;
            }
        } catch (Exception e) { return; }
        MAIN.removeCallbacks(EXPIRE);
        MAIN.postDelayed(EXPIRE, WAIT_MS);
        show();
    }

    /** The name a computer gives itself, after its key (only a hint: it can say anything) */
    static String computer(String key) {
        int space = key.trim().indexOf(' ');
        String name = space < 0 ? "" : key.trim().substring(space + 1).replaceAll("[^\\x21-\\x7e]", "");
        return name.length() > 48 ? name.substring(0, 48) : name;
    }

    /** Tell the shell about the waiting request (also after each unlock) */
    private static void show() {
        String line;
        synchronized (LOCK) { line = ask == null ? null : ask.toString(); }
        if (line != null) CompositorActivity.shellEvent(line);
    }

    /** From the shell: "show", or "&lt;id&gt; once|always|deny" */
    static void answer(Context c, String a) {
        if (a.equals("show")) { show(); return; }
        String[] f = a.split(" ");
        if (f.length != 2) return;
        try { decide(c, Long.valueOf(f[0]), f[1]); } catch (NumberFormatException ignored) {}
    }

    private static void decide(Context c, Long id, String verdict) {
        boolean allow = verdict.equals("once") || verdict.equals("always");
        JSONObject request;
        synchronized (LOCK) {
            // (an answer to an older question never counts for a newer one)
            if (ask == null || c == null || (id != null && id != ask.optLong("id"))) return;
            if (allow && c.getSystemService(KeyguardManager.class).isKeyguardLocked()) return;
            try {
                request = allow ? grant.put("always", verdict.equals("always"))
                        : new JSONObject().put("wifi", grant.getBoolean("wifi"));
            } catch (Exception e) { return; }
            ask = grant = null;
        }
        MAIN.removeCallbacks(EXPIRE);
        CompositorActivity.shellEvent("{\"type\":\"android_prompt\",\"event\":\"adbend\"}");
        String apk = c.getPackageCodePath();
        new Thread(() -> SystemConsent.submit(apk, request)).start();
    }
}
