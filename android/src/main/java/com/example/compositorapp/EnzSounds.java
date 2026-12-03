package com.example.compositorapp;

import android.content.Context;
import android.database.Cursor;
import android.media.AudioAttributes;
import android.media.Ringtone;
import android.media.RingtoneManager;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Phone sounds for enzUI's Settings → Sound (services ops `sound.*`): Android's own defaults, so
 * the sounds Android plays (the call ringtone through Telecom, notification sounds) and the
 * alarms enzUI rings (EnzAlarms reads the default alarm sound) all follow them.
 *
 *  - list {kind}: the sounds of a kind (ringtone | notification | alarm) + the current one
 *  - set {kind, uri}: make it the default ("" = None, silent)
 *  - preview {kind, uri}: play a few seconds of it (on that kind's stream); stop: end it
 *  - get: {vibrate_calls} (the bridge writes `vibrate_calls {on}` with root, then asks `get`)
 *  - system_get: {charging, lock, touch, dialpad}: Android's own system sounds, each on or off
 *  - system_set {key, on}
 *  - notify: the notification sound for a Linux app's notification (as Android plays one for its
 *    apps): the default notification sound on the notification stream, or a buzz in vibrate mode,
 *    nothing in silent mode or Do Not Disturb
 *
 * enzUI's own sound set (the Magisk module's product media: Ripple, Daybreak, Sunrise …) becomes
 * the default once per phone (applyDefaults), and Android's system sounds (charging, screen lock,
 * touch, dial pad) go off: replaced by enzUI's, or silent, as on enzUI's design. A sound the user
 * picked is kept.
 */
final class EnzSounds {
    private static final String TAG = "EnzSounds";
    private static Ringtone sPreview;
    private static final Handler MAIN = new Handler(Looper.getMainLooper());

    private EnzSounds() {}

    private static int type(String kind) {
        switch (kind) {
            case "ringtone": return RingtoneManager.TYPE_RINGTONE;
            case "notification": return RingtoneManager.TYPE_NOTIFICATION;
            case "alarm": return RingtoneManager.TYPE_ALARM;
            default: return -1;
        }
    }

    /** A sound's identity without the title / canonical query Android appends */
    private static String bare(Uri u) {
        if (u == null) return "";
        return u.buildUpon().clearQuery().build().toString();
    }

    static JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        switch (what) {
            case "list": return list(c, r.optString("kind"));
            case "set": return set(c, r.optString("kind"), r.optString("uri"));
            case "preview": return preview(c, r.optString("kind"), r.optString("uri"));
            case "stop": stopPreview(); return EnzServices.ok();
            case "system_get": return systemGet(c);
            case "system_set": return systemSet(c, r.optString("key"), r.optBoolean("on"));
            case "notify": notifySound(c); return EnzServices.ok();
            case "get": {
                JSONObject o = EnzServices.ok();
                o.put("vibrate_calls", vibrateCalls(c));
                return o;
            }

            default: return EnzServices.fail("unknown sound op " + what);
        }
    }

    private static JSONObject list(Context c, String kind) throws Exception {
        int t = type(kind);
        if (t < 0) return EnzServices.fail("unknown kind " + kind);
        RingtoneManager rm = new RingtoneManager(c);
        rm.setType(t);
        JSONArray items = new JSONArray();
        Cursor cur = rm.getCursor();
        if (cur != null) {
            while (cur.moveToNext() && items.length() < 300) {
                JSONObject o = new JSONObject();
                o.put("title", cur.getString(RingtoneManager.TITLE_COLUMN_INDEX));
                o.put("uri", bare(rm.getRingtoneUri(cur.getPosition())));
                items.put(o);
            }
        }
        Uri cur0 = RingtoneManager.getActualDefaultRingtoneUri(c, t);
        JSONObject out = EnzServices.ok();
        out.put("items", items);
        out.put("current", bare(cur0));
        String title = "None";
        if (cur0 != null) {
            Ringtone rt = RingtoneManager.getRingtone(c, cur0);
            if (rt != null) title = rt.getTitle(c);
        }
        out.put("current_title", title);
        return out;
    }

    /** WRITE_SETTINGS (the bridge grants it with root before forwarding `sound.set`) */
    private static boolean ensureWrite(Context c) {
        return Settings.System.canWrite(c);
    }

    private static JSONObject set(Context c, String kind, String uri) throws Exception {
        int t = type(kind);
        if (t < 0) return EnzServices.fail("unknown kind " + kind);
        if (!ensureWrite(c)) return EnzServices.fail("can't change system sounds (WRITE_SETTINGS)");
        Uri u = uri == null || uri.isEmpty() ? null : Uri.parse(uri);
        RingtoneManager.setActualDefaultRingtoneUri(c, t, u);
        return list(c, kind);
    }

    private static JSONObject preview(Context c, String kind, String uri) {
        int t = type(kind);
        MAIN.post(() -> {
            stopPreview();
            if (uri == null || uri.isEmpty()) return;
            try {
                Ringtone rt = RingtoneManager.getRingtone(c, Uri.parse(uri));
                if (rt == null) return;
                int usage = t == RingtoneManager.TYPE_ALARM ? AudioAttributes.USAGE_ALARM
                        : t == RingtoneManager.TYPE_NOTIFICATION ? AudioAttributes.USAGE_NOTIFICATION
                        : AudioAttributes.USAGE_NOTIFICATION_RINGTONE;
                rt.setAudioAttributes(new AudioAttributes.Builder()
                        .setUsage(usage)
                        .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                        .build());
                rt.play();
                sPreview = rt;
                // a taste of it, like Android's picker (a ringtone would loop)
                MAIN.postDelayed(EnzSounds::stopPreview, 4000);
            } catch (Exception e) {
                Log.w(TAG, "preview: " + e);
            }
        });
        return EnzServices.ok();
    }

    private static void stopPreview() {
        MAIN.removeCallbacksAndMessages(null);
        if (sPreview != null) {
            try { sPreview.stop(); } catch (Exception ignored) {}
            sPreview = null;
        }
    }

    private static boolean vibrateCalls(Context c) {
        android.content.ContentResolver cr = c.getContentResolver();
        // Android 13+: ring vibration intensity (0 = off); the older switch otherwise
        int intensity = Settings.System.getInt(cr, "ring_vibration_intensity", -1);
        if (intensity >= 0) return intensity != 0;
        return Settings.System.getInt(cr, "vibrate_when_ringing", 1) != 0;
    }


    // ── Android's system sounds: (key, settings namespace, name) ──
    private static final String[][] SYSTEM = {
            {"charging", "secure", "charging_sounds_enabled"},
            {"lock", "system", "lockscreen_sounds_enabled"},
            {"touch", "system", "sound_effects_enabled"},
            {"dialpad", "system", "dtmf_tone"},
    };

    private static String settingsGet(Context c, String ns, String name) {
        android.content.ContentResolver cr = c.getContentResolver();
        switch (ns) {
            case "secure": return Settings.Secure.getString(cr, name);
            case "global": return Settings.Global.getString(cr, name);
            default: return Settings.System.getString(cr, name);
        }
    }

    private static JSONObject systemGet(Context c) throws Exception {
        JSONObject o = EnzServices.ok();
        for (String[] s : SYSTEM) {
            o.put(s[0], !"0".equals(settingsGet(c, s[1], s[2])));
        }
        return o;
    }

    private static JSONObject systemSet(Context c, String key, boolean on) throws Exception {
        for (String[] s : SYSTEM) {
            if (s[0].equals(key)) {
                EnzApps.root("settings put " + s[1] + " " + s[2] + " " + (on ? 1 : 0), 10);
                if (key.equals("touch")) {
                    // (the touch sounds' audio effects load or unload with it)
                    try {
                        android.media.AudioManager am = c.getSystemService(android.media.AudioManager.class);
                        if (on) am.loadSoundEffects(); else am.unloadSoundEffects();
                    } catch (Exception ignored) {}
                }
                return systemGet(c);
            }
        }
        return EnzServices.fail("unknown system sound " + key);
    }

    private static long sLastNotify;

    /** A Linux app's notification: the notification sound, as Android does for its own apps */
    static void notifySound(Context c) {
        long now = android.os.SystemClock.elapsedRealtime();
        // (a burst of notifications sounds once)
        if (now - sLastNotify < 2500) return;
        sLastNotify = now;
        android.app.NotificationManager nm = c.getSystemService(android.app.NotificationManager.class);
        if (nm.getCurrentInterruptionFilter() > android.app.NotificationManager.INTERRUPTION_FILTER_ALL) return;
        android.media.AudioManager am = c.getSystemService(android.media.AudioManager.class);
        int mode = am.getRingerMode();
        if (mode == android.media.AudioManager.RINGER_MODE_SILENT) return;
        if (mode == android.media.AudioManager.RINGER_MODE_VIBRATE) {
            try {
                android.os.Vibrator v = c.getSystemService(android.os.Vibrator.class);
                v.vibrate(android.os.VibrationEffect.createWaveform(new long[] {0, 120, 90, 120}, -1),
                        new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_NOTIFICATION).build());
            } catch (Exception e) {
                Log.w(TAG, "vibrate: " + e);
            }
            return;
        }
        MAIN.post(() -> {
            try {
                Uri u = RingtoneManager.getActualDefaultRingtoneUri(c, RingtoneManager.TYPE_NOTIFICATION);
                if (u == null) return;
                Ringtone rt = RingtoneManager.getRingtone(c, u);
                if (rt == null) return;
                rt.setAudioAttributes(new AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_NOTIFICATION)
                        .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                        .build());
                rt.play();
            } catch (Exception e) {
                Log.w(TAG, "notify: " + e);
            }
        });
    }

    // ── enzUI's sound set as the defaults, once per phone ──
    private static final String PREFS = "enz_sounds";
    private static final String DONE = "defaults_v4";
    /** (ringtone type, file name in the module's product media) */
    private static final Object[][] DEFAULTS = {
            {RingtoneManager.TYPE_NOTIFICATION, "notifications/EnzRipple.ogg"},
            {RingtoneManager.TYPE_RINGTONE, "ringtones/EnzDaybreak.ogg"},
            {RingtoneManager.TYPE_ALARM, "alarms/EnzSunrise.ogg"},
    };
    private static final String MEDIA = "/product/media/audio/";

    /** At start (off the UI thread): enzUI's sounds the defaults and Android's system sounds off, once */
    static void applyDefaults(Context c) {
        new Thread(() -> {
            try {
                android.content.SharedPreferences sp = c.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
                if (sp.getBoolean(DONE, false)) return;
                if (!new java.io.File(MEDIA + DEFAULTS[0][1]).exists()) return; // the module's media aren't there (yet)
                boolean all = true;
                for (Object[] d : DEFAULTS) {
                    int type = (Integer) d[0];
                    String path = MEDIA + d[1];
                    Uri cur = RingtoneManager.getActualDefaultRingtoneUri(c, type);
                    // a sound the user chose (or None) stays; a stock one is replaced
                    if (cur != null && !isStock(c, cur)) {
                        Log.i(TAG, "keeping the chosen sound " + cur + " (" + dataPath(c, cur) + ")");
                        continue;
                    }
                    Uri ours = internalUri(c, path);
                    if (ours == null) {
                        all = false;
                        continue;
                    }
                    // (Android takes default sounds only through RingtoneManager, with WRITE_SETTINGS)
                    if (!Settings.System.canWrite(c)) {
                        EnzApps.root("appops set " + c.getPackageName() + " WRITE_SETTINGS allow", 10);
                    }
                    try {
                        RingtoneManager.setActualDefaultRingtoneUri(c, type, ours);
                    } catch (Exception e) {
                        Log.w(TAG, "default " + type + ": " + e);
                        all = false;
                    }
                }
                for (String[] s : SYSTEM) EnzApps.root("settings put " + s[1] + " " + s[2] + " 0", 10);
                String low = MEDIA + "ui/EnzLowBattery.ogg";
                if (new java.io.File(low).exists()) EnzApps.root("settings put global low_battery_sound " + low, 10);
                try {
                    c.getSystemService(android.media.AudioManager.class).unloadSoundEffects();
                } catch (Exception ignored) {}
                if (all) {
                    sp.edit().putBoolean(DONE, true).apply();
                    Log.i(TAG, "enzUI sounds are the defaults; Android's system sounds off");
                }
            } catch (Exception e) {
                Log.w(TAG, "defaults: " + e);
            }
        }, "enz-sound-defaults").start();
    }

    /** A sound from Android's own set (product / system media, not enzUI's) */
    private static boolean isStock(Context c, Uri u) {
        String path = dataPath(c, u);
        if (path == null) return false;
        String name = path.substring(path.lastIndexOf('/') + 1);
        return (path.startsWith("/product/media/") || path.startsWith("/system/media/")) && !name.startsWith("Enz");
    }

    /** The file behind a media URI (as root: the app's media permission doesn't reach product media) */
    private static String dataPath(Context c, Uri u) {
        String id = u.getLastPathSegment();
        if (id == null || !id.matches("[0-9]{1,12}") || !"media".equals(u.getAuthority())) return null;
        String vol = u.getPathSegments().isEmpty() ? "" : u.getPathSegments().get(0);
        if (!vol.equals("internal") && !vol.equals("external")) return null;
        String out = EnzApps.root("content query --uri content://media/" + vol + "/audio/media/" + id + " --projection _data", 10)[0];
        java.util.regex.Matcher m = java.util.regex.Pattern.compile("_data=(/[^,\\n]+)").matcher(out);
        return m.find() ? m.group(1).trim() : null;
    }

    /** The internal media entry of a file (scanned first if the media store hasn't yet) */
    private static Uri internalUri(Context c, String path) {
        if (!path.matches("/product/media/audio/[a-z]+/[A-Za-z]+\\.ogg")) return null;
        for (int attempt = 0; attempt < 2; attempt++) {
            String out = EnzApps.root("content query --uri content://media/internal/audio/media --projection _id:_data", 15)[0];
            for (String line : out.split("\n")) {
                if (line.endsWith("_data=" + path)) {
                    java.util.regex.Matcher m = java.util.regex.Pattern.compile("_id=([0-9]+)").matcher(line);
                    if (m.find()) return Uri.parse("content://media/internal/audio/media/" + m.group(1));
                }
            }
            final Object lock = new Object();
            android.media.MediaScannerConnection.scanFile(c, new String[] {path}, null, (p, uri) -> {
                synchronized (lock) { lock.notifyAll(); }
            });
            synchronized (lock) {
                try { lock.wait(8000); } catch (InterruptedException ignored) {}
            }
        }
        return null;
    }
}
