package com.example.compositorapp;

import android.app.AlarmManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;

import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Scheduled texts (Messages: send later): each one an exact alarm that wakes the phone and sends
 * it with the SIM chosen, kept across reboots.
 *
 *   smslater.set {id, at, number, body, sub}
 *   smslater.cancel {id}
 *   smslater.list                  {items:[{id, at, number, body}]}
 */
final class EnzSmsLater {
    private static final String PREFS = "enz_sms_later";

    private EnzSmsLater() {}

    private static SharedPreferences prefs(Context c) {
        return c.createDeviceProtectedStorageContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    private static PendingIntent pi(Context c, int id) {
        Intent i = new Intent(c, EnzAlarmReceiver.class).setAction("com.example.compositorapp.SMS_LATER_" + id).putExtra("sms_later_id", id);
        return PendingIntent.getBroadcast(c, 0x20000000 | (id & 0x1fffffff), i, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
    }

    private static void schedule(Context c, AlarmManager am, int id, long at) {
        try {
            am.setExactAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, at, pi(c, id));
        } catch (SecurityException e) {
            am.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, at, pi(c, id));
        }
    }

    static JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        AlarmManager am = c.getSystemService(AlarmManager.class);
        if (am == null) return EnzServices.fail("no alarm service");
        switch (what) {
            case "set": {
                int id = r.optInt("id", -1);
                long at = r.optLong("at", 0);
                String number = r.optString("number").trim(), body = r.optString("body");
                if (id < 0 || number.isEmpty() || body.isEmpty()) return EnzServices.fail("a number and a text");
                if (at <= System.currentTimeMillis()) return EnzServices.fail("that time has passed");
                JSONObject o = new JSONObject().put("id", id).put("at", at).put("number", number).put("body", body).put("sub", r.optInt("sub", -1));
                prefs(c).edit().putString(String.valueOf(id), o.toString()).apply();
                schedule(c, am, id, at);
                return EnzServices.ok();
            }
            case "cancel": {
                int id = r.optInt("id", -1);
                am.cancel(pi(c, id));
                prefs(c).edit().remove(String.valueOf(id)).apply();
                return EnzServices.ok();
            }
            case "list": {
                JSONArray a = new JSONArray();
                for (Object v : prefs(c).getAll().values()) {
                    try {
                        JSONObject o = new JSONObject(String.valueOf(v));
                        o.remove("sub");
                        a.put(o);
                    } catch (Exception ignored) {
                    }
                }
                JSONObject out = EnzServices.ok();
                out.put("items", a);
                return out;
            }
            default:
                return EnzServices.fail("unknown op " + what);
        }
    }

    /** Its time came: send it (stored in Sent like any text) */
    static void fire(Context c, int id) {
        SharedPreferences p = prefs(c);
        String raw = p.getString(String.valueOf(id), null);
        p.edit().remove(String.valueOf(id)).apply();
        if (raw == null) return;
        try {
            JSONObject o = new JSONObject(raw);
            EnzSms.send(c, o.optInt("sub", -1), o.optString("number"), o.optString("body"));
        } catch (Exception e) {
            android.util.Log.w("EnzSmsLater", "send: " + e);
        }
    }

    static void scheduleAll(Context c) {
        AlarmManager am = c.getSystemService(AlarmManager.class);
        if (am == null) return;
        for (Object v : prefs(c).getAll().values()) {
            try {
                JSONObject o = new JSONObject(String.valueOf(v));
                long at = o.optLong("at");
                // (one whose time passed while the phone was off goes now)
                schedule(c, am, o.optInt("id"), Math.max(at, System.currentTimeMillis() + 5000));
            } catch (Exception ignored) {
            }
        }
    }
}
