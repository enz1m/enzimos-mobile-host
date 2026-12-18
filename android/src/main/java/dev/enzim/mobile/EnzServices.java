package dev.enzim.mobile;

import android.content.Context;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Android side of the phone services layer (dev.enzim.Phone1, provided by enzimos-phoned in the
 * Linux chroot). One entry point for requests — {@link #svc(String)}, called from the
 * compositor bridge over JNI — and one way out for events — {@link #emit(JSONObject)}, relayed
 * to the "phone" topic. The bridge only passes JSON through; what Android needs to do lives in
 * the modules ({@link EnzLocation}, {@link EnzSensors}, {@link EnzCamera}, {@link EnzContactsEdit},
 * {@link EnzMms}, {@link EnzInCallService}).
 *
 * Request:  {"op": "location.start", ...arguments}
 * Reply:    {"ok": true, ...} or {"ok": false, "error": "..."}
 * Event:    {"type": "svc_event", "kind": "location" | "sensor" | "calls" | ..., ...}
 */
public final class EnzServices {
    private static final String TAG = "EnzServices";

    private static HandlerThread sThread;
    private static Handler sHandler;

    private EnzServices() {}

    /** The app context (the compositor activity is always alive while the bridge is) */
    static Context ctx() {
        CompositorActivity a = CompositorActivity.sInstance;
        return a == null ? null : a.getApplicationContext();
    }

    /** One background looper for Android callbacks (location, sensors, camera) */
    static synchronized Handler handler() {
        if (sHandler == null) {
            sThread = new HandlerThread("enz-services");
            sThread.start();
            sHandler = new Handler(sThread.getLooper());
        }
        return sHandler;
    }

    static JSONObject ok() {
        JSONObject o = new JSONObject();
        try {
            o.put("ok", true);
        } catch (Exception ignored) {
        }
        return o;
    }

    static JSONObject fail(String error) {
        JSONObject o = new JSONObject();
        try {
            o.put("ok", false);
            o.put("error", error == null ? "failed" : error);
        } catch (Exception ignored) {
        }
        return o;
    }

    /** An event for enzimos-phoned (one JSON line on the bridge's "phone" topic) */
    static void emit(JSONObject event) {
        try {
            event.put("type", "svc_event");
            CompositorActivity.serviceEvent(event.toString());
        } catch (Exception e) {
            Log.w(TAG, "emit: " + e);
        }
    }

    /** Can Android read this shared-cache file (one enzimos-phoned put there)? */
    /**
     * `media.scan {paths}`: files Linux created, changed, moved or deleted in the shared storage
     * (~/Pictures, ~/Downloads, … are bind mounts of it). MediaProvider doesn't index root's writes
     * through FUSE, so without this they'd be missing from the Gallery and Android's file pickers
     * (and deleted ones would linger). A scan of a missing path removes its entry.
     */
    private static JSONObject scanMedia(Context c, JSONObject r) throws Exception {
        JSONArray a = r.optJSONArray("paths");
        java.util.List<String> paths = new java.util.ArrayList<>();
        if (a != null) for (int i = 0; i < a.length() && paths.size() < 500; i++) {
            String p = a.optString(i);
            // shared storage only, never app-private data
            if (p.startsWith("/storage/emulated/0/") && !p.contains("/../")
                    && !p.startsWith("/storage/emulated/0/Android/")) {
                paths.add(p);
            }
        }
        if (!paths.isEmpty()) {
            android.media.MediaScannerConnection.scanFile(c, paths.toArray(new String[0]), null, null);
        }
        JSONObject o = ok();
        o.put("scanned", paths.size());
        return o;
    }

    private static JSONObject checkFile(Context c, String rel) throws Exception {
        if (rel.contains("..")) return fail("bad path");
        java.io.File f = new java.io.File(EnzShared.dir(c), rel);
        JSONObject o = ok();
        o.put("exists", f.exists());
        o.put("readable", f.canRead());
        o.put("size", f.length());
        return o;
    }

    /**
     * `system.logs`: what a bug report needs from Android's side, as root, into the shared
     * folder's logs/ (the shell adds its own and packs them): the shell's logs, the boot log,
     * logcat, versions. Logs can hold personal details: the person reads them before sharing.
     */
    private static JSONObject collectLogs(Context c) throws Exception {
        java.io.File dir = new java.io.File(EnzShared.dir(c), "logs");
        String d = dir.getPath();
        String cmd = "rm -rf " + d + " && mkdir -p " + d
                + " && cp /data/local/tmp/enzimos-mobile.log " + d + "/ 2>/dev/null; cp /data/local/tmp/enzimos-mobile.prev.log " + d + "/ 2>/dev/null;"
                + " cp /data/local/tmp/enzimos-boot.log " + d + "/ 2>/dev/null;"
                + " logcat -d -t 5000 -b main,system,crash > " + d + "/logcat.txt 2>&1;"
                + " { echo android: $(getprop ro.build.version.release) $(getprop ro.lineage.version); echo device: $(getprop ro.product.model);"
                + " echo kernel: $(uname -r); echo selinux: $(getenforce); grep -E '^(version|versionCode)=' /data/adb/modules/enzimos-mobile/module.prop; df -h /data; } > " + d + "/android.txt 2>&1;"
                + " chmod -R a+rX " + d;
        String[] res = EnzApps.root(cmd, 30);
        JSONObject o = ok();
        o.put("dir", "logs");
        if (!dir.isDirectory()) return fail("couldn't collect Android's logs: " + res[1]);
        return o;
    }

    /**
     * `notif.policy {senders, repeat}`: who reaches the phone while Do Not Disturb (a Focus mode)
     * is on: calls and texts from anyone (0), contacts (1), favourites (2) or nobody (-1), repeat
     * callers; alarms always. The app has notification access, which includes this.
     */
    private static JSONObject dndPolicy(Context c, JSONObject r) {
        android.app.NotificationManager nm = c.getSystemService(android.app.NotificationManager.class);
        if (nm == null || !nm.isNotificationPolicyAccessGranted()) return fail("no Do Not Disturb access");
        int senders = r.optInt("senders", 2);
        // (alarms and media always: Focus is about people and apps)
        int cats = android.app.NotificationManager.Policy.PRIORITY_CATEGORY_ALARMS
                | android.app.NotificationManager.Policy.PRIORITY_CATEGORY_MEDIA;
        if (senders >= 0) {
            cats |= android.app.NotificationManager.Policy.PRIORITY_CATEGORY_CALLS
                    | android.app.NotificationManager.Policy.PRIORITY_CATEGORY_MESSAGES
                    | android.app.NotificationManager.Policy.PRIORITY_CATEGORY_CONVERSATIONS;
        }
        if (r.optBoolean("repeat", true)) cats |= android.app.NotificationManager.Policy.PRIORITY_CATEGORY_REPEAT_CALLERS;
        int who = senders < 0 ? 0 : senders;
        android.app.NotificationManager.Policy old = nm.getNotificationPolicy();
        int effects = old != null ? old.suppressedVisualEffects : 0;
        int conversations = senders < 0 ? android.app.NotificationManager.Policy.CONVERSATION_SENDERS_NONE
                : android.app.NotificationManager.Policy.CONVERSATION_SENDERS_IMPORTANT;
        nm.setNotificationPolicy(new android.app.NotificationManager.Policy(cats, who, who, effects, conversations));
        return ok();
    }

    /** Called from the bridge (JNI). Never throws. */
    public static String svc(String requestJson) {
        try {
            JSONObject r = new JSONObject(requestJson);
            String op = r.optString("op");
            Context c = ctx();
            if (c == null) return fail("phone side not ready").toString();
            int dot = op.indexOf('.');
            String area = dot < 0 ? op : op.substring(0, dot);
            String what = dot < 0 ? "" : op.substring(dot + 1);
            JSONObject out;
            switch (area) {
                case "location":
                    out = EnzLocation.handle(c, what, r);
                    break;
                case "sensors":
                    out = EnzSensors.handle(c, what, r);
                    break;
                case "camera":
                    out = what.startsWith("stream_") || what.startsWith("record_") || what.equals("controls") || what.equals("set")
                            ? EnzCameraStream.handle(c, what, r) : EnzCamera.handle(c, what, r);
                    break;
                case "contacts":
                    out = EnzContactsEdit.handle(c, what, r);
                    break;
                case "mms":
                    out = EnzMms.handle(c, what, r);
                    break;
                case "calls":
                    out = "app_callback".equals(what)
                            ? EnzCallLog.callback(c, r.optString("package"), r.optString("number"), r.optString("name"))
                            : what.startsWith("screen_") || what.startsWith("record_") ? EnzCallScreen.handle(c, what, r)
                            : EnzInCallService.handle(what, r);
                    break;
                case "mic":
                    out = EnzMic.handle(c, what, r);
                    break;
                case "files":
                    out = checkFile(c, r.optString("file"));
                    break;
                case "media":
                    out = scanMedia(c, r);
                    break;
                case "hotspot":
                    out = EnzHotspot.handle(c, what, r);
                    break;
                case "nearby":
                    out = EnzNearby.handle(c, what, r);
                    break;
                case "dav":
                    out = EnzDav.handle(c, what, r);
                    break;
                case "calendar":
                    out = EnzCalendar.handle(c, what, r);
                    break;
                case "smslater":
                    out = EnzSmsLater.handle(c, what, r);
                    break;
                case "reminder":
                    out = EnzReminders.handle(c, what, r);
                    break;
                case "battery":
                    out = EnzBattery.handle(c, what, r);
                    break;
                case "system":
                    out = "logs".equals(what) ? collectLogs(c) : fail("unknown system op " + what);
                    break;
                case "alarm":
                    out = EnzAlarms.handle(c, what, r);
                    break;
                case "sound":
                    out = EnzSounds.handle(c, what, r);
                    break;
                case "apps":
                    out = EnzApps.handle(c, what, r);
                    break;
                case "links":
                    out = EnzLinks.handle(c, what, r);
                    break;
                case "share":
                    out = EnzShare.handle(c, what, r);
                    break;
                case "notif":
                    out = "policy".equals(what) ? dndPolicy(c, r)
                            : "open".equals(what)
                            ? EnzNotificationListener.openKey(c, r.optString("key"), r.optInt("display", -1))
                            : "action".equals(what)
                            ? EnzNotificationListener.actionKey(c, r.optString("key"), r.optInt("index", -1), r.optString("text", null))
                            : fail("unknown notif op " + what);
                    break;
                default:
                    out = fail("unknown op " + op);
            }
            return out.toString();
        } catch (Throwable t) {
            Log.w(TAG, "svc: " + t);
            return fail(t.toString()).toString();
        }
    }
}
