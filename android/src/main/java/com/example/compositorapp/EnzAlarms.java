package com.example.compositorapp;

import android.app.AlarmManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.media.AudioAttributes;
import android.media.Ringtone;
import android.media.RingtoneManager;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.os.PowerManager;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.Calendar;

/**
 * Alarms and timers for the enzUI Clock (EnzServices "alarm.*"), with no Android UI:
 *  - each enabled alarm is one AlarmManager.setAlarmClock(): exact, and it wakes the phone from
 *    Doze; nothing is kept awake in between
 *  - when one fires (EnzAlarmReceiver): alarm sound on the alarm stream (rings in silent mode too),
 *    vibration, the screen wakes and the shell shows its ringing screen (gesture alarm_ring:<id>)
 *  - Android forgets alarms on reboot / time changes: the receiver schedules them all again
 *
 *   alarm.list                     {alarms:[…], ringing:id|-1, next_ms}
 *   alarm.save {alarm}             add (id 0) / change one; returns it with its id and next_ms
 *   alarm.delete {id}
 *   alarm.stop {id}                stop ringing: repeating ones go on, one-time ones switch off,
 *                                  timers are removed
 *   alarm.snooze {id, minutes}
 *
 * An alarm: id, hour, minute, days (bit 0 = Monday … bit 6 = Sunday; 0 = once), label, enabled,
 * kind ("alarm" | "timer"), at (ms, timers), snooze_ms (ms, while snoozed), test (no sound/vibration).
 */
final class EnzAlarms {
    private static final String TAG = "EnzAlarms";
    private static final String PREFS = "enz_alarms";
    static final String EXTRA_ID = "enz_alarm_id";
    /** A ringing alarm goes quiet by itself after this */
    private static final long RING_LIMIT_MS = 10 * 60 * 1000L;

    private static Ringtone sRingtone;
    private static PowerManager.WakeLock sWake;
    private static int sRinging = -1;
    /** Counts rings: a ring's auto-stop only stops that ring (not a later one of the same alarm) */
    private static int sRingSeq = 0;
    private static final Handler sMain = new Handler(Looper.getMainLooper());

    private EnzAlarms() {}

    static synchronized JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        switch (what) {
            case "list": {
                JSONObject o = EnzServices.ok();
                JSONArray arr = load(c);
                for (int i = 0; i < arr.length(); i++) {
                    JSONObject a = arr.getJSONObject(i);
                    a.put("next_ms", a.optBoolean("enabled") ? next(a, System.currentTimeMillis()) : 0);
                }
                o.put("alarms", arr);
                o.put("ringing", sRinging);
                return o;
            }
            case "save": {
                JSONObject a = r.optJSONObject("alarm");
                if (a == null) return EnzServices.fail("no alarm");
                JSONArray arr = load(c);
                int id = a.optInt("id", 0);
                if (id <= 0) {
                    id = 1;
                    for (int i = 0; i < arr.length(); i++) id = Math.max(id, arr.getJSONObject(i).optInt("id") + 1);
                    a.put("id", id);
                }
                a.put("hour", clamp(a.optInt("hour", 7), 0, 23));
                a.put("minute", clamp(a.optInt("minute", 0), 0, 59));
                a.put("days", a.optInt("days", 0) & 0x7f);
                a.remove("snooze_ms");
                JSONArray out = new JSONArray();
                boolean replaced = false;
                for (int i = 0; i < arr.length(); i++) {
                    JSONObject x = arr.getJSONObject(i);
                    if (x.optInt("id") == id) {
                        out.put(a);
                        replaced = true;
                    } else {
                        out.put(x);
                    }
                }
                if (!replaced) out.put(a);
                store(c, out);
                schedule(c, a);
                JSONObject o = EnzServices.ok();
                a.put("next_ms", a.optBoolean("enabled") ? next(a, System.currentTimeMillis()) : 0);
                o.put("alarm", a);
                return o;
            }
            case "delete": {
                int id = r.optInt("id");
                cancel(c, id);
                if (sRinging == id) stopRinging();
                JSONArray arr = load(c), out = new JSONArray();
                for (int i = 0; i < arr.length(); i++) {
                    if (arr.getJSONObject(i).optInt("id") != id) out.put(arr.getJSONObject(i));
                }
                store(c, out);
                return EnzServices.ok();
            }
            case "stop":
                return stop(c, r.optInt("id", sRinging), 0);
            case "snooze":
                return stop(c, r.optInt("id", sRinging), Math.max(1, r.optInt("minutes", 10)));
            default:
                return EnzServices.fail("unknown alarm op " + what);
        }
    }

    private static int clamp(int v, int lo, int hi) {
        return Math.max(lo, Math.min(hi, v));
    }

    static JSONArray load(Context c) {
        try {
            return new JSONArray(prefs(c).getString("list", "[]"));
        } catch (Exception e) {
            return new JSONArray();
        }
    }

    private static void store(Context c, JSONArray arr) {
        prefs(c).edit().putString("list", arr.toString()).apply();
        // the shell's status-bar alarm icon follows the list
        CompositorActivity.shellGesture("alarms_changed");
    }

    private static SharedPreferences prefs(Context c) {
        // device-protected: alarms must work before the first unlock after a reboot too
        Context dp = c.createDeviceProtectedStorageContext();
        return dp.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    private static JSONObject find(Context c, int id) throws Exception {
        JSONArray arr = load(c);
        for (int i = 0; i < arr.length(); i++) {
            if (arr.getJSONObject(i).optInt("id") == id) return arr.getJSONObject(i);
        }
        return null;
    }

    /** The next time `a` goes off after `now` (ms); 0 when it won't */
    static long next(JSONObject a, long now) {
        long snooze = a.optLong("snooze_ms", 0);
        if (snooze > now) return snooze;
        if ("timer".equals(a.optString("kind"))) {
            long at = a.optLong("at", 0);
            return at > now ? at : 0;
        }
        int days = a.optInt("days", 0);
        Calendar cal = Calendar.getInstance();
        cal.setTimeInMillis(now);
        cal.set(Calendar.HOUR_OF_DAY, a.optInt("hour", 7));
        cal.set(Calendar.MINUTE, a.optInt("minute", 0));
        cal.set(Calendar.SECOND, 0);
        cal.set(Calendar.MILLISECOND, 0);
        for (int k = 0; k < 8; k++) {
            if (cal.getTimeInMillis() > now) {
                if (days == 0) return cal.getTimeInMillis();
                // Calendar: SUNDAY = 1 … SATURDAY = 7 → our bit 0 = Monday … 6 = Sunday
                int dow = (cal.get(Calendar.DAY_OF_WEEK) + 5) % 7;
                if ((days & (1 << dow)) != 0) return cal.getTimeInMillis();
            }
            cal.add(Calendar.DAY_OF_MONTH, 1);
        }
        return 0;
    }

    private static PendingIntent firePi(Context c, int id) {
        Intent i = new Intent(c, EnzAlarmReceiver.class).putExtra(EXTRA_ID, id);
        i.setAction("com.example.compositorapp.ALARM_" + id);
        return PendingIntent.getBroadcast(c, id, i, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
    }

    static void cancel(Context c, int id) {
        AlarmManager am = c.getSystemService(AlarmManager.class);
        if (am != null) am.cancel(firePi(c, id));
    }

    static void schedule(Context c, JSONObject a) {
        int id = a.optInt("id");
        cancel(c, id);
        if (!a.optBoolean("enabled")) return;
        long t = next(a, System.currentTimeMillis());
        if (t <= 0) return;
        AlarmManager am = c.getSystemService(AlarmManager.class);
        if (am == null) return;
        Intent show = new Intent(c, CompositorActivity.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        PendingIntent showPi = PendingIntent.getActivity(c, 0x0a1a, show, PendingIntent.FLAG_IMMUTABLE);
        try {
            am.setAlarmClock(new AlarmManager.AlarmClockInfo(t, showPi), firePi(c, id));
            Log.i(TAG, "alarm " + id + " at " + t);
        } catch (SecurityException e) {
            // exact alarms not allowed: the closest Android allows while dozing
            am.setExactAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, t, firePi(c, id));
            Log.w(TAG, "setAlarmClock refused, using setExactAndAllowWhileIdle: " + e.getMessage());
        }
    }

    static synchronized void scheduleAll(Context c) {
        JSONArray arr = load(c);
        for (int i = 0; i < arr.length(); i++) {
            try {
                schedule(c, arr.getJSONObject(i));
            } catch (Exception ignored) {}
        }
    }

    /** EnzAlarmReceiver: alarm `id` goes off */
    static synchronized void fire(Context c, int id) {
        JSONObject a;
        try {
            a = find(c, id);
        } catch (Exception e) {
            a = null;
        }
        if (a == null || !a.optBoolean("enabled")) return;
        // another alarm still ringing is stopped properly (a one-time one is switched off; just
        // silencing it left it enabled for the same time tomorrow)
        if (sRinging != -1 && sRinging != id) {
            try { stop(c, sRinging, 0); } catch (Exception ignored) {}
        }
        stopRinging();
        sRinging = id;
        final int seq = ++sRingSeq;
        boolean test = a.optBoolean("test");
        // the screen comes on (as for a call) and our activity — the enzUI screen — comes forward
        try {
            PowerManager pm = c.getSystemService(PowerManager.class);
            @SuppressWarnings("deprecation")
            int flags = PowerManager.SCREEN_BRIGHT_WAKE_LOCK | PowerManager.ACQUIRE_CAUSES_WAKEUP;
            sWake = pm.newWakeLock(flags, "enzui:Alarm");
            sWake.acquire(RING_LIMIT_MS);
        } catch (Exception e) {
            Log.w(TAG, "wake: " + e);
        }
        try {
            Intent i = new Intent(c, CompositorActivity.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK
                    | Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_REORDER_TO_FRONT);
            c.startActivity(i);
        } catch (Exception e) {
            Log.w(TAG, "activity: " + e);
        }
        if (!test) {
            try {
                Uri uri = RingtoneManager.getActualDefaultRingtoneUri(c, RingtoneManager.TYPE_ALARM);
                if (uri == null) uri = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE);
                sRingtone = RingtoneManager.getRingtone(c, uri);
                if (sRingtone != null) {
                    sRingtone.setAudioAttributes(new AudioAttributes.Builder()
                            .setUsage(AudioAttributes.USAGE_ALARM)
                            .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION).build());
                    sRingtone.setLooping(true);
                    sRingtone.play();
                }
            } catch (Exception e) {
                Log.w(TAG, "sound: " + e);
            }
            // never a silent alarm: no ringtone, or one that didn't start → beeps on the alarm stream
            sMain.postDelayed(() -> {
                synchronized (EnzAlarms.class) {
                    if (sRinging != id || sRingSeq != seq) return;
                    boolean playing = false;
                    try { playing = sRingtone != null && sRingtone.isPlaying(); } catch (Exception ignored) {}
                    if (playing) return;
                    Log.w(TAG, "ringtone not playing: beeping instead");
                    try {
                        sBeeper = new android.media.ToneGenerator(android.media.AudioManager.STREAM_ALARM, 100);
                        beep(id, seq);
                    } catch (Exception e) {
                        Log.w(TAG, "beep: " + e);
                    }
                }
            }, 500);
            try {
                Vibrator v = c.getSystemService(Vibrator.class);
                if (v != null) v.vibrate(VibrationEffect.createWaveform(new long[]{0, 600, 600}, 0),
                        new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_ALARM).build());
                // kept to stop it: EnzServices' context may not exist in a process the alarm started
                sVibrator = v;
            } catch (Exception e) {
                Log.w(TAG, "vibrate: " + e);
            }
        }
        final Context app = c.getApplicationContext();
        sMain.postDelayed(() -> {
            synchronized (EnzAlarms.class) {
                if (sRinging == id && sRingSeq == seq) {
                    try { stop(app, id, 0); } catch (Exception ignored) {}
                }
            }
        }, RING_LIMIT_MS);
        CompositorActivity.shellGesture("alarm_ring:" + id);
        Log.i(TAG, "alarm " + id + " ringing" + (test ? " (test: silent)" : ""));
    }

    private static android.media.ToneGenerator sBeeper;
    private static Vibrator sVibrator;

    /** The fallback alarm sound: a beep pattern every 1.2 s while this ring lasts */
    private static void beep(int id, int seq) {
        if (sRinging != id || sRingSeq != seq || sBeeper == null) return;
        try { sBeeper.startTone(android.media.ToneGenerator.TONE_CDMA_ALERT_CALL_GUARD, 800); } catch (Exception ignored) {}
        sMain.postDelayed(() -> {
            synchronized (EnzAlarms.class) {
                beep(id, seq);
            }
        }, 1200);
    }

    private static void stopRinging() {
        if (sBeeper != null) {
            try { sBeeper.stopTone(); sBeeper.release(); } catch (Exception ignored) {}
            sBeeper = null;
        }
        if (sRingtone != null) {
            try { sRingtone.stop(); } catch (Exception ignored) {}
            sRingtone = null;
        }
        if (sVibrator != null) {
            try { sVibrator.cancel(); } catch (Exception ignored) {}
            sVibrator = null;
        } else {
            Context c = EnzServices.ctx();
            if (c != null) {
                try {
                    Vibrator v = c.getSystemService(Vibrator.class);
                    if (v != null) v.cancel();
                } catch (Exception ignored) {}
            }
        }
        if (sWake != null) {
            try { if (sWake.isHeld()) sWake.release(); } catch (Exception ignored) {}
            sWake = null;
        }
        sRinging = -1;
    }

    /** Stop ringing; `snoozeMin` > 0 snoozes instead */
    private static JSONObject stop(Context c, int id, int snoozeMin) throws Exception {
        if (sRinging == id) stopRinging();
        JSONArray arr = load(c), out = new JSONArray();
        JSONObject kept = null;
        for (int i = 0; i < arr.length(); i++) {
            JSONObject a = arr.getJSONObject(i);
            if (a.optInt("id") != id) {
                out.put(a);
                continue;
            }
            if (snoozeMin > 0) {
                a.put("snooze_ms", System.currentTimeMillis() + snoozeMin * 60_000L);
            } else {
                a.remove("snooze_ms");
                if ("timer".equals(a.optString("kind"))) continue; // a finished timer goes away
                if (a.optInt("days", 0) == 0) a.put("enabled", false);
            }
            out.put(a);
            kept = a;
        }
        store(c, out);
        if (kept != null) schedule(c, kept); else cancel(c, id);
        CompositorActivity.shellGesture("alarm_stop:" + id);
        JSONObject o = EnzServices.ok();
        if (kept != null) o.put("next_ms", kept.optBoolean("enabled") ? next(kept, System.currentTimeMillis()) : 0);
        return o;
    }
}
