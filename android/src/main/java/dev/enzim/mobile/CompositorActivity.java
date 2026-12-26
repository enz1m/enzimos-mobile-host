package dev.enzim.mobile;

import android.app.NativeActivity;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.graphics.Rect;
import android.hardware.biometrics.BiometricManager;
import android.os.Build;
import android.os.Bundle;
import android.os.CancellationSignal;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.provider.Settings;
import android.util.Log;
import android.view.DisplayCutout;
import android.view.KeyEvent;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import java.util.List;

/**
 * Custom NativeActivity subclass that initializes system monitors.
 * 
 * By using a custom activity class instead of android.app.NativeActivity directly,
 * we ensure that our Java helper classes (like WifiStateMonitor, BluetoothStateMonitor)
 * are compiled and included in the APK.
 */
public class CompositorActivity extends NativeActivity {
    private static final String TAG = "CompositorActivity";
    static volatile CompositorActivity sInstance;
    static volatile boolean sDesktopMode;
    private BroadcastReceiver mScreenReceiver;
    private CancellationSignal mBiometricCancel;

    private static native void onDisplayCutoutChanged(
        int safeTopPx, int leftPx, int topPx, int rightPx, int bottomPx
    );
    private static native void onTopEdgePull();
    private boolean lastStatusBarVisible = true;
    private long lastTopPullMs = 0L;
    private long lastResumeMs = 0L;
    private static native void onScreenLocked();
    private static native void onScreenWoke();
    private static native void onUsbChanged();
    private static native void onBiometricResult(boolean success);
    private static native void onBiometricAvailabilityChanged(boolean available);
    /** Android's user is still locked (credential storage closed, after a reboot) */
    private static native void onUserLockChanged(boolean locked);
    private static native void onHardwareVolumeKey(int deltaPercent);
    private static native void onHardwareBack();
    private static native void onHardwareScreenshot();

    /** Volume keys held now (screenshot chord: both together; the power key never reaches us). */
    private boolean mVolUpHeld, mVolDownHeld;
    /** Android clipboard changed (text): Linux apps can paste it */
    private static native void onAndroidClipboardText(String text);
    private static native void onCallStateChanged(
        String state, String number, String name, boolean muted, boolean speaker, String extras
    );
    private static native void onNotificationsJsonUpdated(String json);
    private static native void onShellGesture(String gesture);
    /** Phone services event (EnzServices) for enzimos-phoned */
    private static native void onServiceEvent(String json);

    /** Relay a phone services event (see EnzServices.emit) */
    static void serviceEvent(String json) {
        try {
            onServiceEvent(json);
        } catch (Throwable ignored) {}
    }

    private static native void onShellEvent(String json);

    /** A one-line message for the shell */
    static void shellEvent(String json) {
        try {
            onShellEvent(json);
        } catch (Throwable ignored) {}
    }

    /** The shell's answer about a computer that wants to debug the phone (DebugConsent) */
    public static void debugConsent(String answer) {
        try {
            DebugConsent.answer(EnzServices.ctx(), answer);
        } catch (Throwable ignored) {}
    }

    /** The battery's level and charging, for phones that keep its files from apps (EnzBattery.state) */
    public static int batteryState() {
        try {
            return EnzBattery.state(EnzServices.ctx());
        } catch (Throwable t) {
            return -1;
        }
    }

    /** Phone services request (JSON in, JSON out); see EnzServices */
    public static String serviceRequest(String json) {
        return EnzServices.svc(json);
    }

    public static void notifyNotificationsJson(String json) {
        try {
            onNotificationsJsonUpdated(json);
        } catch (Throwable ignored) {}
    }

    public static void notifyCallState(
        String state, String number, String name, boolean muted, boolean speaker, String extras
    ) {
        try {
            onCallStateChanged(state, number, name, muted, speaker, extras);
        } catch (Throwable ignored) {}
    }

    public static void callAnswer() { EnzInCallService.answerActiveCall(); }
    public static void callHangup() { EnzInCallService.rejectOrHangupCall(); }
    public static void callSetMuted(boolean muted) { EnzInCallService.setCallMuted(muted); }
    public static void callSetSpeaker(boolean speaker) { EnzInCallService.setCallSpeaker(speaker); }
    public static void callSendDtmf(int digitChar) { EnzInCallService.sendDtmfTone((char) digitChar); }

    /**
     * Listen for a fingerprint for the shell's lock screen, with no Android UI: FingerprintManager
     * reports straight to us (BiometricPrompt always drew Android's own dialog over the shell).
     * Keeps listening until a match, an error (lock-out) or a cancel; each wrong finger reports a
     * failure so the shell can say "try again". A new request replaces the one running.
     */
    @SuppressWarnings("deprecation")
    public static void requestBiometricAuth() {
        CompositorActivity act = sInstance;
        if (act == null) {
            try { onBiometricResult(false); } catch (Throwable ignored) {}
            return;
        }
        act.runOnUiThread(() -> {
            try {
                android.hardware.fingerprint.FingerprintManager fm =
                    act.getSystemService(android.hardware.fingerprint.FingerprintManager.class);
                if (fm == null || !fm.isHardwareDetected() || !fm.hasEnrolledFingerprints()) {
                    try { onBiometricResult(false); } catch (Throwable ignored) {}
                    return;
                }
                if (act.mBiometricCancel != null && !act.mBiometricCancel.isCanceled()) {
                    act.mBiometricCancel.cancel();
                }
                final CancellationSignal cancel = new CancellationSignal();
                act.mBiometricCancel = cancel;
                fm.authenticate(null, cancel, 0,
                    new android.hardware.fingerprint.FingerprintManager.AuthenticationCallback() {
                        @Override
                        public void onAuthenticationSucceeded(
                                android.hardware.fingerprint.FingerprintManager.AuthenticationResult result) {
                            Log.i(TAG, "Fingerprint matched");
                            try { onBiometricResult(true); } catch (Throwable ignored) {}
                        }
                        @Override
                        public void onAuthenticationFailed() {
                            // a finger that isn't enrolled: the sensor keeps listening
                            Log.i(TAG, "Fingerprint not recognised");
                            hapticReject();
                            try { onBiometricResult(false); } catch (Throwable ignored) {}
                        }
                        @Override
                        public void onAuthenticationHelp(int helpCode, CharSequence helpString) {
                            // a read that didn't count (partial, too fast, a dirty sensor): the
                            // same light tick as an unknown finger; the sensor keeps listening
                            if (helpCode >= android.hardware.fingerprint.FingerprintManager.FINGERPRINT_ACQUIRED_PARTIAL
                                    && helpCode <= android.hardware.fingerprint.FingerprintManager.FINGERPRINT_ACQUIRED_TOO_FAST) {
                                Log.i(TAG, "Fingerprint read didn't count (" + helpCode + ")");
                                hapticReject();
                            }
                        }
                        @Override
                        public void onAuthenticationError(int errorCode, CharSequence errString) {
                            // our own cancel (a new request, the screen going off) isn't a failure
                            if (cancel.isCanceled()
                                    || errorCode == android.hardware.fingerprint.FingerprintManager.FINGERPRINT_ERROR_CANCELED
                                    || errorCode == android.hardware.fingerprint.FingerprintManager.FINGERPRINT_ERROR_USER_CANCELED) {
                                return;
                            }
                            Log.w(TAG, "Fingerprint error " + errorCode + ": " + errString);
                            if (errorCode == android.hardware.fingerprint.FingerprintManager.FINGERPRINT_ERROR_LOCKOUT
                                    || errorCode == android.hardware.fingerprint.FingerprintManager.FINGERPRINT_ERROR_LOCKOUT_PERMANENT) {
                                hapticReject();
                            }
                            try { onBiometricResult(false); } catch (Throwable ignored) {}
                        }
                    }, null);
            } catch (Exception e) {
                Log.w(TAG, "Fingerprint listen failed: " + e.getMessage());
                try { onBiometricResult(false); } catch (Throwable ignored) {}
            }
        });
    }

    /**
     * A pull from the top edge (our Control Center) also makes Android show its status bar for a
     * moment (transient, empty: its contents are disabled). Until it hides again (~2 s) it takes
     * every touch on the top edge, so a second pull would do nothing. Showing the bars and hiding
     * them again ends the transient state at once. (The insets listener must not take this show
     * for a pull of its own.)
     */
    public static void dropTransientBars() {
        CompositorActivity act = sInstance;
        if (act == null || Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return;
        act.runOnUiThread(() -> {
            WindowInsetsController c = act.getWindow().getInsetsController();
            if (c == null) return;
            act.lastTopPullMs = System.currentTimeMillis();
            c.show(WindowInsets.Type.statusBars());
            // (a frame later: in the same pass the two requests would cancel out unseen)
            act.getWindow().getDecorView().post(() -> {
                act.lastTopPullMs = System.currentTimeMillis();
                c.hide(WindowInsets.Type.statusBars() | WindowInsets.Type.navigationBars());
            });
        });
    }

    /** Stop listening for a fingerprint (the shell unlocked another way, or the screen went off) */
    public static void cancelBiometricAuth() {
        CompositorActivity act = sInstance;
        if (act == null) return;
        act.runOnUiThread(() -> {
            if (act.mBiometricCancel != null && !act.mBiometricCancel.isCanceled()) {
                act.mBiometricCancel.cancel();
            }
        });
    }

    public static void openBiometricEnroll() {
        CompositorActivity act = sInstance;
        if (act == null) return;
        act.runOnUiThread(() -> {
            try {
                Intent intent;
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    intent = new Intent(Settings.ACTION_BIOMETRIC_ENROLL);
                    intent.putExtra(
                        Settings.EXTRA_BIOMETRIC_AUTHENTICATORS_ALLOWED,
                        BiometricManager.Authenticators.BIOMETRIC_STRONG
                    );
                } else {
                    intent = new Intent(Settings.ACTION_SECURITY_SETTINGS);
                }
                act.startActivity(intent);
            } catch (Exception e) {
                try {
                    act.startActivity(new Intent(Settings.ACTION_SECURITY_SETTINGS));
                } catch (Exception ex) {
                    Log.w(TAG, "Failed to open biometric settings: " + ex.getMessage());
                }
            }
        });
    }

    /** Fingerprints were added / removed (Settings): tell the shell whether any are left */
    public static void refreshBiometricAvailability() {
        CompositorActivity act = sInstance;
        if (act != null) act.runOnUiThread(act::reportBiometricAvailability);
    }

    private void reportBiometricAvailability() {
        boolean avail = false;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            try {
                BiometricManager bm = getSystemService(BiometricManager.class);
                if (bm != null) {
                    int res = (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R)
                        ? bm.canAuthenticate(BiometricManager.Authenticators.BIOMETRIC_STRONG)
                        : bm.canAuthenticate();
                    avail = (res == BiometricManager.BIOMETRIC_SUCCESS);
                }
            } catch (Exception e) {
                Log.w(TAG, "BiometricManager check failed: " + e.getMessage());
            }
        }
        try {
            onBiometricAvailabilityChanged(avail);
        } catch (UnsatisfiedLinkError ignored) {}
    }

    /** Time zone, DST-aware UTC offset, 24-hour preference and locale for the Linux shell. */
    public static String getTimeInfoJson() {
        java.util.TimeZone tz = java.util.TimeZone.getDefault();
        int offsetSec = tz.getOffset(System.currentTimeMillis()) / 1000;
        boolean h24 = true;
        CompositorActivity act = sInstance;
        if (act != null) {
            try {
                h24 = android.text.format.DateFormat.is24HourFormat(act);
            } catch (Exception ignored) {}
        }
        String locale = java.util.Locale.getDefault().toLanguageTag();
        return "{\"utc_offset_sec\":" + offsetSec
                + ",\"timezone\":\"" + tz.getID().replace("\"", "")
                + "\",\"time_24h\":" + h24
                + ",\"locale\":\"" + locale.replace("\"", "") + "\"}";
    }

    // ── In-process ContentResolver queries (bridge get_contacts / get_call_log / get_sms_list).
    // ~5 ms instead of ~1 s for spawning `content query` through su. Return null when the
    // permission is missing so the native side can fall back to the su path.

    private static String queryJson(String uri, String[] proj, String sort, int limit, String kind) {
        CompositorActivity act = sInstance;
        if (act == null) return null;
        String perm = kind.equals("contacts") ? android.Manifest.permission.READ_CONTACTS
                : kind.equals("calls") ? android.Manifest.permission.READ_CALL_LOG
                : android.Manifest.permission.READ_SMS;
        if (act.checkSelfPermission(perm) != android.content.pm.PackageManager.PERMISSION_GRANTED) {
            return null;
        }
        org.json.JSONArray arr = new org.json.JSONArray();
        try (android.database.Cursor c = act.getContentResolver().query(
                android.net.Uri.parse(uri), proj, null, null, sort)) {
            if (c == null) return null;
            while (c.moveToNext() && arr.length() < limit) {
                org.json.JSONObject o = new org.json.JSONObject();
                if (kind.equals("contacts")) {
                    String name = c.getString(0), num = c.getString(1);
                    if (num == null) continue;
                    o.put("name", name == null ? num : name);
                    o.put("number", num);
                } else if (kind.equals("calls")) {
                    String num = c.getString(0);
                    if (num == null) num = "";
                    String name = c.getString(1);
                    int type = c.getInt(2);
                    o.put("number", num);
                    o.put("name", name == null || name.isEmpty() ? num : name);
                    o.put("call_type", type == 1 ? "Incoming" : type == 2 ? "Outgoing" : type == 3 ? "Missed"
                            : type == 4 ? "Voicemail" : type == 5 ? "Rejected" : type == 6 ? "Blocked" : "Call");
                    // 1 allowed, 2 restricted (withheld), 3 unknown, 4 payphone: the number is empty then
                    o.put("presentation", c.getInt(5));
                    o.put("date", String.valueOf(c.getLong(3)));
                    o.put("duration", String.valueOf(c.getLong(4)));
                    // an Android app's call (WhatsApp…): which app (EnzCallLog)
                    String app = EnzCallLog.appOfAccount(act, c.getString(6));
                    if (app != null) {
                        o.put("app_package", app);
                        o.put("app", EnzCallLog.label(act, app));
                    }
                } else {
                    String addr = c.getString(0);
                    if (addr == null) continue;
                    String body = c.getString(1);
                    o.put("address", addr);
                    o.put("body", body == null ? "" : body);
                    o.put("date", String.valueOf(c.getLong(2)));
                    o.put("incoming", c.getInt(3) == 1);
                }
                arr.put(o);
            }
        } catch (Exception e) {
            Log.w(TAG, "queryJson " + kind + " failed: " + e);
            return null;
        }
        return arr.toString();
    }

    public static String queryContactsJson() {
        return queryJson("content://com.android.contacts/data/phones",
                new String[]{"display_name", "data1"}, "display_name ASC", 200, "contacts");
    }

    public static String queryCallLogJson() {
        return queryJson("content://call_log/calls",
                new String[]{"number", "name", "type", "date", "duration", "presentation", "subscription_component_name"},
                "date DESC", 100, "calls");
    }

    public static String querySmsJson() {
        return queryJson("content://sms",
                new String[]{"address", "body", "date", "type"}, "date DESC", 200, "sms");
    }

    /** Active SIMs as JSON [{sub_id, name, slot, default_sms}] ("[]" without READ_PHONE_STATE). */
    public static String querySimsJson() {
        CompositorActivity act = sInstance;
        if (act == null) return "[]";
        try {
            android.telephony.SubscriptionManager sm =
                    act.getSystemService(android.telephony.SubscriptionManager.class);
            List<android.telephony.SubscriptionInfo> subs = sm.getActiveSubscriptionInfoList();
            int def = android.telephony.SubscriptionManager.getDefaultSmsSubscriptionId();
            org.json.JSONArray arr = new org.json.JSONArray();
            if (subs != null) {
                for (android.telephony.SubscriptionInfo si : subs) {
                    org.json.JSONObject o = new org.json.JSONObject();
                    o.put("sub_id", si.getSubscriptionId());
                    o.put("name", String.valueOf(si.getDisplayName()));
                    o.put("slot", si.getSimSlotIndex());
                    o.put("default_sms", si.getSubscriptionId() == def);
                    arr.put(o);
                }
            }
            return arr.toString();
        } catch (Exception e) {
            Log.w("CompositorActivity", "querySimsJson: " + e);
            return "[]";
        }
    }

    /** Send a text from SIM `subId` (< 0: default SMS SIM); "" when handed to the radio. */
    public static String sendSms(int subId, String number, String body) {
        CompositorActivity act = sInstance;
        if (act == null) return "not ready";
        return EnzSms.send(act, subId, number, body);
    }

    /** SIMs / calls / texts / mobile data state for Settings (JSON, see EnzPhone) */
    public static String mobileInfoJson() {
        CompositorActivity act = sInstance;
        return act == null ? "{}" : EnzPhone.infoJson(act);
    }

    /** Place a call from SIM `subId` through Telecom; "" when placed */
    public static String placeCallFromSim(int subId, String number) {
        CompositorActivity act = sInstance;
        return act == null ? "not ready" : EnzPhone.placeCall(act, subId, number);
    }

    /** Messages opened the conversation with `address`: mark it read, drop its notification */
    public static void markSmsRead(String address) {
        CompositorActivity act = sInstance;
        if (act != null && address != null) EnzSms.markRead(act, address);
    }

    /** Tell the shell something happened (allow-listed gestures on the native side) */
    public static void shellGesture(String g) {
        try {
            onShellGesture(g);
        } catch (Throwable ignored) {}
    }

    /** Paired Bluetooth devices as JSON [{name, kind, connected}] (null without BLUETOOTH_CONNECT). */
    public static String queryBondedDevicesJson() {
        CompositorActivity act = sInstance;
        if (act == null) return null;
        if (Build.VERSION.SDK_INT >= 31 && act.checkSelfPermission(
                android.Manifest.permission.BLUETOOTH_CONNECT)
                != android.content.pm.PackageManager.PERMISSION_GRANTED) {
            return null;
        }
        org.json.JSONArray arr = new org.json.JSONArray();
        try {
            android.bluetooth.BluetoothManager bm = (android.bluetooth.BluetoothManager)
                    act.getSystemService(Context.BLUETOOTH_SERVICE);
            android.bluetooth.BluetoothAdapter ad = bm == null ? null : bm.getAdapter();
            if (ad == null) return "[]";
            for (android.bluetooth.BluetoothDevice d : ad.getBondedDevices()) {
                org.json.JSONObject o = new org.json.JSONObject();
                String name = d.getAlias();
                if (name == null) name = d.getName();
                if (name == null) name = "Unknown device";
                o.put("name", name);
                String kind = "other";
                android.bluetooth.BluetoothClass bc = d.getBluetoothClass();
                if (bc != null) {
                    switch (bc.getMajorDeviceClass()) {
                        case android.bluetooth.BluetoothClass.Device.Major.AUDIO_VIDEO: kind = "audio"; break;
                        case android.bluetooth.BluetoothClass.Device.Major.PHONE: kind = "phone"; break;
                        case android.bluetooth.BluetoothClass.Device.Major.COMPUTER: kind = "computer"; break;
                        case android.bluetooth.BluetoothClass.Device.Major.WEARABLE: kind = "watch"; break;
                        case android.bluetooth.BluetoothClass.Device.Major.PERIPHERAL: kind = "input"; break;
                        default: kind = "other";
                    }
                }
                o.put("kind", kind);
                boolean connected = false;
                try {
                    java.lang.reflect.Method m = d.getClass().getMethod("isConnected");
                    connected = (Boolean) m.invoke(d);
                } catch (Exception ignored) {}
                o.put("connected", connected);
                arr.put(o);
            }
        } catch (Exception e) {
            Log.w(TAG, "queryBondedDevicesJson failed: " + e);
            return null;
        }
        return arr.toString();
    }

    /** Set a stream's volume from a percentage: arg = stream * 1000 + percent (no su, instant). */
    public static void setStreamVolumePct(int arg) {
        CompositorActivity act = sInstance;
        if (act == null) throw new IllegalStateException("no activity");
        int stream = arg / 1000;
        int pct = Math.max(0, Math.min(100, arg % 1000));
        android.media.AudioManager am =
                (android.media.AudioManager) act.getSystemService(Context.AUDIO_SERVICE);
        int max = am.getStreamMaxVolume(stream);
        am.setStreamVolume(stream, Math.round(pct * max / 100f), 0);
    }

    /**
     * A volume key (as Android and iOS): one step of the stream it belongs to now, returned as
     * "stream:percent" — the call's volume during a call; while the phone rings, the ringer goes
     * quiet ("silenced:0"); the media volume while something plays (Android or Linux sound); the
     * ringer (and notifications) otherwise. Silent / vibrate follow the ringer at its bottom.
     */
    public static String volumeKey(boolean up) {
        CompositorActivity act = sInstance;
        if (act == null) return "";
        android.media.AudioManager am = act.getSystemService(android.media.AudioManager.class);
        android.telecom.TelecomManager tm = act.getSystemService(android.telecom.TelecomManager.class);
        int mode = am.getMode();
        boolean ringing = mode == android.media.AudioManager.MODE_RINGTONE || EnzInCallService.isRinging();
        if (ringing) {
            try { tm.silenceRinger(); } catch (Exception e) { Log.w(TAG, "silence: " + e); }
            return "silenced:0";
        }
        String name;
        int stream;
        if (mode == android.media.AudioManager.MODE_IN_CALL || mode == android.media.AudioManager.MODE_IN_COMMUNICATION
                || EnzInCallService.hasCall()) {
            name = "call";
            stream = android.media.AudioManager.STREAM_VOICE_CALL;
        } else if (am.isMusicActive()) {
            name = "media";
            stream = android.media.AudioManager.STREAM_MUSIC;
        } else {
            name = "ring";
            stream = android.media.AudioManager.STREAM_RING;
        }
        int dir = up ? android.media.AudioManager.ADJUST_RAISE : android.media.AudioManager.ADJUST_LOWER;
        try {
            am.adjustStreamVolume(stream, dir, 0);
        } catch (SecurityException e) {
            // (Do Not Disturb forbids turning the ringer to silent from here: the step stays)
            Log.w(TAG, "volume: " + e);
        }
        return name + ":" + streamPct(am, stream);
    }

    public static String volumeKeyUp() { return volumeKey(true); }

    public static String volumeKeyDown() { return volumeKey(false); }

    private static int streamPct(android.media.AudioManager am, int stream) {
        int max = am.getStreamMaxVolume(stream);
        return max <= 0 ? 0 : Math.round(am.getStreamVolume(stream) * 100f / max);
    }

    // ---- Android apps inside the shell (VdHelper / VdBridge) ----

    /** Path of our APK (the root helper runs VdHelper from it via app_process) */
    public static String apkPath() {
        CompositorActivity act = sInstance;
        return act != null ? act.getPackageCodePath() : "";
    }

    private static volatile boolean sKeepScreenOn;

    /**
     * An app asked for the screen to stay on (a video playing: the ScreenSaver / Inhibit
     * interfaces the shell answers); desktop mode keeps it on by its own
     */
    public static void setKeepScreenOn(boolean on) {
        sKeepScreenOn = on;
        CompositorActivity act = sInstance;
        if (act == null) return;
        act.runOnUiThread(() -> {
            if (on) {
                act.getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            } else if (!sDesktopMode) {
                act.getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            }
        });
    }

    /**
     * Desktop mode (the shell is on a DisplayLink dock's monitor): the panel stays on, dimmed
     * low, and shows a quiet card. Returns that card as RGBA pixels (pw×ph), or null when off.
     */
    public static byte[] desktopMode(boolean on, int pw, int ph, int mw, int mh) {
        sDesktopMode = on;
        CompositorActivity act = sInstance;
        if (act != null) {
            act.runOnUiThread(() -> {
                WindowManager.LayoutParams lp = act.getWindow().getAttributes();
                if (on) {
                    act.getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                    lp.screenBrightness = 0.04f;
                    // the mouse belongs to the monitor: relative motion, no Android pointer
                    act.getWindow().getDecorView().requestPointerCapture();
                } else {
                    act.getWindow().getDecorView().releasePointerCapture();
                    if (!sKeepScreenOn) act.getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                    lp.screenBrightness = WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE;
                }
                act.getWindow().setAttributes(lp);
            });
        }
        if (!on || pw <= 0 || ph <= 0) return null;
        try {
            return desktopCard(pw, ph, mw, mh);
        } catch (Throwable t) {
            Log.w(TAG, "desktop card", t);
            return null;
        }
    }

    private static byte[] desktopCard(int w, int h, int mw, int mh) {
        android.graphics.Bitmap bmp = android.graphics.Bitmap.createBitmap(w, h, android.graphics.Bitmap.Config.ARGB_8888);
        android.graphics.Canvas c = new android.graphics.Canvas(bmp);
        float u = w / 360f; // one dp of the 360 dp wide panel
        c.drawColor(0xFF000000);
        float cx = w / 2f, cy = h * 0.42f;
        // a soft glow behind the glyph
        android.graphics.Paint glow = new android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG);
        glow.setShader(new android.graphics.RadialGradient(cx, cy, 150 * u,
                new int[] {0x335B7CFA, 0x105B7CFA, 0x00000000}, new float[] {0f, 0.5f, 1f},
                android.graphics.Shader.TileMode.CLAMP));
        c.drawCircle(cx, cy, 150 * u, glow);
        // the monitor glyph: a rounded screen on a stand
        android.graphics.Paint line = new android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG);
        line.setStyle(android.graphics.Paint.Style.STROKE);
        line.setStrokeWidth(3.2f * u);
        line.setStrokeCap(android.graphics.Paint.Cap.ROUND);
        line.setColor(0xFFE6E8F0);
        float sw = 92 * u, sh = 60 * u;
        android.graphics.RectF screen = new android.graphics.RectF(cx - sw / 2, cy - sh / 2 - 8 * u, cx + sw / 2, cy + sh / 2 - 8 * u);
        c.drawRoundRect(screen, 9 * u, 9 * u, line);
        c.drawLine(cx, screen.bottom, cx, screen.bottom + 12 * u, line);
        c.drawLine(cx - 22 * u, screen.bottom + 13 * u, cx + 22 * u, screen.bottom + 13 * u, line);
        android.graphics.Paint dot = new android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG);
        dot.setColor(0xFF7C9BFF);
        c.drawCircle(cx, screen.centerY(), 5 * u, dot);
        // title and details
        android.graphics.Paint title = new android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG);
        title.setColor(0xFFF2F3F7);
        title.setTextSize(26 * u);
        title.setTextAlign(android.graphics.Paint.Align.CENTER);
        title.setTypeface(android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL));
        title.setLetterSpacing(-0.01f);
        float ty = screen.bottom + 70 * u;
        c.drawText("Desktop mode", cx, ty, title);
        android.graphics.Paint sub = new android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG);
        sub.setColor(0xFF9096A8);
        sub.setTextSize(14.5f * u);
        sub.setTextAlign(android.graphics.Paint.Align.CENTER);
        sub.setTypeface(android.graphics.Typeface.create("sans-serif", android.graphics.Typeface.NORMAL));
        c.drawText("Showing on the " + mw + " × " + mh + " display", cx, ty + 30 * u, sub);
        android.graphics.Paint hint = new android.graphics.Paint(sub);
        hint.setColor(0xFF5C6273);
        hint.setTextSize(12.5f * u);
        // (with the desktop session up the panel is a touchpad; see touchpad.rs)
        c.drawText("This screen is a touchpad: tap to click,", cx, h - 92 * u, hint);
        c.drawText("two fingers to scroll or right-click", cx, h - 72 * u, hint);
        java.nio.ByteBuffer buf = java.nio.ByteBuffer.allocate(w * h * 4);
        bmp.copyPixelsToBuffer(buf); // ARGB_8888 is RGBA in memory
        bmp.recycle();
        return buf.array();
    }

    /** A USB device of this vendor is attached (listing needs no permission) */
    public static boolean usbVendorPresent(int vendor) {
        CompositorActivity act = sInstance;
        if (act == null) return false;
        try {
            android.hardware.usb.UsbManager um = act.getSystemService(android.hardware.usb.UsbManager.class);
            if (um == null) return false;
            for (android.hardware.usb.UsbDevice d : um.getDeviceList().values()) {
                if (d.getVendorId() == vendor) return true;
            }
        } catch (Throwable t) {
            Log.w(TAG, "usb list", t);
        }
        return false;
    }

    public static int vdGeneration(int slot) { return VdBridge.generation(slot); }
    public static boolean vdAttach(int slot, int tex) { return VdBridge.attach(slot, tex); }
    public static boolean vdUpdate(int slot) { return VdBridge.update(slot); }
    /**
     * While an Android app shows in the shell's frame, our window must not take focus on touch:
     * a touch here would move Android's top focus away from the app's display and close its
     * keyboard after every key. Keys (Back, volume) then go to the app / the system.
     */
    public static void setWindowFocusable(boolean focusable) {
        CompositorActivity act = sInstance;
        if (act == null) return;
        act.runOnUiThread(() -> {
            int f = android.view.WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE;
            if (focusable) act.getWindow().clearFlags(f);
            else act.getWindow().addFlags(f);
        });
    }

    /** User-visible name of an installed package (privacy indicators); the package if unknown */
    public static String appLabel(String pkg) {
        CompositorActivity act = sInstance;
        if (act == null) return pkg;
        try {
            android.content.pm.PackageManager pm = act.getPackageManager();
            return String.valueOf(pm.getApplicationLabel(pm.getApplicationInfo(pkg, 0)));
        } catch (Exception e) {
            return pkg;
        }
    }

    /** Render thread: detach (deletes the GL texture) and free the Android app surface */
    public static void vdRelease(int slot) { VdBridge.releaseFromGl(slot); }
    public static void vdResize(int slot, int w, int h) { VdBridge.resize(slot, w, h); }

    /**
     * Launcher apps as JSON [{label, component, icon}] for the shell's Android apps list; icons
     * are written as PNGs to cache/android-icons (the chroot sees them under /androidcache).
     */
    public static String queryLauncherAppsJson() {
        CompositorActivity act = sInstance;
        if (act == null) return "[]";
        org.json.JSONArray arr = new org.json.JSONArray();
        try {
            android.content.pm.PackageManager pm = act.getPackageManager();
            Intent i = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER);
            java.io.File dir = new java.io.File(EnzShared.dir(act), "android-icons");
            dir.mkdirs();
            dir.setReadable(true, false);
            dir.setExecutable(true, false);
            for (android.content.pm.ResolveInfo ri : pm.queryIntentActivities(i, 0)) {
                String pkg = ri.activityInfo.packageName;
                // (the stock apps the shell stands in for: the Phone app stays enabled for Telecom)
                if (pkg.equals(act.getPackageName()) || EnzApps.moduleDisabled(pkg)) continue;
                String comp = pkg + "/" + ri.activityInfo.name;
                java.io.File icon = new java.io.File(dir, pkg + ".png");
                if (!icon.exists()) {
                    try {
                        android.graphics.drawable.Drawable d = ri.loadIcon(pm);
                        int sz = 144;
                        android.graphics.Bitmap b = android.graphics.Bitmap.createBitmap(sz, sz, android.graphics.Bitmap.Config.ARGB_8888);
                        android.graphics.Canvas c = new android.graphics.Canvas(b);
                        d.setBounds(0, 0, sz, sz);
                        d.draw(c);
                        try (java.io.FileOutputStream fo = new java.io.FileOutputStream(icon)) {
                            b.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, fo);
                        }
                        icon.setReadable(true, false);
                    } catch (Exception ignored) {}
                }
                org.json.JSONObject o = new org.json.JSONObject();
                o.put("label", String.valueOf(ri.loadLabel(pm)));
                o.put("component", comp);
                o.put("icon", "/androidcache/android-icons/" + pkg + ".png");
                arr.put(o);
            }
        } catch (Exception e) {
            Log.w(TAG, "launcher apps: " + e.getMessage());
        }
        return arr.toString();
    }

    private static android.net.wifi.WifiManager.MulticastLock sAppLinkLock;

    /** App Link on: let LAN broadcasts in (the PC finds the phone; Wi-Fi power saving drops them) */
    public static void setAppLinkMulticast(boolean on) {
        CompositorActivity act = sInstance;
        if (act == null) return;
        try {
            if (on && sAppLinkLock == null) {
                android.net.wifi.WifiManager wm = (android.net.wifi.WifiManager)
                        act.getApplicationContext().getSystemService(Context.WIFI_SERVICE);
                sAppLinkLock = wm.createMulticastLock("enzimos-applink");
                sAppLinkLock.setReferenceCounted(false);
                sAppLinkLock.acquire();
            } else if (!on && sAppLinkLock != null) {
                sAppLinkLock.release();
                sAppLinkLock = null;
            }
        } catch (Exception e) {
            Log.w(TAG, "App Link multicast lock: " + e);
        }
    }

    /** Shell dismissed an Android notification: cancel it in Android too (bridge, JNI) */
    public static void dismissAndroidNotification(String key) {
        EnzNotificationListener.dismissKey(key);
    }

    /** Shell "Clear all": clears every clearable Android notification (ongoing ones stay) */
    public static void clearAndroidNotifications() {
        EnzNotificationListener.dismissAll();
    }

    /**
     * A haptic for the shell's and the compositor's requests. The old one-shot of `durationMs` at
     * full strength felt harsh, so the duration now picks a tuned effect, played lightly (the
     * motor's primitives, scaled): up to 8 ms a key tap, 9–14 a tick (arming, snapping), 15–24 a
     * click (a confirmation), 25–39 a firm click, 40 and over the error double click (a wrong PIN).
     */
    public static void triggerHaptic(int durationMs) {
        if (durationMs <= 8) {
            playHaptic(new int[] { VibrationEffect.Composition.PRIMITIVE_TICK }, new float[] { 0.45f }, new int[] { 0 }, VibrationEffect.EFFECT_TICK, durationMs);
        } else if (durationMs <= 14) {
            playHaptic(new int[] { VibrationEffect.Composition.PRIMITIVE_TICK }, new float[] { 0.75f }, new int[] { 0 }, VibrationEffect.EFFECT_TICK, durationMs);
        } else if (durationMs <= 24) {
            playHaptic(new int[] { VibrationEffect.Composition.PRIMITIVE_CLICK }, new float[] { 0.5f }, new int[] { 0 }, VibrationEffect.EFFECT_CLICK, durationMs);
        } else if (durationMs <= 39) {
            playHaptic(new int[] { VibrationEffect.Composition.PRIMITIVE_CLICK }, new float[] { 0.75f }, new int[] { 0 }, VibrationEffect.EFFECT_CLICK, durationMs);
        } else {
            playHaptic(new int[] { VibrationEffect.Composition.PRIMITIVE_CLICK, VibrationEffect.Composition.PRIMITIVE_CLICK },
                new float[] { 0.6f, 0.6f }, new int[] { 0, 80 }, VibrationEffect.EFFECT_DOUBLE_CLICK, 30);
        }
    }

    private static long sLastReject;

    /** A finger the sensor didn't take (not enrolled, or a partial read): two light ticks */
    static void hapticReject() {
        long now = android.os.SystemClock.uptimeMillis();
        // (a help and a failure for the same touch play once)
        if (now - sLastReject < 400) return;
        sLastReject = now;
        playHaptic(new int[] { VibrationEffect.Composition.PRIMITIVE_TICK, VibrationEffect.Composition.PRIMITIVE_TICK },
            new float[] { 0.6f, 0.6f }, new int[] { 0, 70 }, VibrationEffect.EFFECT_DOUBLE_CLICK, 12);
    }

    /**
     * Primitives (scale, delay before each) where the motor has them; else Android's predefined
     * effect; else a short one-shot at a moderate strength
     */
    private static void playHaptic(int[] prims, float[] scales, int[] delays, int predefined, int fallbackMs) {
        CompositorActivity act = sInstance;
        if (act == null) return;
        try {
            Vibrator v = (Vibrator) act.getSystemService(Context.VIBRATOR_SERVICE);
            if (v == null || !v.hasVibrator()) return;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && v.areAllPrimitivesSupported(prims)) {
                VibrationEffect.Composition c = VibrationEffect.startComposition();
                for (int i = 0; i < prims.length; i++) c.addPrimitive(prims[i], scales[i], delays[i]);
                v.vibrate(c.compose());
            } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                // (motors without composition: each step as Android's tuned tick or click, at its
                // delay, so two light ticks stay two light ticks)
                if (prims.length == 1) {
                    v.vibrate(VibrationEffect.createPredefined(predefined));
                } else {
                    android.os.Handler h = new android.os.Handler(android.os.Looper.getMainLooper());
                    long at = 0;
                    for (int i = 0; i < prims.length; i++) {
                        at += delays[i];
                        final int effect = prims[i] == VibrationEffect.Composition.PRIMITIVE_TICK
                            ? VibrationEffect.EFFECT_TICK : VibrationEffect.EFFECT_CLICK;
                        h.postDelayed(() -> {
                            try { v.vibrate(VibrationEffect.createPredefined(effect)); } catch (Exception ignored) {}
                        }, at);
                    }
                }
            } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                int amp = v.hasAmplitudeControl() ? 110 : VibrationEffect.DEFAULT_AMPLITUDE;
                v.vibrate(VibrationEffect.createOneShot(Math.min(fallbackMs, 20), amp));
            } else {
                v.vibrate(Math.min(fallbackMs, 20));
            }
        } catch (Exception e) {
            Log.w(TAG, "Haptic failed: " + e.getMessage());
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        handleSendTo(intent);
    }

    /**
     * Another app asked to text someone (smsto:/sms: link, "Send message" in a contact card…):
     * the shell opens that conversation in its Messages app.
     */
    private static void handleSendTo(Intent intent) {
        if (intent == null) return;
        String a = intent.getAction();
        // Dial requests (enzimOS holds the Dialer role): the shell's Phone keypad, number filled in
        // but never called
        if (Intent.ACTION_DIAL.equals(a) || (Intent.ACTION_VIEW.equals(a) && intent.getData() != null
                && "tel".equalsIgnoreCase(intent.getData().getScheme()))) {
            android.net.Uri t = intent.getData();
            String n = t != null && t.getSchemeSpecificPart() != null ? t.getSchemeSpecificPart() : "";
            shellGesture("open_phone:" + n.replaceAll("[^0-9+*#]", ""));
            return;
        }
        if (!Intent.ACTION_SENDTO.equals(a) && !Intent.ACTION_SEND.equals(a) && !Intent.ACTION_VIEW.equals(a)) return;
        android.net.Uri d = intent.getData();
        if (d == null || d.getScheme() == null || !d.getScheme().toLowerCase().matches("smsto|sms|mmsto|mms")) return;
        String num = d.getSchemeSpecificPart();
        if (num == null) num = "";
        num = num.split("\\?")[0].replaceAll("[^0-9+*#]", "");
        shellGesture("open_messages:" + num);
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        handleSendTo(getIntent());
        sInstance = this;
        // enzimOS's sound set as the phone's defaults, Android's system sounds off (once per phone)
        EnzSounds.applyDefaults(getApplicationContext());
        Log.i(TAG, "CompositorActivity onCreate");
        EnzMissedCalls.restore(getApplicationContext());
        blackenAndroidLockWallpaper();
        // desktop mode on a monitor the phone drives itself (DisplayPort over USB-C)
        EnzMonitor.start(this);
        watchUserUnlock();

        // Show our enzimOS Lockscreen directly on wake without showing Android's Keyguard UI.
        // Never "turn screen on": Android re-applies it whenever the keyguard re-evaluates our
        // window (it locks 5 s after the screen went off), which woke the phone right back up
        // (PowerManager: WAKE_REASON_GESTURE / BOUNCER_DOZING). Power key, fingerprint and the
        // in-call wake lock wake the screen.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1) {
            setShowWhenLocked(true);
            setTurnScreenOn(false);
        } else {
            getWindow().addFlags(WindowManager.LayoutParams.FLAG_SHOW_WHEN_LOCKED);
        }

        mScreenReceiver = new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                String action = intent.getAction();
                if (Intent.ACTION_SCREEN_OFF.equals(action)) {
                    cancelBiometricAuth();
                    Log.i(TAG, "Screen OFF -> locking the lock screen");
                    // Keep Android's status bar hidden through the next wake (see onPause)
                    setAndroidStatusBarLocked(true);
                    try { onScreenLocked(); } catch (Throwable ignored) {}
                } else if (Intent.ACTION_SCREEN_ON.equals(action)) {
                    Log.i(TAG, "Screen ON -> waking the lock screen / biometrics");
                    try { onScreenWoke(); } catch (Throwable ignored) {}
                    dismissInsecureKeyguard();
                } else {
                    onUsbChanged();
                }
            }
        };
        IntentFilter filter = new IntentFilter();
        filter.addAction(Intent.ACTION_SCREEN_OFF);
        filter.addAction(Intent.ACTION_SCREEN_ON);
        filter.addAction(android.hardware.usb.UsbManager.ACTION_USB_DEVICE_ATTACHED);
        filter.addAction(android.hardware.usb.UsbManager.ACTION_USB_DEVICE_DETACHED);
        registerReceiver(mScreenReceiver, filter);

        // Pre-initialize monitor singletons
        // The native code will receive callbacks once startMonitoring() is called
        WifiStateMonitor.getInstance(this);
        BluetoothStateMonitor.getInstance(this);
        FlashlightController.getInstance(this);
        RotationController.getInstance(this);
        AirplaneModeController.getInstance(this);
        BrightnessController.getInstance(this);
        AndroidSettingsMonitor.getInstance(this).start();
        // Linux apps' sound (PulseAudio pipe sink in the chroot) → Android media stream
        AudioBridge.start(getApplicationContext());

        // Android → Linux clipboard: text copied on the Android side (e.g. a code from a
        // notification's "Copy" action) becomes pasteable in Linux apps. We are the focused
        // app, so Android 10+ lets us read it. (No Linux → Android direction: setting the clip
        // pops Android 13+'s clipboard overlay over the shell on every copy.)
        try {
            final android.content.ClipboardManager cm =
                    (android.content.ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
            if (cm != null) {
                cm.addPrimaryClipChangedListener(() -> {
                    try {
                        android.content.ClipData clip = cm.getPrimaryClip();
                        if (clip == null || clip.getItemCount() == 0) return;
                        CharSequence t = clip.getItemAt(0).coerceToText(this);
                        if (t != null && t.length() > 0 && t.length() < 1_000_000) {
                            onAndroidClipboardText(t.toString());
                        }
                    } catch (Throwable e) {
                        Log.w(TAG, "clipboard read failed: " + e.getMessage());
                    }
                });
            }
        } catch (Throwable e) {
            Log.w(TAG, "clipboard listener: " + e.getMessage());
        }

        // Dev hook (adb only: the sender needs WRITE_SECURE_SETTINGS, which the shell user has
        // and normal apps don't): `am broadcast -a dev.enzim.mobile.DEV_SET_CLIP --es text …`
        try {
            devClip = new BroadcastReceiver() {
                @Override
                public void onReceive(Context context, Intent intent) {
                    String t = intent.getStringExtra("text");
                    android.content.ClipboardManager cm =
                            (android.content.ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
                    if (t != null && cm != null) {
                        cm.setPrimaryClip(android.content.ClipData.newPlainText("enzimOS dev", t));
                    }
                }
            };
            IntentFilter f = new IntentFilter("dev.enzim.mobile.DEV_SET_CLIP");
            if (Build.VERSION.SDK_INT >= 33) {
                registerReceiver(devClip, f, "android.permission.WRITE_SECURE_SETTINGS", null, Context.RECEIVER_EXPORTED);
            } else {
                registerReceiver(devClip, f, "android.permission.WRITE_SECURE_SETTINGS", null);
            }
        } catch (Throwable e) {
            Log.w(TAG, "dev clip receiver: " + e.getMessage());
        }
    }
    
    @Override
    protected void onResume() {
        super.onResume();
        Log.i(TAG, "CompositorActivity onResume - starting monitors");
        lastResumeMs = System.currentTimeMillis();
        
        // Start monitoring when activity is visible
        enableImmersiveFullscreen();
        setAndroidStatusBarLocked(true);
        dismissInsecureKeyguard();
        WifiStateMonitor.getInstance(this).startMonitoring();
        BluetoothStateMonitor.getInstance(this).startMonitoring();
        FlashlightController.getInstance(this).startMonitoring();
        RotationController.getInstance(this).startMonitoring();
        AirplaneModeController.getInstance(this).startMonitoring();
        BrightnessController.getInstance(this).startMonitoring();
    }
    
    @Override
    protected void onPause() {
        super.onPause();
        Log.i(TAG, "CompositorActivity onPause - stopping monitors");
        
        // Re-enable Android's status bar only when another Android app really takes over.
        // Screen off / keyguard also pause us: lifting the flags then made Android's own status
        // icons flash for ~130 ms on every wake, until onResume disabled them again.
        if (!screenOffOrLocked()) {
            setAndroidStatusBarLocked(false);
        }
        // Stop monitoring when activity is not visible to save battery
        WifiStateMonitor.getInstance(this).stopMonitoring();
        BluetoothStateMonitor.getInstance(this).stopMonitoring();
        FlashlightController.getInstance(this).stopMonitoring();
        RotationController.getInstance(this).stopMonitoring();
        AirplaneModeController.getInstance(this).stopMonitoring();
        BrightnessController.getInstance(this).stopMonitoring();
    }
    
    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            enableImmersiveFullscreen();
            setAndroidStatusBarLocked(true);
            reportDisplayCutout();
            reportBiometricAvailability();
            // focus comes back (a dialog, the lock): take the mouse again
            if (sDesktopMode) getWindow().getDecorView().requestPointerCapture();
        }
    }

    @Override
    public void onAttachedToWindow() {
        super.onAttachedToWindow();
        reportDisplayCutout();
    }

    private void reportDisplayCutout() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) return;
        try {
            WindowInsets insets = getWindow().getDecorView().getRootWindowInsets();
            if (insets == null) return;
            DisplayCutout cutout = insets.getDisplayCutout();
            if (cutout == null) {
                onDisplayCutoutChanged(0, 0, 0, 0, 0);
                return;
            }
            int safeTop = cutout.getSafeInsetTop();
            int left = 0, top = 0, right = 0, bottom = 0;
            List<Rect> rects = cutout.getBoundingRects();
            if (rects != null) {
                for (Rect r : rects) {
                    if (r.top <= safeTop && r.width() > 0 && r.height() > 0) {
                        left = r.left;
                        top = r.top;
                        right = r.right;
                        bottom = r.bottom;
                        break;
                    }
                }
            }
            Log.i(TAG, "DisplayCutout reported: safeTop=" + safeTop + " rect=[" + left + "," + top + "," + right + "," + bottom + "]");
            onDisplayCutoutChanged(safeTop, left, top, right, bottom);
        } catch (Throwable t) {
            Log.w(TAG, "Could not report DisplayCutout: " + t.getMessage());
        }
    }

    /** The receiver below is registered once per process */
    private static boolean sUnlockWatch;

    /**
     * After a reboot the activity starts as HOME before the first unlock: the shell's lock screen
     * then stands in for Android's and unlocks the user with Android's PIN (EnzUnlockRoot). The
     * shell learns the state through the bridge (android_user_locked).
     */
    private void watchUserUnlock() {
        android.os.UserManager um = getSystemService(android.os.UserManager.class);
        boolean locked = um != null && !um.isUserUnlocked();
        // (NativeActivity loads the library for its own use only: Java's native methods link
        // once it is loaded through System.loadLibrary, as WifiStateMonitor does later)
        try {
            System.loadLibrary("compositor");
            onUserLockChanged(locked);
        } catch (UnsatisfiedLinkError e) {
            Log.w(TAG, "user lock state: " + e.getMessage());
        }
        if (!locked || sUnlockWatch) return;
        sUnlockWatch = true;
        Log.i(TAG, "started before the first unlock: the shell's lock screen asks for Android's PIN");
        BroadcastReceiver r = new BroadcastReceiver() {
            @Override
            public void onReceive(Context c, Intent i) {
                Log.i(TAG, "user unlocked");
                onUserLockChanged(false);
            }
        };
        IntentFilter f = new IntentFilter(Intent.ACTION_USER_UNLOCKED);
        if (Build.VERSION.SDK_INT >= 33) {
            getApplicationContext().registerReceiver(r, f, Context.RECEIVER_NOT_EXPORTED);
        } else {
            getApplicationContext().registerReceiver(r, f);
        }
        // unlocked between the check and the registration: the broadcast is gone already
        if (um.isUserUnlocked()) onUserLockChanged(false);
    }

    /**
     * Android's own lock screen gets a black wallpaper (once): it stays locked under the shell's
     * and can show for a split second on a sluggish wake, which should then be all but black.
     * Only the lock wallpaper (FLAG_LOCK); Android's home wallpaper is never seen here.
     */
    private void blackenAndroidLockWallpaper() {
        // Runs in onCreate, which after a reboot comes before the user's first unlock: only
        // device-protected storage is readable then (credential-encrypted SharedPreferences
        // throw). Never let it fail onCreate: a crash here leaves a black screen after the PIN.
        final android.content.SharedPreferences prefs;
        try {
            prefs = createDeviceProtectedStorageContext().getSharedPreferences("enzui", MODE_PRIVATE);
            if (prefs.getBoolean("android_lock_wallpaper_black", false)) return;
        } catch (Throwable t) {
            Log.w(TAG, "lock wallpaper: prefs unavailable: " + t.getMessage());
            return;
        }
        new Thread(() -> {
            try {
                android.graphics.Bitmap black = android.graphics.Bitmap.createBitmap(32, 32, android.graphics.Bitmap.Config.ARGB_8888);
                black.eraseColor(android.graphics.Color.BLACK);
                android.app.WallpaperManager.getInstance(getApplicationContext())
                        .setBitmap(black, null, true, android.app.WallpaperManager.FLAG_LOCK);
                prefs.edit().putBoolean("android_lock_wallpaper_black", true).apply();
                Log.i(TAG, "Android's lock screen wallpaper set to black");
            } catch (Throwable t) {
                Log.w(TAG, "Couldn't blacken Android's lock wallpaper: " + t.getMessage());
            }
        }, "lock-wallpaper").start();
    }

    /**
     * Android's keyguard with no PIN / pattern / password behind it is dismissed (on resume and on
     * every wake): the shell's lock screen stands in for it. A swipe-only keyguard left showing
     * (the Android PIN removed while the phone runs, in the shell's Settings or Android's) keeps
     * SystemUI's shade window focused over the shell after the next screen-off: it takes the top
     * strip of every touch, so a pull from the very top edge opens nothing until a reboot (the
     * boot service dismisses it then). With a PIN it stays: dismissing would raise Android's bouncer.
     */
    private void dismissInsecureKeyguard() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return;
        try {
            android.os.PowerManager pm = (android.os.PowerManager) getSystemService(Context.POWER_SERVICE);
            android.app.KeyguardManager km = (android.app.KeyguardManager) getSystemService(Context.KEYGUARD_SERVICE);
            if (pm == null || km == null || !pm.isInteractive()) return;
            if (km.isKeyguardLocked() && !km.isDeviceSecure()) {
                Log.i(TAG, "Android's swipe keyguard is showing with no PIN behind it: dismissing it");
                km.requestDismissKeyguard(this, null);
            }
        } catch (Throwable t) {
            Log.w(TAG, "keyguard dismiss: " + t.getMessage());
        }
    }

    /** The pause comes from the screen going off or the keyguard, not from another app */
    private boolean screenOffOrLocked() {
        try {
            android.os.PowerManager pm = (android.os.PowerManager) getSystemService(Context.POWER_SERVICE);
            if (pm != null && !pm.isInteractive()) return true;
            android.app.KeyguardManager km = (android.app.KeyguardManager) getSystemService(Context.KEYGUARD_SERVICE);
            return km != null && km.isKeyguardLocked();
        } catch (Throwable t) {
            return false;
        }
    }

    private void enableImmersiveFullscreen() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            WindowManager.LayoutParams lp = getWindow().getAttributes();
            lp.layoutInDisplayCutoutMode = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R
                ? WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                : WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
            getWindow().setAttributes(lp);
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            getWindow().setDecorFitsSystemWindows(false);
            WindowInsetsController controller = getWindow().getInsetsController();
            if (controller != null) {
                controller.hide(WindowInsets.Type.statusBars() | WindowInsets.Type.navigationBars());
                // SHOW_TRANSIENT_BARS_BY_SWIPE: a swipe from the top edge stays ours, so the Control
                // Center follows the finger down as it does from the middle of Home. (With
                // BEHAVIOR_DEFAULT Android takes the swipe for its own bars: it cancels our touch a
                // few dp in, and the Control Center can only jump open.)
                controller.setSystemBarsBehavior(
                    WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                );
            }
            getWindow().getDecorView().setOnApplyWindowInsetsListener((v, insets) -> {
                boolean sbVis = insets.isVisible(WindowInsets.Type.statusBars());
                boolean navVis = insets.isVisible(WindowInsets.Type.navigationBars());
                long now = System.currentTimeMillis();
                if (sbVis && !lastStatusBarVisible && (now - lastResumeMs > 1200) && (now - lastTopPullMs > 450)) {
                    lastTopPullMs = now;
                    Log.i(TAG, "Android transient status bar triggered -> opening the Control Center");
                    onTopEdgePull();
                }
                if (sbVis || navVis) {
                    // Must post() so InsetsController.hide() runs after the current inset dispatch pass
                    v.post(() -> {
                        WindowInsetsController c = getWindow().getInsetsController();
                        if (c != null) {
                            c.hide(WindowInsets.Type.statusBars() | WindowInsets.Type.navigationBars());
                        }
                    });
                }
                lastStatusBarVisible = sbVis;
                return v.onApplyWindowInsets(insets);
            });
        } else {
            getWindow().getDecorView().setSystemUiVisibility(
                View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                    | View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                    | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                    | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                    | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                    | View.SYSTEM_UI_FLAG_FULLSCREEN
            );
        }
    }

    /**
     * Suppress Android's own top notification shade / Quick Settings pull-down while
     * our Linux phone shell is active, so swiping down from the top edge opens OUR
     * Control Center instead of Android's.
     */
    private void setAndroidStatusBarLocked(final boolean locked) {
        new Thread(() -> {
            try {
                String cmd = locked
                    ? "cmd statusbar collapse; cmd statusbar send-disable-flag statusbar-expansion quick-settings notification-peek system-icons clock notification-icons home recents"
                    : "cmd statusbar send-disable-flag none";
                String suBin = "su";
                for (String candidate : new String[]{"/system/bin/su", "/debug_ramdisk/su", "/sbin/su", "/su/bin/su"}) {
                    if (new java.io.File(candidate).canExecute()) {
                        suBin = candidate;
                        break;
                    }
                }
                Process p = Runtime.getRuntime().exec(new String[]{suBin, "-c", cmd});
                p.waitFor();
            } catch (Exception e) {
                Log.w(TAG, "Could not update Android statusbar disable flags: " + e.getMessage());
            }
        }, "statusbar-lock").start();
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        int code = event.getKeyCode();
        if (code == KeyEvent.KEYCODE_VOLUME_UP || code == KeyEvent.KEYCODE_VOLUME_DOWN) {
            boolean up = code == KeyEvent.KEYCODE_VOLUME_UP;
            if (event.getAction() == KeyEvent.ACTION_DOWN) {
                boolean otherHeld = up ? mVolDownHeld : mVolUpHeld;
                boolean first = event.getRepeatCount() == 0;
                if (up) mVolUpHeld = true; else mVolDownHeld = true;
                if (otherHeld && first) {
                    // Both volume keys: a screenshot. The first key's step is taken back.
                    try { onHardwareVolumeKey(up ? 7 : -7); } catch (Throwable ignored) {}
                    try { onHardwareScreenshot(); } catch (Throwable ignored) {}
                } else if (!otherHeld) {
                    int delta = up ? 7 : -7;
                    try { onHardwareVolumeKey(delta); } catch (Throwable ignored) {}
                }
            } else if (event.getAction() == KeyEvent.ACTION_UP) {
                if (up) mVolUpHeld = false; else mVolDownHeld = false;
            }
            return true;
        }
        // We are the Home app: BACK must never finish this activity (NativeActivity's default
        // would, and a recreated android_main in the same process aborts). Route it to the
        // compositor's Back (close switcher / popup / go Home) instead.
        if (code == KeyEvent.KEYCODE_BACK) {
            if (event.getAction() == KeyEvent.ACTION_UP && !event.isCanceled()) {
                try { onHardwareBack(); } catch (Throwable ignored) {}
            }
            return true;
        }
        return super.dispatchKeyEvent(event);
    }

    @Override
    public void onConfigurationChanged(android.content.res.Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        // Declared in configChanges: never recreate the activity (a second android_main in
        // this process aborts). Report the new state (e.g. Android dark theme) instead.
        try { AndroidSettingsMonitor.getInstance(this).pushSoon(); } catch (Throwable ignored) {}
    }

    @Override
    public void onBackPressed() {
        // Never finish the launcher (see dispatchKeyEvent)
    }

    /** The dev clipboard hook's receiver (unregistered in onDestroy, so a relaunch doesn't leak it) */
    private BroadcastReceiver devClip;

    @Override
    protected void onDestroy() {
        EnzMonitor.stop();
        if (devClip != null) {
            try { unregisterReceiver(devClip); } catch (Exception ignored) {}
            devClip = null;
        }
        if (mScreenReceiver != null) {
            try { unregisterReceiver(mScreenReceiver); } catch (Exception ignored) {}
            mScreenReceiver = null;
        }
        setAndroidStatusBarLocked(false);
        super.onDestroy();
        Log.i(TAG, "CompositorActivity onDestroy");
    }
}
