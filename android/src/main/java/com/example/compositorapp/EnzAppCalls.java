package com.example.compositorapp;

import android.app.ActivityOptions;
import android.app.Notification;
import android.app.PendingIntent;
import android.app.Person;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.media.AudioDeviceInfo;
import android.media.AudioManager;
import android.os.Build;
import android.os.Bundle;
import android.os.PowerManager;
import android.provider.CallLog;
import android.service.notification.StatusBarNotification;
import android.util.Log;
import java.util.HashSet;
import java.util.Set;
import java.util.regex.Pattern;
import org.json.JSONObject;

/**
 * Calls of Android apps that ring through a notification only (no Telecom ConnectionService):
 * Android 12's call-style notifications (Notification.CallStyle: incoming / ongoing, with Answer,
 * Decline and Hang up), older call notifications (category "call" with Answer / Decline actions),
 * and the oldest kind, a call notification with only a full-screen intent (the app's ringing
 * screen). They go on the shell's call screen like phone calls: the screen wakes, Answer / Decline
 * fire the app's own actions (an action that opens the app's screen opens it in the shell's Android
 * frame), mute and speaker go through Android's audio (the microphone, the call audio's route), and
 * the call is logged in the call history when it ends (EnzCallLog). Answering shows the app's call
 * screen in the frame (the green "Call" chip goes back to the call screen). Calls an app places through Telecom (self-managed: WhatsApp, Signal, Telegram…)
 * come through EnzInCallService instead; their notification only doubles them.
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
        /** The app's ringing screen (its notification's full-screen intent) */
        PendingIntent fullScreen;
        // the call's life, for the call history
        boolean incoming;
        boolean answered;
        boolean declined;
        long firstSeen;
    }

    private static volatile AppCall sCall;
    private static volatile boolean sPublished;
    private static PowerManager.WakeLock sWake;
    /** Calls declined here that only the app can end (no Decline action): not shown again */
    private static final Set<String> sDismissed = new HashSet<>();
    /** An Answer that opens the app's screen, waiting for the shell's frame (key, intent) */
    private static String sAnswerKey;
    private static PendingIntent sAnswerActivity;
    private static volatile boolean sMuted;
    private static volatile boolean sSpeaker;
    private static Context sContext;

    private EnzAppCalls() {}

    /** The call a notification announces, or null */
    @SuppressWarnings("deprecation")
    static AppCall parse(Context c, StatusBarNotification sbn) {
        if (c.getPackageName().equals(sbn.getPackageName())) return null;
        Notification n = sbn.getNotification();
        if (n == null || n.extras == null) return null;
        Bundle ex = n.extras;
        AppCall a = new AppCall();
        a.fullScreen = n.fullScreenIntent;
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
                && (n.flags & Notification.FLAG_ONGOING_EVENT) != 0) {
            // an older call notification: its actions by what they say
            if (n.actions != null) {
                for (Notification.Action act : n.actions) {
                    String t = act.title != null ? act.title.toString() : "";
                    if (a.answer == null && ANSWER.matcher(t).matches()) a.answer = act.actionIntent;
                    else if (a.decline == null && DECLINE.matcher(t).matches()) a.decline = act.actionIntent;
                    else if (a.hangUp == null && HANG_UP.matcher(t).matches()) a.hangUp = act.actionIntent;
                }
            }
            if (a.answer != null) a.ringing = true;
            else if (a.hangUp != null) a.ringing = false;
            // the oldest kind: only the app's ringing screen
            else if (a.fullScreen != null) a.ringing = true;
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
        a.label = EnzCallLog.label(c, a.pkg);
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
        sContext = c.getApplicationContext();
        AppCall a = parse(c, sbn);
        AppCall cur = sCall;
        if (a == null) {
            // (the same notification turned into something else: the call is over)
            if (cur != null && cur.key.equals(sbn.getKey())) ended(c);
            return;
        }
        // a call the app placed through Telecom is on the call screen already (and logged there)
        if (EnzInCallService.hasAppCall(a.pkg)) return;
        if (sDismissed.contains(a.key)) return;
        // one at a time: a ringing call doesn't push an ongoing one off the screen
        if (cur != null && !cur.key.equals(a.key) && !cur.ringing && a.ringing) return;
        boolean same = cur != null && cur.key.equals(a.key);
        boolean newlyRinging = a.ringing && (!same || !cur.ringing);
        if (same) {
            a.incoming = cur.incoming;
            a.answered = cur.answered;
            a.declined = cur.declined;
            a.firstSeen = cur.firstSeen;
            a.since = cur.since;
            if (!a.ringing && cur.ringing) {
                // answered (in the app or here): the call runs from now
                a.answered = true;
                a.since = System.currentTimeMillis();
            }
        } else {
            // (a call first seen in progress — placed in the app, or enzUI restarted — runs from
            // its notification's time)
            a.incoming = a.ringing;
            a.firstSeen = a.ringing ? System.currentTimeMillis() : a.since;
        }
        sCall = a;
        Log.i(TAG, (a.ringing ? "ringing: " : "ongoing: ") + a.pkg);
        if (newlyRinging) wake(c);
        else releaseWake();
        publish();
    }

    static synchronized void removed(Context c, StatusBarNotification sbn) {
        sDismissed.remove(sbn.getKey());
        AppCall cur = sCall;
        if (cur != null && cur.key.equals(sbn.getKey())) ended(c);
    }

    private static void ended(Context c) {
        AppCall a = sCall;
        Log.i(TAG, "ended");
        sCall = null;
        releaseWake();
        resetAudio(c);
        if (a != null) log(c, a);
        publish();
    }

    /** The call in the call history, as the app's ("WhatsApp audio") */
    private static void log(Context c, AppCall a) {
        long now = System.currentTimeMillis();
        int type;
        long secs = 0;
        if (a.incoming && !a.answered) {
            type = a.declined ? CallLog.Calls.REJECTED_TYPE : CallLog.Calls.MISSED_TYPE;
        } else {
            type = a.incoming ? CallLog.Calls.INCOMING_TYPE : CallLog.Calls.OUTGOING_TYPE;
            secs = (now - a.since) / 1000;
        }
        EnzCallLog.add(c, a.pkg + "/" + EnzCallLog.NOTIFICATION_ACCOUNT, "", "", a.name, type, a.firstSeen, secs);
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
        CompositorActivity.notifyCallState(a.ringing ? "ringing" : "active", "", a.name, sMuted, sSpeaker, o.toString());
    }

    static boolean hasCall() {
        return sCall != null;
    }

    /**
     * The call screen's Answer: the app's own. An Answer that opens the app's screen (or a call with
     * only a ringing screen) opens there, in the shell's frame; else the app's screen follows in the frame.
     */
    static synchronized void answer() {
        AppCall a = sCall;
        if (a == null || !a.ringing) return;
        PendingIntent pi = a.answer != null ? a.answer : a.fullScreen;
        if (pi != null && Build.VERSION.SDK_INT >= 31 && pi.isActivity()) {
            sAnswerKey = a.key;
            sAnswerActivity = pi;
            openApp(a, true);
            return;
        }
        send(pi, -1);
        // the app's call screen (video, its own controls) in the frame: an app opening it itself
        // would land on Android's display, under the shell
        openApp(a, false);
    }

    /** Decline (ringing) or Hang up; without the action, the app's own screen to end it */
    static synchronized void hangUp() {
        AppCall a = sCall;
        if (a == null) return;
        if (a.ringing && a.decline != null) {
            a.declined = true;
            send(a.decline, -1);
        } else if (a.ringing) {
            // no Decline: the call screen lets it go (the app rings on until the caller gives up)
            a.declined = true;
            sDismissed.add(a.key);
            Context c = sContext;
            if (c != null) ended(c);
        } else if (a.hangUp != null) {
            send(a.hangUp, -1);
        } else {
            openApp(a, false);
        }
    }

    /**
     * EnzNotificationListener.openKey: the frame for `key` is up on `display`. An Answer waiting to
     * open the app's screen opens there (true); else the notification's own tap does (false).
     */
    static synchronized boolean openPendingAnswer(String key, int display) {
        if (sAnswerActivity == null || !key.equals(sAnswerKey)) return false;
        PendingIntent pi = sAnswerActivity;
        sAnswerActivity = null;
        sAnswerKey = null;
        send(pi, display);
        return true;
    }

    /**
     * The app's call screen (its notification's tap) in the shell's Android frame. `answering`: the
     * call is answered only there (the shell asks to unlock first when locked); else the shell may
     * keep its call screen (on the lock screen the app isn't shown)
     */
    static void openApp(AppCall a, boolean answering) {
        if (a.component.isEmpty()) return;
        CompositorActivity.shellGesture("open_app_call:" + a.component + " " + a.key + (answering ? " answer" : " show"));
    }

    // ── Mute and speaker: Android's audio, for whichever app is in a call ──

    static void setMuted(boolean muted) {
        Context c = sContext;
        if (c == null || sCall == null) return;
        AudioManager am = c.getSystemService(AudioManager.class);
        am.setMicrophoneMute(muted);
        sMuted = am.isMicrophoneMute();
        publish();
    }

    static void setSpeaker(boolean on) {
        Context c = sContext;
        if (c == null || sCall == null) return;
        AudioManager am = c.getSystemService(AudioManager.class);
        boolean ok = false;
        if (on) {
            for (AudioDeviceInfo d : am.getAvailableCommunicationDevices()) {
                if (d.getType() == AudioDeviceInfo.TYPE_BUILTIN_SPEAKER) {
                    ok = am.setCommunicationDevice(d);
                    break;
                }
            }
        } else {
            am.clearCommunicationDevice();
            ok = true;
        }
        sSpeaker = on && ok;
        publish();
    }

    /** The call is over: the microphone and the call audio's route back as they were */
    private static void resetAudio(Context c) {
        if (!sMuted && !sSpeaker) return;
        try {
            AudioManager am = c.getSystemService(AudioManager.class);
            if (sMuted) am.setMicrophoneMute(false);
            if (sSpeaker) am.clearCommunicationDevice();
        } catch (Exception e) {
            Log.w(TAG, "audio reset: " + e);
        }
        sMuted = false;
        sSpeaker = false;
    }

    static boolean muted() { return sMuted; }

    static boolean speaker() { return sSpeaker; }

    private static void send(PendingIntent pi, int display) {
        if (pi == null) return;
        try {
            ActivityOptions opts = ActivityOptions.makeBasic();
            // (an action broadcast doesn't get to start the app's screen on Android's display, over
            // the shell: the screen follows in the frame)
            if (display >= 0) opts.setLaunchDisplayId(display);
            if (display >= 0 && Build.VERSION.SDK_INT >= 34) {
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
            front(c);
            // Android starts the app's own ringing screen (its full-screen intent) on its display
            // when the phone is locked or asleep, over the shell: the shell again in front of it
            // (Answer then brings the app into the frame)
            android.os.Handler h = new android.os.Handler(android.os.Looper.getMainLooper());
            for (long ms : new long[] {800, 2000}) {
                h.postDelayed(() -> {
                    AppCall cur = sCall;
                    if (cur != null && cur.ringing) front(c);
                }, ms);
            }
        } catch (Exception e) {
            Log.w(TAG, "wake: " + e);
        }
    }

    private static void front(Context c) {
        try {
            Intent i = new Intent(c, CompositorActivity.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK
                    | Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_REORDER_TO_FRONT);
            c.startActivity(i);
        } catch (Exception e) {
            Log.w(TAG, "front: " + e);
        }
    }

    private static void releaseWake() {
        PowerManager.WakeLock w = sWake;
        if (w != null && w.isHeld()) {
            try { w.release(); } catch (Exception ignored) {}
        }
    }
}
