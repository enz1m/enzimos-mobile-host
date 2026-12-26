package dev.enzim.mobile;

import android.app.Activity;
import android.app.AlertDialog;
import android.os.IBinder;
import android.view.WindowManager;
import android.widget.Button;
import java.io.File;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.util.concurrent.TimeUnit;
import org.json.JSONObject;

/** Private activities launched by system_server. Only the decision crosses into app_process. */
public abstract class SystemConsent extends Activity {
    private boolean answered;
    private AlertDialog dialog;

    void confirm(String title, String message, JSONObject request) {
        if (getSystemService(android.app.KeyguardManager.class).isKeyguardLocked()) { answer(null); return; }
        dialog = new AlertDialog.Builder(this).setTitle(title).setMessage(message)
                .setPositiveButton("Allow once", (d, w) -> answer(request))
                .setNegativeButton("Cancel", (d, w) -> answer(null))
                .setOnCancelListener(d -> answer(null)).create();
        dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        dialog.show();
        Button allow = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
        allow.setFilterTouchesWhenObscured(true);
        allow.setEnabled(false);
        allow.postDelayed(() -> allow.setEnabled(true), 800);
    }

    @Override protected void onDestroy() {
        if (dialog != null) dialog.dismiss();
        super.onDestroy();
    }

    @Override protected void onStop() {
        if (!isChangingConfigurations()) answer(null);
        super.onStop();
    }

    JSONObject denial() { return null; }
    void complete(boolean granted) {}

    final void answer(JSONObject grant) {
        if (answered) return;
        if (grant != null && getSystemService(android.app.KeyguardManager.class).isKeyguardLocked()) {
            answer(null);
            return;
        }
        answered = true;
        JSONObject request = grant == null ? denial() : grant;
        String apk = getPackageCodePath();
        new Thread(() -> {
            boolean ok = request != null && submit(apk, request);
            runOnUiThread(() -> {
                complete(grant != null && ok);
                finish();
            });
        }).start();
    }

    // No device names, network names or public keys in a command or log.
    static boolean submit(String apk, JSONObject request) {
        if (!apk.matches("[a-zA-Z0-9_./=~+-]+")) return false;
        String su = new File("/debug_ramdisk/su").exists() ? "/debug_ramdisk/su" : "su";
        try {
            Process p = new ProcessBuilder(su, "-c", "CLASSPATH=" + apk
                    + " exec app_process /system/bin dev.enzim.mobile.SystemConsent").start();
            try (DataOutputStream out = new DataOutputStream(p.getOutputStream())) {
                out.writeUTF(request.toString());
            }
            if (!p.waitFor(8, TimeUnit.SECONDS)) p.destroy();
            // A root wrapper can report success even when app_process crashed.
            else try (DataInputStream in = new DataInputStream(p.getInputStream())) {
                return p.exitValue() == 0 && in.read() == 1;
            }
        } catch (Exception ignored) {}
        android.util.Log.w("SystemConsent", "Could not submit decision");
        return false;
    }

    static Object service(String name, String iface) throws Exception {
        Object binder = Class.forName("android.os.ServiceManager").getMethod("getService", String.class)
                .invoke(null, name);
        if (binder == null) throw new IllegalStateException("Service unavailable");
        return Class.forName(iface + "$Stub").getMethod("asInterface", IBinder.class).invoke(null, binder);
    }

    /** The answer about a computer that wants to debug the phone. (Here, not in DebugConsent: this
     * runs outside the app, where that class cannot load.) */
    private static void debugging(JSONObject r) throws Exception {
        Object adb = service("adb", "android.debug.IAdbManager");
        Class<?> c = adb.getClass();
        boolean always = r.optBoolean("always");
        if (r.has("key")) {
            c.getMethod("allowDebugging", boolean.class, String.class).invoke(adb, always, r.getString("key"));
        } else if (r.has("bssid")) {
            try {
                c.getMethod("allowWirelessDebugging", boolean.class, String.class, String.class)
                        .invoke(adb, always, r.getString("bssid"), r.getString("ssid"));
            } catch (NoSuchMethodException older) {
                c.getMethod("allowWirelessDebugging", boolean.class, String.class).invoke(adb, always, r.getString("bssid"));
            }
        } else c.getMethod(r.getBoolean("wifi") ? "denyWirelessDebugging" : "denyDebugging").invoke(adb);
    }

    public static void main(String[] args) {
        try {
            JSONObject request = new JSONObject(new DataInputStream(System.in).readUTF());
            if (request.has("usb")) UsbConsent.grant(request);
            else debugging(request);
            System.out.write(1);
            System.out.flush();
        } catch (Exception | LinkageError unavailable) {
            // A detached device or unavailable service is a denial. Never log the request.
            android.util.Log.w("SystemConsent", "Decision failed: " + unavailable.getClass().getSimpleName());
            System.exit(1);
        }
        System.exit(0);
    }
}
