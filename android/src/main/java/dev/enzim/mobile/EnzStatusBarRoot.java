package dev.enzim.mobile;

import android.annotation.SuppressLint;
import android.os.Binder;
import android.os.IBinder;
import android.os.Parcel;
import android.os.Parcelable;
import android.text.TextUtils;
import android.util.Base64;

import java.util.function.Consumer;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Map;

/**
 * Android's status bar, answered by the shell: SystemUI is left out (the module's post-fs-data.sh),
 * and what Android apps still asked of it comes here instead. Android hands its status bar the
 * toasts apps show (Android 11 on draws every app's text toast in the status bar's process); this
 * registers as that status bar and passes them to the shell, which shows them.
 *
 * Runs as root through `app_process` (like VdHelper): registering a status bar takes
 * STATUS_BAR_SERVICE, which root passes. RootServices owns the pipe. Skip registration, printing `systemui`, when SystemUI is there (it is the status bar).
 *
 * Apps' BiometricPrompt comes the same way (Android shows it in its status bar's process): the
 * shell draws the prompt, a finger on an under-display sensor's mark goes to the prompt's request,
 * a PIN instead is checked by Android's lock settings and its proof handed back.
 *
 * stdout, one line each:
 *   toast <id> <long 0|1> <package> <text, base64>  |  toasthide <id>
 *   auth <request> <biometric 0|1> <pin 0|1> <confirm 0|1> <sensor> <json, base64>  (a prompt)
 *   authok  |  authhelp <text, base64>  |  autherror <code>  |  authpin <ok | wrong <ms>>  |  authend
 * stdin, one line each (the prompt's answers):
 *   cancel | negative | confirm | usepin | pin <digits> | touch <down|up> <x> <y> <size>
 */
@SuppressLint({"PrivateApi", "DiscouragedPrivateApi"})
public final class EnzStatusBarRoot {
    // Hidden BiometricConstants value used by the status bar for a non-match.
    private static final int BIOMETRIC_PAUSED_REJECTED = 100;
    static final String DESCRIPTOR = "com.android.internal.statusbar.IStatusBar";

    private static synchronized void emit(String s) {
        System.out.println(s);
        System.out.flush();
    }

    static Consumer<String> register() throws Exception {
        if (systemUiInstalled()) {
            emit("systemui");
            return null;
        }
        Bar bar = new Bar();
        SimUnlock sim = new SimUnlock(EnzStatusBarRoot::emit);
        Object service = Class.forName("com.android.internal.statusbar.IStatusBarService$Stub")
                .getMethod("asInterface", IBinder.class)
                .invoke(null, (IBinder) Class.forName("android.os.ServiceManager").getMethod("getService", String.class).invoke(null, "statusbar"));
        Object asBar = Class.forName(DESCRIPTOR + "$Stub").getMethod("asInterface", IBinder.class).invoke(null, bar);
        Class<?> barClass = Class.forName(DESCRIPTOR);
        Method register = null;
        for (Method m : service.getClass().getMethods()) {
            if (m.getName().equals("registerStatusBar") && m.getParameterTypes().length == 1) register = m;
        }
        if (register == null) {
            throw new NoSuchMethodException("registerStatusBar");
        }
        bar.service = service;
        if (register.invoke(service, barClass.cast(asBar)) == null) {
            throw new IllegalStateException("No status bar registration result");
        }
        KeyguardRoot keyguard = new KeyguardRoot();
        try { keyguard.attach(); } catch (Throwable t) { System.err.println("keyguard attach: " + t); }
        emit("ready");
        sim.watch();
        return line -> {
            try {
                if (line.equals("sim") || line.startsWith("sim ")) sim.answer(line.split(" "));
                else if (line.startsWith("keyguard ")) keyguard.show(!line.equals("keyguard unlocked"));
                else bar.answer(line.trim());
            } catch (Throwable t) {
                System.err.println("statusbar answer: " + t.getClass().getSimpleName());
            }
        };
    }

    /** SystemUI's package is installed (not left out): it registers as the status bar itself */
    private static boolean systemUiInstalled() {
        try {
            Object pm = Class.forName("android.app.ActivityThread").getMethod("getPackageManager").invoke(null);
            for (Method m : pm.getClass().getMethods()) {
                Class<?>[] t = m.getParameterTypes();
                if (m.getName().equals("getPackageInfo") && t.length == 3 && t[0] == String.class) {
                    Object flags = t[1] == long.class ? (Object) 0L : (Object) 0;
                    return m.invoke(pm, "com.android.systemui", flags, 0) != null;
                }
            }
        } catch (Throwable ignored) {
        }
        return false;
    }

    /**
     * The IStatusBar interface (oneway: every call is a transaction with no reply), its arguments
     * read the way AIDL writes them, by the interface's own method signatures: what Android's
     * version sends is what is read, whatever was added around it.
     */
    static final class Bar extends Binder {
        private final Map<Integer, Method> byCode = new HashMap<>();
        private final Map<String, Object[]> toasts = new HashMap<>();
        private Object service;
        private volatile boolean powerOpen;
        private int nextToast = 1;
        /** The prompt on screen: its receiver, request, operation (the app's challenge), user,
         * whether a match needs confirming, its sensor; null when none */
        private volatile Object promptReceiver;
        private long promptRequest, promptOperation;
        private int promptUser, promptSensor = -1;
        private boolean promptConfirm, promptDone;
        private long downAt;

        Bar() throws NoSuchMethodException {
            attachInterface(null, DESCRIPTOR);
            try {
                Class<?> stub = Class.forName(DESCRIPTOR + "$Stub");
                Class<?> iface = Class.forName(DESCRIPTOR);
                Map<String, Method> methods = new HashMap<>();
                for (Method m : iface.getMethods()) methods.put(m.getName(), m);
                for (Field f : stub.getDeclaredFields()) {
                    if (!f.getName().startsWith("TRANSACTION_")) continue;
                    Method m = methods.get(f.getName().substring("TRANSACTION_".length()));
                    if (m == null || f.getType() != int.class) continue;
                    try {
                        f.setAccessible(true);
                        byCode.put(f.getInt(null), m);
                    } catch (ReflectiveOperationException | RuntimeException ignored) {
                        // One unavailable transaction must not disable later ones.
                    }
                }
            } catch (Throwable t) {
                System.err.println("statusbar: " + t);
            }
            for (String required : new String[] {"showToast", "hideToast", "showAuthenticationDialog",
                    "hideAuthenticationDialog", "onBiometricAuthenticated", "onBiometricHelp",
                    "onBiometricError", "showShutdownUi"}) {
                if (!hasCall(required)) throw new NoSuchMethodException(required);
            }
            if (!hasCall("showGlobalActionsMenu") && !hasCall("showOrHideGlobalActionsMenu")) {
                throw new NoSuchMethodException("global actions");
            }
        }

        private boolean hasCall(String name) {
            for (Method m : byCode.values()) if (m.getName().equals(name)) return true;
            return false;
        }

        @Override
        protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) {
            if (code == INTERFACE_TRANSACTION) {
                if (reply != null) reply.writeString(DESCRIPTOR);
                return true;
            }
            Method m = byCode.get(code);
            if (m == null) return true;
            try {
                data.enforceInterface(DESCRIPTOR);
                Object[] a = read(data, m.getParameterTypes());
                if (a != null) handle(m.getName(), a);
                // (a call with an argument type it can't read: one the shell doesn't answer)
            } catch (Throwable t) {
                System.err.println("statusbar " + m.getName() + ": " + t);
            }
            return true;
        }

        private void handle(String name, Object[] a) throws Exception {
            switch (name) {
                case "showOrHideGlobalActionsMenu":
                    if (powerOpen) { emit("powerhide"); break; }
                    // fall through
                case "showGlobalActionsMenu":
                    powerOpen = true;
                    emit("power");
                    break;
                case "showShutdownUi":
                    emit(Boolean.TRUE.equals(a[0]) ? "restarting" : "shutdown");
                    break;
                case "showToast": {
                    // (uid, package, token, text, window token, duration, callback, display)
                    String pkg = (String) a[1];
                    IBinder token = (IBinder) a[2];
                    CharSequence text = (CharSequence) a[3];
                    int duration = (Integer) a[5];
                    Object callback = a[6];
                    int id;
                    synchronized (this) {
                        id = nextToast++;
                        toasts.put(pkg + "/" + System.identityHashCode(token), new Object[] {id, callback});
                    }
                    String b64 = Base64.encodeToString(String.valueOf(text).getBytes(StandardCharsets.UTF_8), Base64.NO_WRAP);
                    emit("toast " + id + " " + (duration == 1 ? 1 : 0) + " " + pkg + " " + b64);
                    // (Android times the toast and asks for it to go: shown now, as far as it knows)
                    call(callback, "onToastShown");
                    break;
                }
                case "hideToast": {
                    String pkg = (String) a[0];
                    IBinder token = (IBinder) a[1];
                    Object[] t;
                    synchronized (this) {
                        t = toasts.remove(pkg + "/" + System.identityHashCode(token));
                    }
                    if (t != null) {
                        emit("toasthide " + t[0]);
                        call(t[1], "onToastHidden");
                    }
                    break;
                }
                case "showAuthenticationDialog": {
                    // (PromptInfo, receiver, sensor ids, credential allowed, confirmation
                    // required, user, operation, package, request)
                    Object info = a[0];
                    int[] sensors = (int[]) a[2];
                    boolean pin = (Boolean) a[3];
                    boolean confirm = (Boolean) a[4];
                    synchronized (this) {
                        promptReceiver = a[1];
                        promptUser = (Integer) a[5];
                        promptOperation = (Long) a[6];
                        promptRequest = (Long) a[8];
                        promptConfirm = confirm;
                        promptSensor = sensors != null && sensors.length > 0 ? sensors[0] : -1;
                        promptDone = false;
                    }
                    pinRequested = false;
                    org.json.JSONObject j = new org.json.JSONObject();
                    j.put("title", str(info, "getTitle"));
                    j.put("subtitle", str(info, "getSubtitle"));
                    j.put("description", str(info, "getDescription"));
                    j.put("negative", str(info, "getNegativeButtonText"));
                    j.put("package", a[7]);
                    String b64 = Base64.encodeToString(j.toString().getBytes(StandardCharsets.UTF_8), Base64.NO_WRAP);
                    emit("auth " + promptRequest + " " + (promptSensor >= 0 ? 1 : 0) + " " + (pin ? 1 : 0) + " "
                            + (confirm ? 1 : 0) + " " + promptSensor + " " + b64);
                    // the prompt is up: Android starts the sensor now
                    invoke(a[1], "onDialogAnimatedIn", new Class<?>[] {boolean.class}, true);
                    break;
                }
                case "onBiometricAuthenticated": {
                    emit("authok");
                    if (!promptConfirm) {
                        // (the tick for a moment, then away, as Android's own prompt)
                        dismissLater(450, 4);
                    }
                    break;
                }
                case "onBiometricHelp": {
                    String msg = a[1] == null ? "" : (String) a[1];
                    emit("authhelp " + Base64.encodeToString(msg.getBytes(StandardCharsets.UTF_8), Base64.NO_WRAP));
                    break;
                }
                case "onBiometricError": {
                    int error = (Integer) a[1];
                    emit("autherror " + error);
                    // Android keeps the fingerprint request alive after a non-match.
                    if (error == BIOMETRIC_PAUSED_REJECTED) break;
                    // canceled for the PIN (the shell asked for it): the prompt stays, now for the PIN
                    if (error == 5 && Boolean.TRUE.equals(pinRequested)) break;
                    dismissLater(1400, 5);
                    break;
                }
                case "hideAuthenticationDialog": {
                    synchronized (this) {
                        if (a.length > 0 && a[0] instanceof Long && (Long) a[0] != promptRequest) break;
                        promptReceiver = null;
                        promptDone = true;
                    }
                    emit("authend");
                    break;
                }
                default:
                    break;
            }
        }

        private volatile Boolean pinRequested = false;

        /** The prompt goes, with the reason Android expects (BiometricPrompt.DISMISSED_REASON_*) */
        private void dismissLater(long delay, int reason) {
            Object receiver = promptReceiver;
            new Thread(() -> {
                sleep(delay);
                dismiss(receiver, reason, null);
            }).start();
        }

        private void dismiss(Object receiver, int reason, byte[] attestation) {
            Object r;
            synchronized (this) {
                if (promptDone || promptReceiver == null || receiver != promptReceiver) return;
                promptDone = true;
                r = promptReceiver;
                promptReceiver = null;
                emit("authend");
            }
            invoke(r, "onDialogDismissed", new Class<?>[] {int.class, byte[].class}, reason, attestation);
        }

        /** The shell's answer to the prompt (stdin) */
        void answer(String line) throws Exception {
            String[] f = line.split(" ");
            if (f[0].equals("power")) {
                if (!powerOpen || f.length != 2) return;
                if (f[1].equals("shown")) {
                    service.getClass().getMethod("onGlobalActionsShown").invoke(service);
                } else {
                    powerOpen = false;
                    service.getClass().getMethod("onGlobalActionsHidden").invoke(service);
                    if (f[1].equals("off")) service.getClass().getMethod("shutdown").invoke(service);
                    if (f[1].equals("restart")) {
                        // Lineage adds the reason even on API 35. AOSP 35/36 only takes safeMode.
                        try {
                            service.getClass().getMethod("reboot", boolean.class, String.class)
                                    .invoke(service, false, "userrequested");
                        } catch (NoSuchMethodException aosp) {
                            service.getClass().getMethod("reboot", boolean.class).invoke(service, false);
                        }
                    }
                }
                return;
            }
            Object r;
            synchronized (this) {
                r = promptReceiver;
            }
            if (r == null) return;
            switch (f[0]) {
                case "cancel": dismiss(r, 3, null); break;
                case "negative": dismiss(r, 2, null); break;
                case "confirm": dismiss(r, 1, null); break;
                case "usepin":
                    pinRequested = true;
                    invoke(r, "onDeviceCredentialPressed", new Class<?>[0]);
                    break;
                case "pin":
                    if (f.length == 2) {
                        try { checkPin(r, f[1]); }
                        catch (Exception e) { dismiss(r, 5, null); }
                    }
                    break;
                case "touch": if (f.length == 5) touch(f[1].equals("down"), Float.parseFloat(f[2]), Float.parseFloat(f[3]), Float.parseFloat(f[4])); break;
                default: break;
            }
        }

        /** The PIN instead of a finger: Android's lock settings check it (gatekeeper, its own
         * throttling); a match gives the proof the app's keys ask for, tied to its challenge */
        private void checkPin(Object receiver, String digits) throws Exception {
            int user;
            long operation;
            synchronized (this) {
                if (promptReceiver != receiver) return;
                user = promptUser;
                operation = promptOperation;
            }
            Object ls = Class.forName("com.android.internal.widget.ILockSettings$Stub").getMethod("asInterface", IBinder.class)
                    .invoke(null, (IBinder) Class.forName("android.os.ServiceManager").getMethod("getService", String.class).invoke(null, "lock_settings"));
            Class<?> credClass = Class.forName("com.android.internal.widget.LockscreenCredential");
            Object cred = credClass.getMethod("createPin", CharSequence.class).invoke(null, digits);
            try {
                // VERIFY_FLAG_REQUEST_GK_PW_HANDLE: a handle to turn into the challenge's proof
                Object resp = ls.getClass().getMethod("verifyCredential", credClass, int.class, int.class).invoke(ls, cred, user, 1);
                Class<?> rc = resp.getClass();
                if (!(Boolean) rc.getMethod("isMatched").invoke(resp)) {
                    synchronized (this) {
                        if (promptReceiver == receiver) emit("authpin wrong " + rc.getMethod("getTimeout").invoke(resp));
                    }
                    return;
                }
                long handle = (Long) rc.getMethod("getGatekeeperPasswordHandle").invoke(resp);
                byte[] hat;
                try {
                    Object hatResp = ls.getClass().getMethod("verifyGatekeeperPasswordHandle", long.class, long.class, int.class)
                            .invoke(ls, handle, operation, user);
                    hat = (byte[]) hatResp.getClass().getMethod("getGatekeeperHAT").invoke(hatResp);
                } finally {
                    try {
                        ls.getClass().getMethod("removeGatekeeperPasswordHandle", long.class).invoke(ls, handle);
                    } catch (ReflectiveOperationException ignored) {}
                }
                if (hat == null || hat.length == 0) { dismiss(receiver, 5, null); return; }
                dismiss(receiver, 7, hat);
            } finally {
                try {
                    credClass.getMethod("zeroize").invoke(cred);
                } catch (Throwable ignored) {
                }
            }
        }

        /** A finger on an under-display sensor's mark, told to Android for the prompt's request
         * (as its status bar does: pointer down, then UI ready, then pointer up) */
        private void touch(boolean down, float x, float y, float size) throws Exception {
            if (promptSensor < 0) return;
            Object fp = Class.forName("android.hardware.fingerprint.IFingerprintService$Stub").getMethod("asInterface", IBinder.class)
                    .invoke(null, (IBinder) Class.forName("android.os.ServiceManager").getMethod("getService", String.class).invoke(null, "fingerprint"));
            long now = android.os.SystemClock.uptimeMillis();
            if (down) downAt = now;
            Class<?> pcClass = Class.forName("android.hardware.biometrics.fingerprint.PointerContext");
            Object pc = pcClass.getConstructor().newInstance();
            pcClass.getField("pointerId").setInt(pc, 0);
            pcClass.getField("x").setFloat(pc, x);
            pcClass.getField("y").setFloat(pc, y);
            pcClass.getField("minor").setFloat(pc, size);
            pcClass.getField("major").setFloat(pc, size);
            pcClass.getField("time").setLong(pc, now);
            pcClass.getField("gestureStart").setLong(pc, downAt);
            for (Method m : fp.getClass().getMethods()) {
                if (down && m.getName().equals("onPointerDown") && m.getParameterTypes().length == 3) m.invoke(fp, promptRequest, promptSensor, pc);
                if (!down && m.getName().equals("onPointerUp") && m.getParameterTypes().length == 3) m.invoke(fp, promptRequest, promptSensor, pc);
            }
            if (down) {
                for (Method m : fp.getClass().getMethods()) {
                    if (m.getName().equals("onUdfpsUiEvent") && m.getParameterTypes().length == 3) m.invoke(fp, 2, promptRequest, promptSensor);
                }
            }
        }

        private static String str(Object o, String getter) {
            try {
                Object v = o.getClass().getMethod(getter).invoke(o);
                return v == null ? "" : v.toString();
            } catch (Throwable t) {
                return "";
            }
        }

        private static void invoke(Object target, String method, Class<?>[] types, Object... args) {
            try {
                target.getClass().getMethod(method, types).invoke(target, args);
            } catch (Throwable t) {
                System.err.println("statusbar " + method + ": " + t);
            }
        }

        private static void sleep(long ms) {
            try {
                Thread.sleep(ms);
            } catch (InterruptedException ignored) {
            }
        }

        private static void call(Object target, String method) {
            if (target == null) return;
            try {
                target.getClass().getMethod(method).invoke(target);
            } catch (Throwable ignored) {
            }
        }

        /** The arguments of one call, as AIDL wrote them; null at a type it can't read */
        static Object[] read(Parcel p, Class<?>[] types) throws Exception {
            Object[] out = new Object[types.length];
            for (int i = 0; i < types.length; i++) {
                Class<?> t = types[i];
                if (t == int.class) out[i] = p.readInt();
                else if (t == long.class) out[i] = p.readLong();
                else if (t == boolean.class) out[i] = p.readInt() != 0;
                else if (t == float.class) out[i] = p.readFloat();
                else if (t == String.class) out[i] = p.readString();
                else if (t == IBinder.class) out[i] = p.readStrongBinder();
                else if (t == int[].class) out[i] = p.createIntArray();
                else if (t == long[].class) out[i] = p.createLongArray();
                else if (t == CharSequence.class) out[i] = p.readInt() != 0 ? TextUtils.CHAR_SEQUENCE_CREATOR.createFromParcel(p) : null;
                else if (t.isInterface() && android.os.IInterface.class.isAssignableFrom(t)) {
                    IBinder b = p.readStrongBinder();
                    out[i] = b == null ? null : Class.forName(t.getName() + "$Stub").getMethod("asInterface", IBinder.class).invoke(null, b);
                } else if (Parcelable.class.isAssignableFrom(t)) {
                    if (p.readInt() == 0) {
                        out[i] = null;
                    } else {
                        Field f = t.getField("CREATOR");
                        out[i] = ((Parcelable.Creator<?>) f.get(null)).createFromParcel(p);
                    }
                } else {
                    return null;
                }
            }
            return out;
        }
    }
}
