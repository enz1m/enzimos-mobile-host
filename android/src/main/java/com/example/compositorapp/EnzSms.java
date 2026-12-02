package com.example.compositorapp;

import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.ContentValues;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.IBinder;
import android.provider.Telephony;
import android.telephony.PhoneNumberUtils;
import android.telephony.SmsManager;
import android.telephony.SmsMessage;
import android.telephony.SubscriptionManager;
import android.util.Log;

import java.util.ArrayList;

/**
 * enzUI as Android's default SMS app (the SMS role): the shell's Messages app is the UI, this is
 * the Android side of it.
 *
 *  - {@link DeliverReceiver}: an incoming text → stored in the SMS provider (only the default app
 *    stores texts; without one they are dropped) → notification (shown by the shell, opening its
 *    Messages app) → the shell is told to refresh Messages.
 *  - {@link #send}: texts we send go into the provider ourselves (Android only does that for
 *    non-default apps): as sent, turned into failed by {@link SentReceiver} on an error.
 *  - {@link WapPushReceiver}: picture / group messages (MMS) can't be downloaded yet: a
 *    notification says one arrived.
 *  - {@link RespondService}: "reply with a message" when declining a call.
 *  - The "send a text to …" activity is an alias of CompositorActivity (opens the conversation).
 */
public final class EnzSms {
    private static final String TAG = "EnzSms";
    static final String CHANNEL = "sms";
    /** Notification extra: the shell shows / routes it as this app (not "Compositor App") */
    static final String EXTRA_ENZ_APP = "enz_app";

    private EnzSms() {}

    // ── Incoming ────────────────────────────────────────────────────────────────────────────

    public static final class DeliverReceiver extends BroadcastReceiver {
        @Override
        public void onReceive(Context ctx, Intent intent) {
            if (!Telephony.Sms.Intents.SMS_DELIVER_ACTION.equals(intent.getAction())) return;
            SmsMessage[] parts = Telephony.Sms.Intents.getMessagesFromIntent(intent);
            if (parts == null || parts.length == 0) return;
            StringBuilder body = new StringBuilder();
            for (SmsMessage m : parts) {
                if (m != null && m.getMessageBody() != null) body.append(m.getMessageBody());
            }
            SmsMessage first = parts[0];
            String from = first.getDisplayOriginatingAddress();
            if (from == null) from = "";
            int sub = intent.getIntExtra(SubscriptionManager.EXTRA_SUBSCRIPTION_INDEX,
                    intent.getIntExtra("subscription", -1));

            ContentValues v = new ContentValues();
            v.put(Telephony.Sms.ADDRESS, from);
            v.put(Telephony.Sms.BODY, body.toString());
            v.put(Telephony.Sms.DATE, System.currentTimeMillis());
            v.put(Telephony.Sms.DATE_SENT, first.getTimestampMillis());
            v.put(Telephony.Sms.READ, 0);
            v.put(Telephony.Sms.SEEN, 0);
            v.put(Telephony.Sms.TYPE, Telephony.Sms.MESSAGE_TYPE_INBOX);
            if (sub >= 0) v.put(Telephony.Sms.SUBSCRIPTION_ID, sub);
            if (first.getServiceCenterAddress() != null) {
                v.put(Telephony.Sms.SERVICE_CENTER, first.getServiceCenterAddress());
            }
            try {
                ctx.getContentResolver().insert(Telephony.Sms.Inbox.CONTENT_URI, v);
            } catch (Exception e) {
                Log.w(TAG, "store incoming: " + e);
            }
            Log.i(TAG, "text received (" + parts.length + " part(s), sub " + sub + ")");
            notifyText(ctx, from, body.toString());
            CompositorActivity.shellGesture("sms_received");
        }
    }

    public static final class WapPushReceiver extends BroadcastReceiver {
        @Override
        public void onReceive(Context ctx, Intent intent) {
            // a picture / group message waits on the carrier's MMSC: fetch and store it
            EnzMms.onWapPush(ctx, intent);
        }
    }

    /** Notification for a text from `from` (one per conversation, replaced by newer texts) */
    static void notifyText(Context ctx, String from, String body) {
        post(ctx, notificationId(from), from, body);
    }

    static int notificationId(String address) {
        String d = address.replaceAll("[^0-9]", "");
        if (d.length() > 9) d = d.substring(d.length() - 9);
        return ("sms:" + (d.isEmpty() ? address : d)).hashCode();
    }

    private static void post(Context ctx, int id, String title, String text) {
        try {
            NotificationManager nm = ctx.getSystemService(NotificationManager.class);
            if (nm.getNotificationChannel(CHANNEL) == null) {
                NotificationChannel ch = new NotificationChannel(
                        CHANNEL, "Messages", NotificationManager.IMPORTANCE_HIGH);
                nm.createNotificationChannel(ch);
            }
            Notification.Builder b = new Notification.Builder(ctx, CHANNEL)
                    .setSmallIcon(android.R.drawable.sym_action_chat)
                    .setContentTitle(title)
                    .setContentText(text)
                    .setCategory(Notification.CATEGORY_MESSAGE)
                    .setAutoCancel(true)
                    .setWhen(System.currentTimeMillis())
                    .setShowWhen(true);
            b.getExtras().putString(EXTRA_ENZ_APP, "Messages");
            nm.notify(id, b.build());
        } catch (Exception e) {
            Log.w(TAG, "notify: " + e);
        }
    }

    /**
     * The conversation with `address` was opened: its texts are read, its notification goes.
     * Numbers are compared like the phone does (+353 89… == 089…).
     */
    static void markRead(Context ctx, String address) {
        try {
            ctx.getSystemService(NotificationManager.class).cancel(notificationId(address));
        } catch (Exception ignored) {}
        try (Cursor c = ctx.getContentResolver().query(Telephony.Sms.Inbox.CONTENT_URI,
                new String[]{Telephony.Sms._ID, Telephony.Sms.ADDRESS},
                Telephony.Sms.READ + "=0", null, null)) {
            if (c == null) return;
            while (c.moveToNext()) {
                String a = c.getString(1);
                if (a != null && PhoneNumberUtils.compare(a, address)) {
                    ContentValues v = new ContentValues();
                    v.put(Telephony.Sms.READ, 1);
                    v.put(Telephony.Sms.SEEN, 1);
                    ctx.getContentResolver().update(
                            Uri.withAppendedPath(Telephony.Sms.CONTENT_URI, c.getString(0)), v, null, null);
                }
            }
        } catch (Exception e) {
            Log.w(TAG, "markRead: " + e);
        }
    }

    // ── Outgoing ────────────────────────────────────────────────────────────────────────────

    /** Send from SIM `subId` (< 0: Android's default SMS SIM). "" when handed to the radio. */
    static String send(Context ctx, int subId, String number, String body) {
        try {
            SmsManager mgr = ctx.getSystemService(SmsManager.class);
            if (subId >= 0) mgr = mgr.createForSubscriptionId(subId);
            int sub = subId >= 0 ? subId : SubscriptionManager.getDefaultSmsSubscriptionId();
            // Stored as sent right away (the conversation shows it; this provider drops rows
            // written to the outbox), marked failed if the radio reports an error
            Uri row = null;
            if (isDefaultSmsApp(ctx)) {
                ContentValues v = new ContentValues();
                v.put(Telephony.Sms.ADDRESS, number);
                v.put(Telephony.Sms.BODY, body);
                v.put(Telephony.Sms.DATE, System.currentTimeMillis());
                v.put(Telephony.Sms.READ, 1);
                v.put(Telephony.Sms.SEEN, 1);
                v.put(Telephony.Sms.TYPE, Telephony.Sms.MESSAGE_TYPE_SENT);
                if (sub >= 0) v.put(Telephony.Sms.SUBSCRIPTION_ID, sub);
                row = ctx.getContentResolver().insert(Telephony.Sms.Sent.CONTENT_URI, v);
            }
            ArrayList<String> parts = mgr.divideMessage(body);
            ArrayList<PendingIntent> sent = new ArrayList<>();
            for (int i = 0; i < parts.size(); i++) {
                Intent it = new Intent(ctx, SentReceiver.class);
                if (row != null) it.setData(row);
                it.putExtra("last", i == parts.size() - 1);
                sent.add(PendingIntent.getBroadcast(ctx, (int) (System.nanoTime() & 0x7fffffff) + i, it,
                        PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_ONE_SHOT));
            }
            if (parts.size() > 1) {
                mgr.sendMultipartTextMessage(number, null, parts, sent, null);
            } else {
                mgr.sendTextMessage(number, null, body, sent.get(0), null);
            }
            Log.i(TAG, "handed " + parts.size() + " part(s) to sub " + subId + (row != null ? ", stored " + row : ", not stored"));
            return "";
        } catch (Exception e) {
            Log.w(TAG, "send: " + e);
            return String.valueOf(e.getMessage());
        }
    }

    /** We hold the SMS role (Telephony.Sms.getDefaultSmsPackage answered null here) */
    static boolean isDefaultSmsApp(Context ctx) {
        try {
            android.app.role.RoleManager rm = ctx.getSystemService(android.app.role.RoleManager.class);
            return rm != null && rm.isRoleHeld(android.app.role.RoleManager.ROLE_SMS);
        } catch (Exception e) {
            return ctx.getPackageName().equals(Telephony.Sms.getDefaultSmsPackage(ctx));
        }
    }

    /** Radio result for a sent part: the provider row becomes sent / failed */
    public static final class SentReceiver extends BroadcastReceiver {
        @Override
        public void onReceive(Context ctx, Intent intent) {
            Uri row = intent.getData();
            boolean ok = getResultCode() == Activity.RESULT_OK;
            Log.i(TAG, "send result: " + (ok ? "sent" : "failed (" + getResultCode() + ")"));
            if (row == null) return;
            // a failed part fails the text (it is stored as sent already)
            if (!ok) {
                ContentValues v = new ContentValues();
                v.put(Telephony.Sms.TYPE, Telephony.Sms.MESSAGE_TYPE_FAILED);
                try {
                    ctx.getContentResolver().update(row, v, null, null);
                } catch (Exception e) {
                    Log.w(TAG, "update sent row: " + e);
                }
                CompositorActivity.shellGesture("sms_received");
            }
        }
    }

    // ── Quick reply when declining a call ───────────────────────────────────────────────────

    public static final class RespondService extends Service {
        @Override
        public int onStartCommand(Intent intent, int flags, int startId) {
            try {
                if (intent != null && intent.getData() != null) {
                    String number = intent.getData().getSchemeSpecificPart();
                    String text = intent.getStringExtra(Intent.EXTRA_TEXT);
                    if (number != null && text != null && !text.isEmpty()) {
                        send(this, -1, number, text);
                    }
                }
            } catch (Exception e) {
                Log.w(TAG, "respond via message: " + e);
            }
            stopSelf(startId);
            return START_NOT_STICKY;
        }

        @Override
        public IBinder onBind(Intent intent) {
            return null;
        }
    }
}
