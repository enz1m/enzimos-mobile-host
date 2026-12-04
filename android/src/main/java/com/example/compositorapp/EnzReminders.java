package com.example.compositorapp;

import android.app.AlarmManager;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.util.Log;

import org.json.JSONObject;

/**
 * Reminders (the shell's Reminders app): each one with a time is an exact alarm that wakes the
 * phone and posts a "Reminders" notification (the shell shows it like any other), kept across
 * reboots.
 *
 *   reminder.set {id, at, title}     at: ms since the epoch
 *   reminder.cancel {id}
 */
final class EnzReminders {
    private static final String TAG = "EnzReminders";
    private static final String CHANNEL = "enz_reminders";
    static final String ACTION = "com.example.compositorapp.REMINDER";
    private static final String PREFS = "enz_reminders";

    private EnzReminders() {}

    private static SharedPreferences prefs(Context c) {
        return c.createDeviceProtectedStorageContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    private static PendingIntent pi(Context c, int id, String title) {
        Intent i = new Intent(c, EnzAlarmReceiver.class).setAction(ACTION + "_" + id)
                .putExtra("reminder_id", id).putExtra("reminder_title", title);
        return PendingIntent.getBroadcast(c, 0x40000000 | (id & 0x3fffffff), i,
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
    }

    static JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        int id = r.optInt("id", -1);
        if (id < 0) return EnzServices.fail("no id");
        AlarmManager am = c.getSystemService(AlarmManager.class);
        if (am == null) return EnzServices.fail("no alarm service");
        switch (what) {
            case "set": {
                long at = r.optLong("at", 0);
                String title = r.optString("title", "Reminder");
                if (at <= System.currentTimeMillis()) return EnzServices.fail("that time has passed");
                schedule(c, am, id, at, title);
                prefs(c).edit().putString(String.valueOf(id), new JSONObject().put("at", at).put("title", title).toString()).apply();
                return EnzServices.ok();
            }
            case "cancel": {
                am.cancel(pi(c, id, ""));
                prefs(c).edit().remove(String.valueOf(id)).apply();
                NotificationManager nm = c.getSystemService(NotificationManager.class);
                if (nm != null) nm.cancel(TAG, id);
                return EnzServices.ok();
            }
            default:
                return EnzServices.fail("unknown reminder op " + what);
        }
    }

    private static void schedule(Context c, AlarmManager am, int id, long at, String title) {
        try {
            am.setExactAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, at, pi(c, id, title));
        } catch (SecurityException e) {
            am.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, at, pi(c, id, title));
        }
    }

    /** After a reboot or a time change: the ones still ahead again */
    static void scheduleAll(Context c) {
        AlarmManager am = c.getSystemService(AlarmManager.class);
        if (am == null) return;
        SharedPreferences p = prefs(c);
        SharedPreferences.Editor ed = p.edit();
        for (String k : p.getAll().keySet()) {
            try {
                JSONObject o = new JSONObject(p.getString(k, "{}"));
                long at = o.optLong("at");
                if (at <= System.currentTimeMillis()) {
                    ed.remove(k);
                    continue;
                }
                schedule(c, am, Integer.parseInt(k), at, o.optString("title"));
            } catch (Exception e) {
                ed.remove(k);
            }
        }
        ed.apply();
    }

    static void fire(Context c, int id, String title) {
        prefs(c).edit().remove(String.valueOf(id)).apply();
        try {
            NotificationManager nm = c.getSystemService(NotificationManager.class);
            if (nm.getNotificationChannel(CHANNEL) == null) {
                nm.createNotificationChannel(new NotificationChannel(CHANNEL, "Reminders", NotificationManager.IMPORTANCE_HIGH));
            }
            Notification.Builder b = new Notification.Builder(c, CHANNEL)
                    .setSmallIcon(android.R.drawable.ic_popup_reminder)
                    .setContentTitle(title == null || title.isEmpty() ? "Reminder" : title)
                    .setContentText("Reminder")
                    .setCategory(Notification.CATEGORY_REMINDER)
                    .setAutoCancel(true)
                    .setWhen(System.currentTimeMillis())
                    .setShowWhen(true);
            b.getExtras().putString(EnzSms.EXTRA_ENZ_APP, "Reminders");
            nm.notify(TAG, id, b.build());
        } catch (Exception e) {
            Log.w(TAG, "notify: " + e);
        }
    }
}
