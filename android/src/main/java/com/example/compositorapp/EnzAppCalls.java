package com.example.compositorapp;

import android.app.ActivityOptions;
import android.app.Notification;
import android.app.PendingIntent;
import android.app.Person;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.os.Build;
import android.os.Bundle;
import android.os.PowerManager;
import android.service.notification.StatusBarNotification;
import android.util.Log;
import java.util.regex.Pattern;
import org.json.JSONObject;

/**
 * Calls of Android apps that ring through a notification only (no Telecom ConnectionService):
 * Android 12's call-style notifications (Notification.CallStyle: incoming / ongoing, with Answer,
 * Decline and Hang up), and older call notifications (category "call", Answer / Decline actions).
 * They go on the shell's call screen like phone calls: the screen wakes, Answer / Decline fire the
 * app's own actions, and answering opens the app's call screen in the shell's Android frame (the
 * app controls such a call itself). Calls an app places through Telecom (self-managed: WhatsApp,
 * Signal, Telegram…) come through EnzInCallService instead; their notification only doubles them.
 */
final class EnzAppCalls {
    private static final String TAG = "EnzAppCalls";
    private static final String CALL_STYLE = "android.app.Notification$CallStyle";
    private static final Pattern ANSWER = Pattern.compile("(?i).*\\b(answer|accept|pick up)\\b.*");
    private static final Pattern DECLINE = Pattern.compile("(?i).*\\b(decline|reject|dismiss|ignore)\\b.*");
    private static final Pattern HANG_UP = Pattern.compile("(?i).*\\b(hang ?up|end call|end|leave)\\b.*");

    static final class AppCall {
        String key;
        String pkg;
        String label;
        String component;
        String name;
        boolean ringing;
        long since;
        PendingIntent answer;
        PendingIntent decline;
        PendingIntent hangUp;
    }

    private static volatile AppCall sCall;
    private static volatile boolean sPublished;
    private static PowerManager.WakeLock sWake;

    private EnzAppCalls() {}

    /** The call a notification announces, or null */
    @SuppressWarnings("deprecation")
    static AppCall parse(Context c, StatusBarNotification sbn) {
        if (c.getPackageName().equals(sbn.getPackageName())) return null;
        Notification n = sbn.getNotification();
        if (n == null || n.extras == null) return null;
        Bundle ex = n.extras;
        AppCall a = new AppCall();
        if (CALL_STYLE.equals(ex.getString(Notification.EXTRA_TEMPLATE))) {
            int type = ex.getInt(Notification.EXTRA_CALL_TYPE, 0);
            a.answer = ex.getParcelable(Notification.EXTRA_ANSWER_INTENT);
            a.decline = ex.getParcelable(Notification.EXTRA_DECLINE_INTENT);
            a.hangUp = ex.getParcelable(Notification.EXTRA_HANG_UP_INTENT);
            // 1 incoming, 2 ongoing, 3 screening (treated as incoming)
            if (type == 2) a.ringing = false;
            else if (type == 1 || type == 3) a.ringing = true;
            else a.ringing = a.answer != null;
            Person p = ex.getParcelable(Notification.EXTRA_CALL_PERSON);
            if (p != null && p.getName() != null) a.name = p.getName().toString();
        } else if (Notification.CATEGORY_CALL.equals(n.category)
                && (n.flags & Notification.FLAG_ONGOING_EVENT) != 0 && n.actions != null) {
            // an older call notification: its actions by what they say
            for (Notification.Action act : n.actions) {
                String t = act.title != null ? act.title.toString() : "";
                if (a.answer == null && ANSWER.matcher(t).matches()) a.answer = act.actionIntent;
                else if (a.decline == null && DECLINE.matcher(t).matches()) a.decline = act.actionIntent;
                else if (a.hangUp == null && HANG_UP.matcher(t).matches()) a.hangUp = act.actionIntent;
            }
            if (a.answer != null && a.decline != null) a.ringing = true;
            else if (a.hangUp != null) a.ringing = false;
            else return null;
        } else {
            return null;
        }
        if (a.name == null || a.name.isEmpty()) {
            CharSequence t = ex.getCharSequence(Notification.EXTRA_TITLE);
            a.name = t != null ? t.toString() : "";
        }
        a.key = sbn.getKey();
        a.pkg = sbn.getPackageName();
        PackageManager pm = c.getPackageManager();
        try {
            a.label = pm.getApplicationLabel(pm.getApplicationInfo(a.pkg, 0)).toString();
        } catch (Exception e) {
            a.label = a.pkg;
        }
        Intent launch = pm.getLaunchIntentForPackage(a.pkg);
        a.component = launch != null && launch.getComponent() != null
                ? launch.getComponent().flattenToShortString() : "";
        a.since = n.when > 0 && n.when <= System.currentTimeMillis() ? n.when : System.currentTimeMillis();
        return a;
    }

    /** Whether the shell's list leaves this notification out: an incoming call the call screen shows */
    static boolean onCallScreen(Context c, StatusBarNotification sbn) {
        AppCall a = parse(c, sbn);
        if (a == null || !a.ringing) return false;
        AppCall cur = sCall;
        return EnzInCallService.hasAppCall(a.pkg) || (cur != null && cur.key.equals(a.key));
    }

    /** A notification was posted or changed */
    static synchronized void posted(Context c, StatusBarNotification sbn) {
        AppCall a = parse(c, sbn);
        AppCall cur = sCall;
        if (a == null) {
            // (the same notification turned into something else: the call is over)
            if (cur != null && cur.key.equals(sbn.getKey())) ended(c);
            return;
        }
        // a call the app placed through Telecom is on the call screen already
        if (EnzInCallService.hasAppCall(a.pkg)) return;
        // one at a time: a ringing call doesn't push an ongoing one off the screen
        if (cur != null && !cur.key.equals(a.key) && !cur.ringing && a.ringing) return;
        boolean newlyRinging = a.ringing && (cur == null || !cur.key.equals(a.key) || !cur.ringing);
        if (cur != null && cur.key.equals(a.key) && !a.ringing && cur.ringing) {
            // answered (in the app or here): the call runs from now
            a.since = System.currentTimeMillis();
        } else if (cur != null && cur.key.equals(a.key) && !cur.ringing) {
            a.since = cur.since;
        }
        sCall = a;
        Log.i(TAG, (a.ringing ? "ringing: " : "ongoing: ") + a.pkg);
        if (newlyRinging) wake(c);
        else releaseWake();
        publish();
    }

    static synchronized void removed(Context c, StatusBarNotification sbn) {
        AppCall cur = sCall;
        if (cur != null && cur.key.equals(sbn.getKey())) ended(c);
    }

    private static void ended(Context c) {
        Log.i(TAG, "ended");
        sCall = null;
        releaseWake();
        publish();
    }

    /** What the call screen shows when Telecom has no call: this app's call, else nothing */
    static void publish() {
        if (EnzInCallService.hasCall()) return;
        AppCall a = sCall;
        if (a == null) {
            if (sPublished) {
                sPublished = false;
                CompositorActivity.notifyCallState("idle", "", "", false, false, "{}");
            }
            return;
        }
        JSONObject o = new JSONObject();
        try {
            o.put("app", a.label);
            o.put("app_package", a.pkg);
            o.put("app_component", a.component);
            o.put("kind", "notification");
            o.put("notif_key", a.key);
            o.put("connected_ms", a.ringing ? 0 : a.since);
        } catch (Exception ignored) {}
        sPublished = true;
        CompositorActivity.notifyCallState(a.ringing ? "ringing" : "active", "", a.name, false, false, o.toString());
    }

    static boolean hasCall() {
        return sCall != null;
    }

    /** The call screen's Answer: the app's own, then its call screen in the shell's frame */
    static void answer() {
        AppCall a = sCall;
        if (a == null || !a.ringing) return;
        send(a.answer);
        openApp(a);
    }

    /** Decline (ringing) or Hang up; without a Hang up action, the app's own screen to end it */
    static void hangUp() {
        AppCall a = sCall;
        if (a == null) return;
        if (a.ringing && a.decline != null) {
            send(a.decline);
        } else if (!a.ringing && a.hangUp != null) {
            send(a.hangUp);
        } else {
            openApp(a);
        }
    }

    /** The app's call screen (its notification's tap) in the shell's Android frame */
    static void openApp(AppCall a) {
        if (a.component.isEmpty()) return;
        CompositorActivity.shellGesture("open_app_call:" + a.component + " " + a.key);
    }

    private static void send(PendingIntent pi) {
        if (pi == null) return;
        try {
            ActivityOptions opts = ActivityOptions.makeBasic();
            if (Build.VERSION.SDK_INT >= 34) {
                opts.setPendingIntentBackgroundActivityStartMode(ActivityOptions.MODE_BACKGROUND_ACTIVITY_START_ALLOWED);
            }
            pi.send(null, 0, null, null, null, null, opts.toBundle());
        } catch (Exception e) {
            Log.w(TAG, "action: " + e);
        }
    }

    /** Ringing: the screen on and the shell in front (as for a phone call) */
    private static void wake(Context c) {
        try {
            releaseWake();
            PowerManager pm = c.getSystemService(PowerManager.class);
            @SuppressWarnings("deprecation")
            int flags = PowerManager.SCREEN_BRIGHT_WAKE_LOCK | PowerManager.ACQUIRE_CAUSES_WAKEUP;
            sWake = pm.newWakeLock(flags, "enzui:AppCallWake");
            sWake.acquire(60_000L);
            Intent i = new Intent(c, CompositorActivity.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK
                    | Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_REORDER_TO_FRONT);
            c.startActivity(i);
        } catch (Exception e) {
            Log.w(TAG, "wake: " + e);
        }
    }

    private static void releaseWake() {
        PowerManager.WakeLock w = sWake;
        if (w != null && w.isHeld()) {
            try { w.release(); } catch (Exception ignored) {}
        }
    }
}
