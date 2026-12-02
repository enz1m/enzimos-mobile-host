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

}
