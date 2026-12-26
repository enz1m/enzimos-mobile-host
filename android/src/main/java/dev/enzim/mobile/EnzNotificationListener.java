package dev.enzim.mobile;

import android.app.Notification;
import android.app.role.RoleManager;
import android.content.Intent;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageManager;
import android.os.Bundle;
import android.service.notification.NotificationListenerService;
import android.service.notification.StatusBarNotification;
import android.util.Log;
import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Event-driven Android NotificationListenerService for enzimOS Mobile.
 *
 * Replaces periodic `dumpsys notification` polling with 0%-idle-CPU live callbacks,
 * resolves human-readable app labels via PackageManager, and supports real
 * swipe-to-dismiss via cancelNotification(key).
 */
public class EnzNotificationListener extends NotificationListenerService {
    private static final String TAG = "EnzNotifListener";
    private static volatile EnzNotificationListener sInstance;

    public static boolean isConnected() {
        return sInstance != null;
    }

    @Override
    public void onListenerConnected() {
        super.onListenerConnected();
        sInstance = this;
        Log.i(TAG, "NotificationListener connected (0%-polling live mode)");
        // a call already ringing / going on in an app (the shell restarted meanwhile)
        try {
            StatusBarNotification[] active = getActiveNotifications();
            if (active != null) for (StatusBarNotification sbn : active) EnzAppCalls.posted(this, sbn);
        } catch (Exception ignored) {}
        pushAll();
    }

    @Override
    public void onListenerDisconnected() {
        super.onListenerDisconnected();
        if (sInstance == this) {
            sInstance = null;
        }
    }

    @Override
    public void onNotificationPosted(StatusBarNotification sbn) {
        EnzAppCalls.posted(this, sbn);
        pushAll();
    }

    @Override
    public void onNotificationRemoved(StatusBarNotification sbn) {
        EnzAppCalls.removed(this, sbn);
        pushAll();
    }

    /** The stock Phone and Messages apps while enzimOS holds their role: their notifications (voicemail,
     *  texts) double what enzimOS shows itself */
    private static final java.util.List<String> STOCK_DIALERS = java.util.Arrays.asList(
            "com.android.dialer", "com.google.android.dialer");
    private static final java.util.List<String> STOCK_SMS = java.util.Arrays.asList(
            "com.android.messaging", "com.google.android.apps.messaging");

    /**
     * Android's notices that mean nothing on enzimOS: LineageOS's Trust ("Discover Trust" and its
     * warnings: about Android's own settings screens, which enzimOS replaces). Left out of the shell's
     * list and dismissed on Android's side. (package, channel)
     */
    private static final String[][] NOT_FOR_ENZUI = {
        {"android", "TrustInterface"},
    };

    static boolean notForEnzui(StatusBarNotification sbn) {
        String ch = sbn.getNotification() != null ? sbn.getNotification().getChannelId() : null;
        for (String[] r : NOT_FOR_ENZUI) {
            if (r[0].equals(sbn.getPackageName()) && r[1].equals(ch)) return true;
        }
        return false;
    }

    private boolean replacedByEnzui(String pkg, RoleManager roles) {
        if (roles == null || android.os.Build.VERSION.SDK_INT < 29) return false;
        try {
            if (STOCK_DIALERS.contains(pkg)) return roles.isRoleHeld(RoleManager.ROLE_DIALER);
            if (STOCK_SMS.contains(pkg)) return roles.isRoleHeld(RoleManager.ROLE_SMS);
        } catch (Exception ignored) {}
        return false;
    }

    private void pushAll() {
        try {
            StatusBarNotification[] active = getActiveNotifications();
            JSONArray arr = new JSONArray();
            PackageManager pm = getPackageManager();
            // importance and channel as Android ranks them now (the user's own changes included)
            RankingMap ranking = null;
            try { ranking = getCurrentRanking(); } catch (Exception ignored) {}
            Ranking rk = new Ranking();
            RoleManager roles = android.os.Build.VERSION.SDK_INT >= 29
                    ? getSystemService(RoleManager.class) : null;
            if (active != null) {
                for (StatusBarNotification sbn : active) {
                    if (arr.length() >= 16) break;
                    Notification n = sbn.getNotification();
                    if (n == null || n.extras == null) continue;
                    if (replacedByEnzui(sbn.getPackageName(), roles)) continue;
                    if (notForEnzui(sbn)) {
                        if (sbn.isClearable()) {
                            try { cancelNotification(sbn.getKey()); } catch (Exception ignored) {}
                        }
                        continue;
                    }
                    // an app's incoming call: the call screen shows it
                    if (EnzAppCalls.onCallScreen(this, sbn)) continue;
                    Bundle ex = n.extras;
                    CharSequence titleCs = ex.getCharSequence(Notification.EXTRA_TITLE);
                    CharSequence textCs = ex.getCharSequence(Notification.EXTRA_BIG_TEXT);
                    if (textCs == null || textCs.length() == 0) textCs = ex.getCharSequence(Notification.EXTRA_TEXT);
                    String title = titleCs != null ? titleCs.toString().trim() : "";
                    String text = textCs != null ? textCs.toString().trim() : "";
                    boolean blank = title.isEmpty() && text.isEmpty();
                    // An empty group summary is Android's bundling record, not a notification
                    if (blank && (n.flags & Notification.FLAG_GROUP_SUMMARY) != 0) continue;
                    // A custom-drawn one (timers, media, navigation: no title / text in its extras)
                    // still belongs in the list, as on Android
                    if (blank && n.contentView == null && n.bigContentView == null && n.contentIntent == null) continue;

                    String appLabel = sbn.getPackageName();
                    try {
                        ApplicationInfo ai = pm.getApplicationInfo(sbn.getPackageName(), 0);
                        CharSequence lbl = pm.getApplicationLabel(ai);
                        if (lbl != null && lbl.length() > 0) {
                            appLabel = lbl.toString();
                        }
                    } catch (Exception ignored) {}
                    // Our own notifications say which enzimOS app they belong to (EnzSms: Messages)
                    String enzApp = ex.getString(EnzSms.EXTRA_ENZ_APP);
                    if (enzApp != null && getPackageName().equals(sbn.getPackageName())) {
                        appLabel = enzApp;
                    }

                    if (blank) {
                        CharSequence sub = ex.getCharSequence(Notification.EXTRA_SUB_TEXT);
                        title = appLabel;
                        text = sub != null && sub.length() > 0 ? sub.toString() : "Tap to open";
                    }
                    JSONObject obj = new JSONObject();
                    obj.put("app", appLabel);
                    obj.put("title", title.isEmpty() ? appLabel : title);
                    obj.put("text", text);
                    int max = ex.getInt(Notification.EXTRA_PROGRESS_MAX, 0);
                    if (max > 0 && !ex.getBoolean(Notification.EXTRA_PROGRESS_INDETERMINATE, false)) {
                        long value = ex.getInt(Notification.EXTRA_PROGRESS, 0);
                        obj.put("progress", Math.max(0, Math.min(100, value * 100 / max)));
                    }
                    obj.put("when", sbn.getPostTime() / 1000);
                    obj.put("key", sbn.getKey());
                    obj.put("clearable", sbn.isClearable());
                    // what the shell's notification settings go by (Settings → Notifications): the
                    // package, its channel (Android's category), how important Android ranks it
                    // (1 min, 2 low = silent, 3 default, 4 high; 0 unknown) and whether a tap has
                    // anything to open
                    obj.put("pkg", sbn.getPackageName());
                    obj.put("app_label", appLabel);
                    obj.put("has_intent", n.contentIntent != null);
                    String chId = n.getChannelId();
                    obj.put("channel", chId != null ? chId : "");
                    // its buttons (Reply, Mark as read …): a reply one takes text (RemoteInput)
                    if (n.actions != null) {
                        JSONArray acts = new JSONArray();
                        for (int ai = 0; ai < n.actions.length && acts.length() < 3; ai++) {
                            Notification.Action a = n.actions[ai];
                            if (a == null || a.title == null || a.actionIntent == null) continue;
                            JSONObject ao = new JSONObject();
                            ao.put("index", ai);
                            ao.put("title", a.title.toString());
                            android.app.RemoteInput[] ris = a.getRemoteInputs();
                            boolean reply = false;
                            if (ris != null) for (android.app.RemoteInput ri : ris) reply |= ri.getAllowFreeFormInput();
                            ao.put("reply", reply);
                            acts.put(ao);
                        }
                        if (acts.length() > 0) obj.put("actions", acts);
                    }
                    if (ranking != null && ranking.getRanking(sbn.getKey(), rk)) {
                        obj.put("importance", rk.getImportance());
                        android.app.NotificationChannel ch = rk.getChannel();
                        CharSequence chName = ch != null ? ch.getName() : null;
                        if (chName != null) obj.put("channel_name", chName.toString());
                    }
                    arr.put(obj);
                }
            }
            CompositorActivity.notifyNotificationsJson(arr.toString());
        } catch (Exception e) {
            Log.w(TAG, "pushAll failed: " + e.getMessage());
        }
    }

    /** Dismiss one notification on Android (swipe / ✕ in the shell), like the system shade */
    public static void dismissKey(String key) {
        EnzNotificationListener inst = sInstance;
        if (inst != null && key != null && !key.isEmpty()) {
            try { inst.cancelNotification(key); } catch (Exception e) {
                Log.w(TAG, "cancelNotification failed: " + e.getMessage());
            }
        }
    }

    /**
     * A tap on an Android notification in the shell: send its content intent, launched on
     * `displayId` (the virtual display the shell's Android frame shows) so the app opens inside
     * enzimOS, at the screen the notification points to. Auto-cancel notifications go away, as on
     * Android. `displayId` < 0: Android's default display.
     */
    static org.json.JSONObject openKey(android.content.Context c, String key, int displayId) throws Exception {
        EnzNotificationListener inst = sInstance;
        if (inst == null || key == null || key.isEmpty()) return EnzServices.fail("notification listener not running");
        // the app already open on Android's own display (its ringing screen…): into the frame
        String[] keyParts = key.split("\\|");
        if (displayId >= 0 && keyParts.length > 1) EnzApps.pullTasks(keyParts[1], displayId);
        // an app's Answer that opens its call screen (EnzAppCalls) goes there instead of the tap
        if (displayId >= 0 && EnzAppCalls.openPendingAnswer(key, displayId)) {
            org.json.JSONObject o = EnzServices.ok();
            o.put("package", key.split("\\|").length > 1 ? key.split("\\|")[1] : "");
            return o;
        }
        android.service.notification.StatusBarNotification sbn = null;
        try {
            android.service.notification.StatusBarNotification[] a = inst.getActiveNotifications(new String[]{key});
            if (a != null && a.length > 0) sbn = a[0];
        } catch (Exception e) {
            Log.w(TAG, "getActiveNotifications: " + e.getMessage());
        }
        if (sbn == null) return EnzServices.fail("notification is gone");
        android.app.PendingIntent pi = sbn.getNotification().contentIntent;
        if (pi == null) return EnzServices.fail("notification has no action");
        android.app.ActivityOptions opts = android.app.ActivityOptions.makeBasic();
        if (displayId >= 0) opts.setLaunchDisplayId(displayId);
        if (android.os.Build.VERSION.SDK_INT >= 34) {
            opts.setPendingIntentBackgroundActivityStartMode(android.app.ActivityOptions.MODE_BACKGROUND_ACTIVITY_START_ALLOWED);
        }
        pi.send(c, 0, null, null, null, null, opts.toBundle());
        if ((sbn.getNotification().flags & android.app.Notification.FLAG_AUTO_CANCEL) != 0) {
            try { inst.cancelNotification(key); } catch (Exception ignored) {}
        }
        org.json.JSONObject o = EnzServices.ok();
        o.put("package", sbn.getPackageName());
        return o;
    }

    /**
     * One of an Android notification's buttons, from the shell: its intent sent, with `text` as
     * the answer of a reply button (RemoteInput), as Android's own shade does
     */
    static org.json.JSONObject actionKey(android.content.Context c, String key, int index, String text) throws Exception {
        EnzNotificationListener inst = sInstance;
        if (inst == null || key == null || key.isEmpty()) return EnzServices.fail("notification listener not running");
        android.service.notification.StatusBarNotification[] a = inst.getActiveNotifications(new String[]{key});
        if (a == null || a.length == 0) return EnzServices.fail("notification is gone");
        android.app.Notification n = a[0].getNotification();
        if (n.actions == null || index < 0 || index >= n.actions.length) return EnzServices.fail("no such action");
        android.app.Notification.Action act = n.actions[index];
        android.app.RemoteInput[] ris = act.getRemoteInputs();
        Intent fill = new Intent();
        if (ris != null && ris.length > 0) {
            if (text == null || text.trim().isEmpty()) return EnzServices.fail("empty reply");
            Bundle results = new Bundle();
            for (android.app.RemoteInput ri : ris) {
                if (ri.getAllowFreeFormInput()) results.putCharSequence(ri.getResultKey(), text);
            }
            android.app.RemoteInput.addResultsToIntent(ris, fill, results);
            android.app.RemoteInput.setResultsSource(fill, android.app.RemoteInput.SOURCE_FREE_FORM_INPUT);
        }
        android.app.ActivityOptions opts = android.app.ActivityOptions.makeBasic();
        if (android.os.Build.VERSION.SDK_INT >= 34) {
            opts.setPendingIntentBackgroundActivityStartMode(android.app.ActivityOptions.MODE_BACKGROUND_ACTIVITY_START_ALLOWED);
        }
        act.actionIntent.send(c, 0, fill, null, null, null, opts.toBundle());
        return EnzServices.ok();
    }

    public static void dismissAll() {
        EnzNotificationListener inst = sInstance;
        if (inst != null) {
            try { inst.cancelAllNotifications(); } catch (Exception ignored) {}
        }
    }
}
