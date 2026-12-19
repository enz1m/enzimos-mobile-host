package dev.enzim.mobile;

import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.PowerManager;
import android.telecom.Call;
import android.telecom.CallAudioState;
import android.provider.ContactsContract;
import android.telecom.InCallService;
import android.telecom.PhoneAccountHandle;
import android.telecom.TelecomManager;
import android.telephony.SubscriptionManager;
import android.telephony.TelephonyManager;
import android.telecom.VideoProfile;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.WeakHashMap;

/**
 * Native Telecom InCallService for enzimOS Mobile Shell.
 *
 * When set as default dialer (or privileged system dialer on the custom LineageOS ROM),
 * Android Telecom binds this service directly on incoming/outgoing calls — even from deep sleep —
 * waking CompositorActivity above the Lockscreen so enzimos-mobile renders our enzimOS Call Screen.
 *
 * Non-destructive on stock Android: Android only binds this service if explicitly selected
 * as the default Phone app.
 */
public class EnzInCallService extends InCallService {
    private static final String TAG = "EnzInCallService";
    private static volatile EnzInCallService sService;
    private static volatile Call sCurrentCall;
    /** Stable ids for the phone services' call list */
    private static final Map<Call, Integer> sIds = new WeakHashMap<>();
    private static int sNextId = 1;
    /** Contact {name, number type} by number for the call screen ("" = not a contact); cleared when calls end */
    private static final Map<String, String[]> sNames = new HashMap<>();

    private PowerManager.WakeLock mProximityWakeLock;
    private PowerManager.WakeLock mRingWakeLock;

    private final Call.Callback mCallCallback = new Call.Callback() {
        @Override
        public void onStateChanged(Call call, int state) {
            if (state == Call.STATE_SELECT_PHONE_ACCOUNT) pickPhoneAccount(call);
            Call fg = foreground();
            sCurrentCall = fg != null ? fg : call;
            if (sCurrentCall.getState() != Call.STATE_RINGING) releaseRingWakeLock();
            pushCallState(sCurrentCall);
            updateProximityLock(sCurrentCall.getState());
        }

        @Override
        public void onDetailsChanged(Call call, Call.Details details) {
            Call fg = foreground();
            pushCallState(fg != null ? fg : call);
        }
    };

    @Override
    public void onCallAdded(Call call) {
        super.onCallAdded(call);
        sService = this;
        call.registerCallback(mCallCallback);
        Log.i(TAG, "onCallAdded: state=" + call.getState());
        if (call.getState() == Call.STATE_SELECT_PHONE_ACCOUNT) pickPhoneAccount(call);

        // Wake the screen & bring CompositorActivity above Lockscreen
        wakeAndShowCallScreen();
        Call fg = foreground();
        sCurrentCall = fg != null ? fg : call;
        // the screen stays on through ringing only; a call placed here just needed the wake-up
        if (sCurrentCall.getState() != Call.STATE_RINGING) releaseRingWakeLock();
        pushCallState(sCurrentCall);
        updateProximityLock(sCurrentCall.getState());
    }

    @Override
    public void onCallRemoved(Call call) {
        super.onCallRemoved(call);
        call.unregisterCallback(mCallCallback);
        logAppCall(call);
        Call fg = foreground();
        sCurrentCall = fg;
        if (fg != null) {
            // another call goes on (e.g. the held one): it is the call screen's now
            pushCallState(fg);
            updateProximityLock(fg.getState());
        } else {
            releaseProximityLock();
            releaseRingWakeLock();
            synchronized (sNames) { sNames.clear(); }
            // (an app's notification call, if one goes on, has the call screen; else nothing)
            if (EnzAppCalls.hasCall()) EnzAppCalls.publish();
            else CompositorActivity.notifyCallState("idle", "", "", false, false, "{}");
            emitCalls();
        }
        Log.i(TAG, "onCallRemoved");
    }

    @Override
    public void onCallAudioStateChanged(CallAudioState audioState) {
        super.onCallAudioStateChanged(audioState);
        if (sCurrentCall != null) {
            pushCallState(sCurrentCall);
            updateProximityLock(sCurrentCall.getState());
        }
    }

    private void wakeAndShowCallScreen() {
        try {
            PowerManager pm = (PowerManager) getSystemService(Context.POWER_SERVICE);
            if (pm != null) {
                releaseRingWakeLock();
                @SuppressWarnings("deprecation")
                int flags = PowerManager.SCREEN_BRIGHT_WAKE_LOCK | PowerManager.ACQUIRE_CAUSES_WAKEUP;
                mRingWakeLock = pm.newWakeLock(flags, "enzimos:IncomingCallWake");
                // Held while it rings (released on answer / end), bounded in case
                mRingWakeLock.acquire(90_000L);
            }
            Intent intent = new Intent(this, CompositorActivity.class);
            intent.addFlags(
                Intent.FLAG_ACTIVITY_NEW_TASK
                    | Intent.FLAG_ACTIVITY_SINGLE_TOP
                    | Intent.FLAG_ACTIVITY_REORDER_TO_FRONT
            );
            startActivity(intent);
        } catch (Exception e) {
            Log.w(TAG, "Failed to wake CompositorActivity for call: " + e.getMessage());
        }
    }

    private void updateProximityLock(int state) {
        boolean isSpeaker = false;
        CallAudioState audio = getCallAudioState();
        if (audio != null) {
            isSpeaker = (audio.getRoute() == CallAudioState.ROUTE_SPEAKER);
        }
        boolean wantProximity =
            (state == Call.STATE_ACTIVE || state == Call.STATE_DIALING) && !isSpeaker;
        if (wantProximity) {
            if (mProximityWakeLock == null) {
                PowerManager pm = (PowerManager) getSystemService(Context.POWER_SERVICE);
                if (pm != null && pm.isWakeLockLevelSupported(PowerManager.PROXIMITY_SCREEN_OFF_WAKE_LOCK)) {
                    mProximityWakeLock = pm.newWakeLock(
                        PowerManager.PROXIMITY_SCREEN_OFF_WAKE_LOCK,
                        "enzimos:CallProximity"
                    );
                }
            }
            if (mProximityWakeLock != null && !mProximityWakeLock.isHeld()) {
                mProximityWakeLock.acquire(3600_000L);
            }
        } else {
            releaseProximityLock();
        }
    }

    private void releaseProximityLock() {
        if (mProximityWakeLock != null && mProximityWakeLock.isHeld()) {
            try { mProximityWakeLock.release(); } catch (Exception ignored) {}
        }
    }

    private void releaseRingWakeLock() {
        if (mRingWakeLock != null && mRingWakeLock.isHeld()) {
            try { mRingWakeLock.release(); } catch (Exception ignored) {}
        }
    }

    private void pushCallState(Call call) {
        String st;
        switch (call.getState()) {
            case Call.STATE_RINGING:
            case Call.STATE_SIMULATED_RINGING:
                st = "ringing";
                break;
            case Call.STATE_DIALING:
            case Call.STATE_CONNECTING:
            case Call.STATE_SELECT_PHONE_ACCOUNT:
            case Call.STATE_PULLING_CALL:
                st = "dialing";
                break;
            case Call.STATE_ACTIVE:
            case Call.STATE_HOLDING:
                st = "active";
                break;
            default:
                st = "idle";
                break;
        }
        String number = "";
        String name = "";
        Call.Details details = call.getDetails();
        if (details != null) {
            Uri handle = details.getHandle();
            if (handle != null && handle.getSchemeSpecificPart() != null) {
                number = handle.getSchemeSpecificPart();
            }
            if (details.getCallerDisplayName() != null) {
                name = details.getCallerDisplayName();
            }
            if (name.isEmpty()) name = contactName(number);
            if (name.isEmpty() && number.isEmpty()) {
                int pr = details.getHandlePresentation();
                if (pr == TelecomManager.PRESENTATION_RESTRICTED) name = "Private number";
                else if (pr == TelecomManager.PRESENTATION_PAYPHONE) name = "Payphone";
            }
        }
        boolean muted = false;
        boolean speaker = false;
        CallAudioState audio = getCallAudioState();
        if (audio != null) {
            muted = audio.isMuted();
            speaker = (audio.getRoute() == CallAudioState.ROUTE_SPEAKER);
        }
        CompositorActivity.notifyCallState(st, number, name, muted, speaker, extrasJson(call));
        emitCalls();
    }

    /**
     * What the call screen needs beyond the foreground call: held or not, when it connected (the
     * timer survives shell restarts and swaps), hold / merge, the other call (held, or waiting)
     */
    private String extrasJson(Call call) {
        JSONObject o = new JSONObject();
        try {
            Call.Details d = call.getDetails();
            o.put("held", call.getState() == Call.STATE_HOLDING);
            String num = d != null && d.getHandle() != null && d.getHandle().getSchemeSpecificPart() != null
                    ? d.getHandle().getSchemeSpecificPart() : "";
            o.put("label", lookup(num)[1]);
            String[] app = appOf(this, call);
            if (app != null) {
                // an app's own call (Telecom, self-managed): no SIM, the app's name instead
                o.put("app", app[1]);
                o.put("app_package", app[0]);
                Intent launch = getPackageManager().getLaunchIntentForPackage(app[0]);
                o.put("app_component", launch != null && launch.getComponent() != null
                        ? launch.getComponent().flattenToShortString() : "");
                o.put("kind", "telecom_app");
                o.put("sim", "");
            } else {
                o.put("sim", simLabel(call));
            }
            long t = d != null ? d.getConnectTimeMillis() : 0;
            o.put("connected_ms", t > 0 ? t : 0);
            o.put("can_hold", d != null && (d.can(Call.Details.CAPABILITY_HOLD)
                    || d.can(Call.Details.CAPABILITY_SUPPORT_HOLD)));
            Call other = null;
            for (Call c : getCalls()) {
                if (c == call || c.getParent() != null) continue;
                int s = c.getState();
                if (s == Call.STATE_DISCONNECTED || s == Call.STATE_DISCONNECTING) continue;
                if (other == null || s == Call.STATE_HOLDING) other = c;
            }
            if (other != null) {
                Call.Details od = other.getDetails();
                String onum = od != null && od.getHandle() != null && od.getHandle().getSchemeSpecificPart() != null
                        ? od.getHandle().getSchemeSpecificPart() : "";
                String nm = od != null && od.getCallerDisplayName() != null ? od.getCallerDisplayName() : "";
                if (nm.isEmpty()) nm = contactName(onum);
                o.put("other", !nm.isEmpty() ? nm : !onum.isEmpty() ? onum : "Unknown caller");
                o.put("other_state", stateName(other.getState()));
                o.put("can_merge", d != null && (d.can(Call.Details.CAPABILITY_MERGE_CONFERENCE)
                        || call.getConferenceableCalls().contains(other)));
            }
            CallAudioState a = getCallAudioState();
            o.put("bluetooth", a != null && a.getRoute() == CallAudioState.ROUTE_BLUETOOTH);
        } catch (Exception e) {
            Log.w(TAG, "call extras: " + e);
        }
        return o.toString();
    }

    /** The saved contact's name for a number ("" when none, or no Contacts permission) */
    private String contactName(String number) {
        return lookup(number)[0];
    }

    /** {contact name, its number's type ("Mobile", "Work", a custom label)}; "" for unknown */
    private String[] lookup(String number) {
        if (number == null || number.isEmpty()) return new String[]{"", ""};
        synchronized (sNames) {
            String[] cached = sNames.get(number);
            if (cached != null) return cached;
        }
        String[] out = {"", ""};
        Uri uri = Uri.withAppendedPath(ContactsContract.PhoneLookup.CONTENT_FILTER_URI, Uri.encode(number));
        try (Cursor c = getContentResolver().query(uri, new String[]{
                ContactsContract.PhoneLookup.DISPLAY_NAME, ContactsContract.PhoneLookup.TYPE,
                ContactsContract.PhoneLookup.LABEL}, null, null, null)) {
            if (c != null && c.moveToFirst() && c.getString(0) != null) {
                out[0] = c.getString(0);
                CharSequence t = ContactsContract.CommonDataKinds.Phone.getTypeLabel(
                        getResources(), c.getInt(1), c.getString(2));
                out[1] = t != null ? t.toString() : "";
            }
        } catch (Exception e) {
            Log.w(TAG, "contact lookup failed: " + e.getClass().getSimpleName());
        }
        synchronized (sNames) { sNames.put(number, out); }
        return out;
    }

    /** The SIM a call is on ("Sky IE"), only when more than one SIM can call; else "" */
    private String simLabel(Call call) {
        try {
            TelecomManager tc = getSystemService(TelecomManager.class);
            Call.Details d = call.getDetails();
            if (tc == null || d == null || d.getAccountHandle() == null) return "";
            if (tc.getCallCapablePhoneAccounts().size() < 2) return "";
            android.telecom.PhoneAccount a = tc.getPhoneAccount(d.getAccountHandle());
            return a != null && a.getLabel() != null ? a.getLabel().toString() : "";
        } catch (Exception e) {
            return "";
        }
    }

    /**
     * A call placed without a SIM (another app's CALL intent, no default calling SIM) waits for the
     * dialer to pick one; the stock call screen asked. Use the default calling SIM, else the
     * suggested / first account, so the call isn't stuck unseen.
     */
    private void pickPhoneAccount(Call call) {
        try {
            TelecomManager tc = getSystemService(TelecomManager.class);
            PhoneAccountHandle pick = null;
            int sub = SubscriptionManager.getDefaultVoiceSubscriptionId();
            TelephonyManager tm = getSystemService(TelephonyManager.class);
            List<PhoneAccountHandle> all = tc.getCallCapablePhoneAccounts();
            if (sub != SubscriptionManager.INVALID_SUBSCRIPTION_ID && tm != null) {
                for (PhoneAccountHandle h : all) {
                    if (tm.getSubscriptionId(h) == sub) { pick = h; break; }
                }
            }
            if (pick == null && call.getDetails() != null && call.getDetails().getIntentExtras() != null) {
                List<PhoneAccountHandle> sug = call.getDetails().getIntentExtras()
                        .getParcelableArrayList(Call.AVAILABLE_PHONE_ACCOUNTS);
                if (sug != null && !sug.isEmpty()) pick = sug.get(0);
            }
            if (pick == null && !all.isEmpty()) pick = all.get(0);
            if (pick != null) {
                call.phoneAccountSelected(pick, false);
                Log.i(TAG, "picked a SIM for the call");
            } else {
                call.disconnect();
            }
        } catch (Exception e) {
            Log.w(TAG, "pickPhoneAccount: " + e);
        }
    }

    // ---- Several calls (hold / swap / conference) ----

    /** The call the user is dealing with: ringing, else the live one, else dialing, else held */
    private static Call foreground() {
        EnzInCallService svc = sService;
        if (svc == null) return null;
        List<Call> calls = svc.getCalls();
        int[] order = {Call.STATE_RINGING, Call.STATE_ACTIVE, Call.STATE_DIALING, Call.STATE_CONNECTING, Call.STATE_HOLDING};
        for (int want : order) {
            for (Call c : calls) {
                if (c.getParent() == null && c.getState() == want) return c;
            }
        }
        return null;
    }

    private static synchronized int idOf(Call c) {
        Integer id = sIds.get(c);
        if (id == null) {
            id = sNextId++;
            sIds.put(c, id);
        }
        return id;
    }

    private static String stateName(int st) {
        switch (st) {
            case Call.STATE_RINGING: return "ringing";
            case Call.STATE_DIALING:
            case Call.STATE_CONNECTING: return "dialing";
            case Call.STATE_ACTIVE: return "active";
            case Call.STATE_HOLDING: return "held";
            case Call.STATE_DISCONNECTING:
            case Call.STATE_DISCONNECTED: return "ended";
            default: return "unknown";
        }
    }

    /** Every top-level call (a conference counts once, its members listed with it) */
    private static JSONArray callsJson() {
        JSONArray a = new JSONArray();
        EnzInCallService svc = sService;
        if (svc == null) return a;
        try {
            for (Call c : svc.getCalls()) {
                if (c.getParent() != null) continue;
                Call.Details d = c.getDetails();
                JSONObject o = new JSONObject();
                o.put("id", idOf(c));
                String number = "";
                if (d != null && d.getHandle() != null && d.getHandle().getSchemeSpecificPart() != null) {
                    number = d.getHandle().getSchemeSpecificPart();
                }
                o.put("number", number);
                o.put("name", d != null && d.getCallerDisplayName() != null ? d.getCallerDisplayName() : "");
                o.put("state", stateName(c.getState()));
                boolean conf = d != null && d.hasProperty(Call.Details.PROPERTY_CONFERENCE);
                o.put("conference", conf);
                o.put("members", conf ? c.getChildren().size() : 0);
                o.put("can_hold", d != null && d.can(Call.Details.CAPABILITY_HOLD));
                o.put("can_merge", d != null && (d.can(Call.Details.CAPABILITY_MERGE_CONFERENCE)
                        || !c.getConferenceableCalls().isEmpty()));
                a.put(o);
            }
        } catch (Exception e) {
            Log.w(TAG, "calls: " + e);
        }
        return a;
    }

    private static void emitCalls() {
        try {
            JSONObject ev = new JSONObject();
            ev.put("kind", "calls");
            ev.put("calls", callsJson());
            EnzServices.emit(ev);
        } catch (Exception ignored) {
        }
    }

    /** Phone services: calls.list / calls.hold {hold} / calls.swap / calls.merge */
    /** Numbers that reach emergency services nearly everywhere: used when Android can't say */
    private static final java.util.Set<String> EMERGENCY_FALLBACK = new java.util.HashSet<>(java.util.Arrays.asList(
            "112", "911", "999", "000", "110", "119", "118", "08", "100", "101", "102", "108", "15", "17", "18",
            "113", "115", "117", "120", "122", "190", "192", "193", "197", "1122", "106", "102"));

    /** Whether `number` is an emergency number (Android's view: the SIM's, network's and country's
     * numbers; the fallback list when it can't tell) */
    static boolean isEmergency(Context c, String number) {
        String n = number == null ? "" : number.replaceAll("[^0-9+*#]", "");
        if (n.isEmpty()) return false;
        try {
            TelephonyManager tm = c.getSystemService(TelephonyManager.class);
            if (tm != null && Build.VERSION.SDK_INT >= 29 && tm.isEmergencyNumber(n)) return true;
        } catch (Exception e) {
            Log.w(TAG, "isEmergencyNumber: " + e);
        }
        return EMERGENCY_FALLBACK.contains(n);
    }

    static JSONObject handle(String what, JSONObject r) throws Exception {
        EnzInCallService svc = sService;
        switch (what) {
            case "is_emergency": {
                Context c = EnzServices.ctx();
                if (c == null) return EnzServices.fail("not ready");
                JSONObject o = EnzServices.ok();
                o.put("emergency", isEmergency(c, r.optString("number")));
                return o;
            }
            case "emergency_dial": {
                // the lock screen's emergency keypad: an emergency number only, nothing else
                Context c = EnzServices.ctx();
                if (c == null) return EnzServices.fail("not ready");
                String n = r.optString("number").replaceAll("[^0-9+*#]", "");
                if (!isEmergency(c, n)) return EnzServices.fail("not an emergency number");
                TelecomManager tm = c.getSystemService(TelecomManager.class);
                if (tm == null) return EnzServices.fail("no telecom");
                Log.i(TAG, "emergency call from the lock screen");
                tm.placeCall(Uri.fromParts("tel", n, null), new android.os.Bundle());
                return EnzServices.ok();
            }
            case "seen": {
                // the Phone app showed Recents: missed calls are seen (clears the notification)
                Context c = EnzServices.ctx();
                if (c == null) return EnzServices.fail("not ready");
                EnzMissedCalls.markSeen(c);
                return EnzServices.ok();
            }
            case "list": {
                JSONObject o = EnzServices.ok();
                o.put("calls", callsJson());
                return o;
            }
            case "hold": {
                boolean hold = r.optBoolean("hold", true);
                Call c = null;
                if (svc != null) {
                    for (Call x : svc.getCalls()) {
                        if (x.getParent() != null) continue;
                        if (hold ? x.getState() == Call.STATE_ACTIVE : x.getState() == Call.STATE_HOLDING) c = x;
                    }
                }
                if (c == null) return EnzServices.fail(hold ? "no live call to hold" : "no held call");
                if (hold) c.hold(); else c.unhold();
                return EnzServices.ok();
            }
            case "swap": {
                Call live = null, held = null;
                if (svc != null) {
                    for (Call x : svc.getCalls()) {
                        if (x.getParent() != null) continue;
                        if (x.getState() == Call.STATE_ACTIVE) live = x;
                        if (x.getState() == Call.STATE_HOLDING) held = x;
                    }
                }
                if (held == null) return EnzServices.fail("no held call to swap to");
                if (live != null && live.getDetails() != null
                        && live.getDetails().can(Call.Details.CAPABILITY_SWAP_CONFERENCE)) {
                    live.swapConference();
                } else {
                    // Telecom holds the live one by itself when the held one resumes
                    held.unhold();
                }
                return EnzServices.ok();
            }
            case "merge": {
                Call live = null, held = null;
                if (svc != null) {
                    for (Call x : svc.getCalls()) {
                        if (x.getParent() != null) continue;
                        if (x.getState() == Call.STATE_ACTIVE) live = x;
                        if (x.getState() == Call.STATE_HOLDING) held = x;
                    }
                }
                if (live == null) return EnzServices.fail("no live call");
                if (live.getDetails() != null && live.getDetails().can(Call.Details.CAPABILITY_MERGE_CONFERENCE)) {
                    live.mergeConference();
                } else if (held != null && live.getConferenceableCalls().contains(held)) {
                    live.conference(held);
                } else {
                    return EnzServices.fail("the network doesn't allow merging these calls");
                }
                return EnzServices.ok();
            }
            default:
                return EnzServices.fail("unknown calls op " + what);
        }
    }

    // ---- Static controls invoked from hardware_bridge.rs via JNI ----

    /** A Telecom call is on the call screen */
    /** A Telecom call ringing now */
    static boolean isRinging() {
        Call c = sCurrentCall;
        return c != null && c.getState() == Call.STATE_RINGING;
    }

    static boolean hasCall() {
        return sCurrentCall != null;
    }

    /**
     * The app a call belongs to when the app placed it through Telecom itself (self-managed:
     * WhatsApp, Signal, Telegram…): {package, label}; null for phone calls
     */
    static String[] appOf(Context ctx, Call call) {
        Call.Details d = call != null ? call.getDetails() : null;
        if (d == null || !d.hasProperty(Call.Details.PROPERTY_SELF_MANAGED) || d.getAccountHandle() == null) return null;
        String pkg = d.getAccountHandle().getComponentName().getPackageName();
        String label = pkg;
        try {
            PackageManager pm = ctx.getPackageManager();
            label = pm.getApplicationLabel(pm.getApplicationInfo(pkg, 0)).toString();
        } catch (Exception ignored) {}
        return new String[] {pkg, label};
    }

    /**
     * An app's own (self-managed) call in the call history, unless the app has Telecom log it
     * (PhoneAccount.EXTRA_LOG_SELF_MANAGED_CALLS): missed, declined, incoming or outgoing
     */
    private void logAppCall(Call call) {
        try {
            String[] app = appOf(this, call);
            Call.Details d = call.getDetails();
            if (app == null || d == null || d.getAccountHandle() == null) return;
            try {
                android.telecom.PhoneAccount acc = getSystemService(TelecomManager.class).getPhoneAccount(d.getAccountHandle());
                if (acc != null && acc.getExtras() != null
                        && acc.getExtras().getBoolean(android.telecom.PhoneAccount.EXTRA_LOG_SELF_MANAGED_CALLS, false)) {
                    return;
                }
            } catch (Exception ignored) {}
            boolean incoming = d.getCallDirection() == Call.Details.DIRECTION_INCOMING;
            long connected = d.getConnectTimeMillis();
            int cause = d.getDisconnectCause() != null ? d.getDisconnectCause().getCode() : android.telecom.DisconnectCause.UNKNOWN;
            int type;
            long secs = 0;
            if (incoming && connected <= 0) {
                type = cause == android.telecom.DisconnectCause.REJECTED ? android.provider.CallLog.Calls.REJECTED_TYPE
                        : android.provider.CallLog.Calls.MISSED_TYPE;
            } else {
                type = incoming ? android.provider.CallLog.Calls.INCOMING_TYPE : android.provider.CallLog.Calls.OUTGOING_TYPE;
                if (connected > 0) secs = (System.currentTimeMillis() - connected) / 1000;
            }
            String number = d.getHandle() != null && d.getHandle().getSchemeSpecificPart() != null
                    ? d.getHandle().getSchemeSpecificPart() : "";
            String name = d.getCallerDisplayName() != null ? d.getCallerDisplayName() : "";
            long date = d.getCreationTimeMillis() > 0 ? d.getCreationTimeMillis() : System.currentTimeMillis();
            EnzCallLog.add(this, d.getAccountHandle().getComponentName().flattenToString(),
                    d.getAccountHandle().getId(), number, name, type, date, secs);
        } catch (Exception e) {
            Log.w(TAG, "log app call: " + e);
        }
    }

    /** `pkg` has a call through Telecom (its call notification only doubles what the call screen shows) */
    static boolean hasAppCall(String pkg) {
        EnzInCallService s = sService;
        if (s == null) return false;
        for (Call c : s.getCalls()) {
            String[] app = appOf(s, c);
            if (app != null && app[0].equals(pkg)) return true;
        }
        return false;
    }

    public static void answerActiveCall() {
        Call c = sCurrentCall;
        if (c == null) {
            EnzAppCalls.answer();
            return;
        }
        if (c != null) {
            c.answer(VideoProfile.STATE_AUDIO_ONLY);
        }
    }

    public static void rejectOrHangupCall() {
        Call c = sCurrentCall;
        if (c == null) {
            EnzAppCalls.hangUp();
            return;
        }
        if (c != null) {
            if (c.getState() == Call.STATE_RINGING) {
                Call.Details d = c.getDetails();
                boolean appCall = d != null && d.hasProperty(Call.Details.PROPERTY_SELF_MANAGED);
                // (an app's own call: the plain reject, which every ConnectionService answers;
                // one with a reason only reaches apps that implement onReject(int))
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && !appCall) {
                    c.reject(Call.REJECT_REASON_DECLINED);
                } else {
                    c.reject(false, null);
                }
            } else {
                c.disconnect();
            }
        }
    }

    public static void setCallMuted(boolean muted) {
        EnzInCallService svc = sService;
        if (sCurrentCall == null) {
            // an app's notification call: Android's microphone mute
            EnzAppCalls.setMuted(muted);
            return;
        }
        if (svc != null) {
            svc.setMuted(muted);
        }
    }

    public static void setCallSpeaker(boolean speaker) {
        EnzInCallService svc = sService;
        if (sCurrentCall == null) {
            // an app's notification call: the call audio's route
            EnzAppCalls.setSpeaker(speaker);
            return;
        }
        if (svc != null) {
            // Off the speaker: back to a Bluetooth / wired headset when there is one, not the earpiece
            int route = CallAudioState.ROUTE_WIRED_OR_EARPIECE;
            CallAudioState a = svc.getCallAudioState();
            if (!speaker && a != null && (a.getSupportedRouteMask() & CallAudioState.ROUTE_BLUETOOTH) != 0) {
                route = CallAudioState.ROUTE_BLUETOOTH;
            }
            svc.setAudioRoute(speaker ? CallAudioState.ROUTE_SPEAKER : route);
        }
    }

    public static void sendDtmfTone(char digit) {
        Call c = sCurrentCall;
        if (c != null) {
            c.playDtmfTone(digit);
            c.stopDtmfTone();
        }
    }
}
