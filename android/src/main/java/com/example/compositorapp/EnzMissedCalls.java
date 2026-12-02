package com.example.compositorapp;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.provider.ContactsContract;
import android.telecom.TelecomManager;
import android.util.Log;

/**
 * Missed calls, as the default phone app: Telecom hands the missed-call notification to the Dialer
 * role holder (ACTION_SHOW_MISSED_CALLS_NOTIFICATION) instead of posting its own "Phone Calls" one,
 * whose tap went nowhere useful. Ours is tagged for the shell's Phone app (a tap opens Recents);
 * opening Recents or dismissing it tells Telecom they were seen, which clears the count.
 */
public class EnzMissedCalls extends BroadcastReceiver {
    private static final String TAG = "EnzMissedCalls";
    private static final String CHANNEL = "missed_calls";
    private static final int ID = 0x6d697373; // "miss"
    static final String ACTION_SEEN = "com.example.compositorapp.MISSED_CALLS_SEEN";

    @Override
    public void onReceive(Context ctx, Intent intent) {
        if (!TelecomManager.ACTION_SHOW_MISSED_CALLS_NOTIFICATION.equals(intent.getAction())) return;
        int count = intent.getIntExtra(TelecomManager.EXTRA_NOTIFICATION_COUNT, 0);
        String number = intent.getStringExtra(TelecomManager.EXTRA_NOTIFICATION_PHONE_NUMBER);
        NotificationManager nm = ctx.getSystemService(NotificationManager.class);
        if (nm == null) return;
        if (count <= 0) {
            nm.cancel(ID);
            return;
        }
        try {
            if (nm.getNotificationChannel(CHANNEL) == null) {
                nm.createNotificationChannel(new NotificationChannel(
                        CHANNEL, "Missed calls", NotificationManager.IMPORTANCE_DEFAULT));
            }
            String title;
            String text;
            if (count == 1) {
                title = "Missed call";
                String who = number == null || number.isEmpty() ? "" : contactName(ctx, number);
                text = !who.isEmpty() ? who : number != null && !number.isEmpty() ? number : "Unknown caller";
            } else {
                title = count + " missed calls";
                text = "Open Recents";
            }
            Intent seen = new Intent(ctx, Seen.class).setAction(ACTION_SEEN);
            PendingIntent onDismiss = PendingIntent.getBroadcast(ctx, 0, seen,
                    PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
            Notification.Builder b = new Notification.Builder(ctx, CHANNEL)
                    .setSmallIcon(android.R.drawable.stat_notify_missed_call)
                    .setContentTitle(title)
                    .setContentText(text)
                    .setCategory(Notification.CATEGORY_MISSED_CALL)
                    .setNumber(count)
                    .setDeleteIntent(onDismiss)
                    .setAutoCancel(true)
                    .setWhen(System.currentTimeMillis())
                    .setShowWhen(true);
            b.getExtras().putString(EnzSms.EXTRA_ENZ_APP, "Phone");
            nm.notify(ID, b.build());
        } catch (Exception e) {
            Log.w(TAG, "notify: " + e);
        }
    }

    /**
     * Unread missed calls get their notification back after this app restarted (an update, a crash):
     * Android drops a stopped app's notifications, and Telecom hands missed calls over again only at
     * boot. Reads the call log (the Dialer role may) and posts as Telecom's broadcast would.
     */
    static void restore(Context ctx) {
        new Thread(() -> {
            int count = 0;
            String latest = null;
            try (Cursor c = ctx.getContentResolver().query(android.provider.CallLog.Calls.CONTENT_URI,
                    new String[]{android.provider.CallLog.Calls.NUMBER},
                    android.provider.CallLog.Calls.TYPE + "=" + android.provider.CallLog.Calls.MISSED_TYPE
                            + " AND " + android.provider.CallLog.Calls.NEW + "=1"
                            + " AND (" + android.provider.CallLog.Calls.IS_READ + "=0 OR "
                            + android.provider.CallLog.Calls.IS_READ + " IS NULL)",
                    null, android.provider.CallLog.Calls.DATE + " DESC")) {
                if (c == null) return;
                count = c.getCount();
                if (c.moveToFirst()) latest = c.getString(0);
            } catch (Exception e) {
                Log.w(TAG, "restore: " + e.getClass().getSimpleName());
                return;
            }
            if (count <= 0) return;
            NotificationManager nm = ctx.getSystemService(NotificationManager.class);
            if (nm != null) {
                for (android.service.notification.StatusBarNotification n : nm.getActiveNotifications()) {
                    if (n.getId() == ID) return; // still shown
                }
            }
            Intent shown = new Intent(TelecomManager.ACTION_SHOW_MISSED_CALLS_NOTIFICATION)
                    .putExtra(TelecomManager.EXTRA_NOTIFICATION_COUNT, count)
                    .putExtra(TelecomManager.EXTRA_NOTIFICATION_PHONE_NUMBER, latest);
            new EnzMissedCalls().onReceive(ctx, shown);
            Log.i(TAG, "restored the missed-calls notification (" + count + ")");
        }, "missed-calls-restore").start();
    }

    /** The calls were seen (Recents opened, notification dismissed): Telecom marks them read */
    static void markSeen(Context ctx) {
        try {
            TelecomManager tc = ctx.getSystemService(TelecomManager.class);
            if (tc != null) tc.cancelMissedCallsNotification();
        } catch (Exception e) {
            Log.w(TAG, "seen: " + e.getClass().getSimpleName());
        }
        NotificationManager nm = ctx.getSystemService(NotificationManager.class);
        if (nm != null) nm.cancel(ID);
    }

    private static String contactName(Context ctx, String number) {
        Uri uri = Uri.withAppendedPath(ContactsContract.PhoneLookup.CONTENT_FILTER_URI, Uri.encode(number));
        try (Cursor c = ctx.getContentResolver().query(uri,
                new String[]{ContactsContract.PhoneLookup.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst() && c.getString(0) != null) return c.getString(0);
        } catch (Exception ignored) {
        }
        return "";
    }

    /** Our own notification's dismiss (not exported: only our PendingIntent reaches it) */
    public static class Seen extends BroadcastReceiver {
        @Override
        public void onReceive(Context ctx, Intent intent) {
            if (ACTION_SEEN.equals(intent.getAction())) markSeen(ctx);
        }
    }
}
