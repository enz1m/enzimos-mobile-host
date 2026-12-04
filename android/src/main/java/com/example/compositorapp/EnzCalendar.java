package com.example.compositorapp;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.content.BroadcastReceiver;
import android.content.ContentResolver;
import android.content.ContentUris;
import android.content.ContentValues;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.provider.CalendarContract;
import android.provider.CalendarContract.CalendarAlerts;
import android.provider.CalendarContract.Calendars;
import android.provider.CalendarContract.Events;
import android.provider.CalendarContract.Instances;
import android.provider.CalendarContract.Reminders;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.LinkedHashMap;
import java.util.Map;

/**
 * The phone's calendars for the Linux side (the phone services' Calendars interface, the Home
 * widget): Android's calendar store, read and written as an ordinary app, so a synced account's
 * changes are marked for its sync (enzui-dav). Also the reminders Android schedules for them
 * (EVENT_REMINDER), posted as notifications.
 *
 *   calendar.list                        [{id, name, account, color, writable}]
 *   calendar.events {from, to}           the events with a time in [from, to) (ms):
 *                                        [{id, calendar, title, description, location, start, end,
 *                                          duration, all_day, tz, rrule, exdate, uid, reminders,
 *                                          original_id?, original_time?}]
 *   calendar.instances {from, to}        [{title, begin, end, all_day, color, calendar}] (Home)
 *   calendar.add {calendar, event} → {id} / calendar.update {id, event} / calendar.delete {id}
 */
final class EnzCalendar {
    private static final String TAG = "EnzCalendar";
    private static final String CHANNEL = "enz_calendar";

    private EnzCalendar() {}

    static JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        ContentResolver cr = c.getContentResolver();
        switch (what) {
            case "list":
                return list(cr);
            case "events":
                return events(cr, r.optLong("from"), r.optLong("to"));
            case "instances":
                return instances(cr, r.optLong("from"), r.optLong("to"));
            case "add": {
                JSONObject e = r.optJSONObject("event");
                if (e == null) return EnzServices.fail("no event");
                ContentValues v = values(e);
                v.put(Events.CALENDAR_ID, r.optLong("calendar"));
                Uri u = cr.insert(Events.CONTENT_URI, v);
                if (u == null) return EnzServices.fail("Android didn't add the event");
                long id = ContentUris.parseId(u);
                reminders(cr, id, e.optJSONArray("reminders"));
                JSONObject o = EnzServices.ok();
                o.put("id", id);
                return o;
            }
            case "update": {
                JSONObject e = r.optJSONObject("event");
                if (e == null) return EnzServices.fail("no event");
                long id = r.optLong("id");
                int n = cr.update(ContentUris.withAppendedId(Events.CONTENT_URI, id), values(e), null, null);
                if (n == 0) return EnzServices.fail("no such event");
                cr.delete(Reminders.CONTENT_URI, Reminders.EVENT_ID + "=?", new String[] {String.valueOf(id)});
                reminders(cr, id, e.optJSONArray("reminders"));
                return EnzServices.ok();
            }
            case "delete": {
                int n = cr.delete(ContentUris.withAppendedId(Events.CONTENT_URI, r.optLong("id")), null, null);
                return n > 0 ? EnzServices.ok() : EnzServices.fail("no such event");
            }
            default:
                return EnzServices.fail("unknown calendar op " + what);
        }
    }

    private static String hex(int argb) {
        return String.format("#%06X", argb & 0xffffff);
    }

    private static JSONObject list(ContentResolver cr) throws Exception {
        JSONArray out = new JSONArray();
        String[] proj = {Calendars._ID, Calendars.CALENDAR_DISPLAY_NAME, Calendars.ACCOUNT_NAME, Calendars.CALENDAR_COLOR, Calendars.CALENDAR_ACCESS_LEVEL};
        try (Cursor cu = cr.query(Calendars.CONTENT_URI, proj, Calendars.VISIBLE + "=1", null, Calendars._ID)) {
            while (cu != null && cu.moveToNext()) {
                out.put(new JSONObject()
                        .put("id", cu.getLong(0))
                        .put("name", cu.isNull(1) ? "Calendar" : cu.getString(1))
                        .put("account", cu.isNull(2) ? "" : cu.getString(2))
                        .put("color", hex(cu.getInt(3)))
                        .put("writable", cu.getInt(4) >= Calendars.CAL_ACCESS_CONTRIBUTOR));
            }
        }
        JSONObject o = EnzServices.ok();
        o.put("items", out);
        return o;
    }

    private static JSONObject events(ContentResolver cr, long from, long to) throws Exception {
        // the events with an instance in the range (a series once)
        Map<Long, Boolean> ids = new LinkedHashMap<>();
        try (Cursor cu = Instances.query(cr, new String[] {Instances.EVENT_ID}, from, to)) {
            while (cu != null && cu.moveToNext()) ids.put(cu.getLong(0), true);
        }
        JSONArray out = new JSONArray();
        String[] proj = {Events._ID, Events.CALENDAR_ID, Events.TITLE, Events.DESCRIPTION, Events.EVENT_LOCATION, Events.DTSTART, Events.DTEND,
            Events.DURATION, Events.ALL_DAY, Events.EVENT_TIMEZONE, Events.RRULE, Events.EXDATE, Events.UID_2445, Events.ORIGINAL_ID,
            Events.ORIGINAL_INSTANCE_TIME, Events.DELETED};
        for (long id : ids.keySet()) {
            try (Cursor cu = cr.query(ContentUris.withAppendedId(Events.CONTENT_URI, id), proj, null, null, null)) {
                if (cu == null || !cu.moveToFirst() || cu.getInt(15) != 0) continue;
                JSONObject e = new JSONObject();
                e.put("id", cu.getLong(0));
                e.put("calendar", cu.getLong(1));
                e.put("title", cu.isNull(2) ? "" : cu.getString(2));
                e.put("description", cu.isNull(3) ? "" : cu.getString(3));
                e.put("location", cu.isNull(4) ? "" : cu.getString(4));
                e.put("start", cu.getLong(5));
                if (!cu.isNull(6)) e.put("end", cu.getLong(6));
                e.put("duration", cu.isNull(7) ? "" : cu.getString(7));
                e.put("all_day", cu.getInt(8) != 0);
                e.put("tz", cu.isNull(9) ? "" : cu.getString(9));
                e.put("rrule", cu.isNull(10) ? "" : cu.getString(10));
                e.put("exdate", cu.isNull(11) ? "" : cu.getString(11));
                e.put("uid", cu.isNull(12) ? "" : cu.getString(12));
                if (!cu.isNull(13)) {
                    e.put("original_id", cu.getLong(13));
                    e.put("original_time", cu.getLong(14));
                }
                JSONArray rem = new JSONArray();
                try (Cursor rc = cr.query(Reminders.CONTENT_URI, new String[] {Reminders.MINUTES}, Reminders.EVENT_ID + "=?", new String[] {String.valueOf(id)}, null)) {
                    while (rc != null && rc.moveToNext()) rem.put(rc.getInt(0));
                }
                e.put("reminders", rem);
                out.put(e);
            }
        }
        JSONObject o = EnzServices.ok();
        o.put("items", out);
        return o;
    }

    private static JSONObject instances(ContentResolver cr, long from, long to) throws Exception {
        JSONArray out = new JSONArray();
        String[] proj = {Instances.TITLE, Instances.BEGIN, Instances.END, Instances.ALL_DAY, Instances.DISPLAY_COLOR, Instances.CALENDAR_DISPLAY_NAME};
        try (Cursor cu = Instances.query(cr, proj, from, to)) {
            while (cu != null && cu.moveToNext()) {
                out.put(new JSONObject()
                        .put("title", cu.isNull(0) ? "" : cu.getString(0))
                        .put("begin", cu.getLong(1))
                        .put("end", cu.getLong(2))
                        .put("all_day", cu.getInt(3) != 0)
                        .put("color", hex(cu.getInt(4)))
                        .put("calendar", cu.isNull(5) ? "" : cu.getString(5)));
            }
        }
        JSONObject o = EnzServices.ok();
        o.put("items", out);
        return o;
    }

    /** An event's columns from the phone services' fields (a series: a duration, not an end) */
    private static ContentValues values(JSONObject e) {
        ContentValues v = new ContentValues();
        boolean allDay = e.optBoolean("all_day");
        String rrule = e.optString("rrule");
        v.put(Events.TITLE, e.optString("title"));
        v.put(Events.DESCRIPTION, e.optString("description"));
        v.put(Events.EVENT_LOCATION, e.optString("location"));
        v.put(Events.DTSTART, e.optLong("start"));
        v.put(Events.ALL_DAY, allDay ? 1 : 0);
        v.put(Events.EVENT_TIMEZONE, allDay ? "UTC" : (e.optString("tz").isEmpty() ? java.util.TimeZone.getDefault().getID() : e.optString("tz")));
        if (!e.optString("uid").isEmpty()) v.put(Events.UID_2445, e.optString("uid"));
        if (rrule.isEmpty()) {
            v.put(Events.DTEND, e.optLong("end", e.optLong("start")));
            v.putNull(Events.DURATION);
            v.putNull(Events.RRULE);
        } else {
            v.put(Events.RRULE, rrule);
            v.put(Events.DURATION, e.optString("duration").isEmpty() ? "PT0S" : e.optString("duration"));
            v.putNull(Events.DTEND);
        }
        if (e.optString("exdate").isEmpty()) v.putNull(Events.EXDATE);
        else v.put(Events.EXDATE, e.optString("exdate"));
        JSONArray rem = e.optJSONArray("reminders");
        v.put(Events.HAS_ALARM, rem != null && rem.length() > 0 ? 1 : 0);
        return v;
    }

    private static void reminders(ContentResolver cr, long id, JSONArray rem) throws Exception {
        for (int i = 0; rem != null && i < rem.length(); i++) {
            ContentValues rv = new ContentValues();
            rv.put(Reminders.EVENT_ID, id);
            rv.put(Reminders.MINUTES, rem.getInt(i));
            rv.put(Reminders.METHOD, Reminders.METHOD_ALERT);
            cr.insert(Reminders.CONTENT_URI, rv);
        }
    }

    /** Android's calendar says a reminder is due: one notification per event, marked fired */
    public static final class ReminderReceiver extends BroadcastReceiver {
        @Override
        public void onReceive(Context c, Intent i) {
            PendingResult pr = goAsync();
            new Thread(() -> {
                try {
                    fire(c);
                } catch (Throwable t) {
                    Log.w(TAG, "reminder: " + t);
                } finally {
                    pr.finish();
                }
            }).start();
        }
    }

    private static void fire(Context c) {
        ContentResolver cr = c.getContentResolver();
        long now = System.currentTimeMillis();
        String[] proj = {CalendarAlerts._ID, CalendarAlerts.EVENT_ID, CalendarAlerts.TITLE, CalendarAlerts.BEGIN, CalendarAlerts.ALL_DAY, CalendarAlerts.EVENT_LOCATION};
        NotificationManager nm = c.getSystemService(NotificationManager.class);
        if (nm.getNotificationChannel(CHANNEL) == null) {
            nm.createNotificationChannel(new NotificationChannel(CHANNEL, "Calendar", NotificationManager.IMPORTANCE_HIGH));
        }
        try (Cursor cu = cr.query(CalendarAlerts.CONTENT_URI, proj,
                CalendarAlerts.STATE + "=? AND " + CalendarAlerts.ALARM_TIME + "<=?",
                new String[] {String.valueOf(CalendarAlerts.STATE_SCHEDULED), String.valueOf(now)}, null)) {
            while (cu != null && cu.moveToNext()) {
                long alertId = cu.getLong(0), eventId = cu.getLong(1), begin = cu.getLong(3);
                String title = cu.isNull(2) || cu.getString(2).isEmpty() ? "Event" : cu.getString(2);
                boolean allDay = cu.getInt(4) != 0;
                String where = cu.isNull(5) ? "" : cu.getString(5);
                String when = allDay ? "Today" : android.text.format.DateFormat.getTimeFormat(c).format(new java.util.Date(begin));
                Notification.Builder b = new Notification.Builder(c, CHANNEL)
                        .setSmallIcon(android.R.drawable.ic_menu_today)
                        .setContentTitle(title)
                        .setContentText(where.isEmpty() ? when : when + " · " + where)
                        .setCategory(Notification.CATEGORY_EVENT)
                        .setWhen(begin)
                        .setAutoCancel(true);
                // (shown as Calendar's in the shell)
                b.getExtras().putString(EnzSms.EXTRA_ENZ_APP, "Calendar");
                nm.notify("cal", (int) eventId, b.build());
                ContentValues v = new ContentValues();
                v.put(CalendarAlerts.STATE, CalendarAlerts.STATE_FIRED);
                cr.update(ContentUris.withAppendedId(CalendarAlerts.CONTENT_URI, alertId), v, null, null);
            }
        }
    }
}
