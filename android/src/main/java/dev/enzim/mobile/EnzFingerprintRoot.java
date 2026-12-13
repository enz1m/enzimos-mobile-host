package dev.enzim.mobile;

import android.annotation.SuppressLint;
import android.os.Binder;
import android.os.IBinder;
import android.os.Parcel;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.lang.reflect.Field;
import java.lang.reflect.Method;

/**
 * The lock screen's fingerprint sensor without Android's dialog, run as root through
 * `app_process` (like EnzPhoneRoot), kept running while the compositor runs.
 *
 * On a side-mounted (power-key) or under-display sensor, Android 15 shows its own
 * BiometricPrompt for every fingerprint request except the system lock screen's (and Settings').
 * Our shell is the lock screen here, so this helper asks as it: opPackageName = SystemUI's
 * package, which Android accepts from a caller holding USE_BIOMETRIC_INTERNAL; root (uid 0)
 * passes that check. Android then listens silently and reports to us.
 *
 * Fingerprint management (Settings → Fingerprints), one-shot:
 *   EnzFingerprintRoot list                → "fp <id> <hex name>" per print, then "ok"
 *   EnzFingerprintRoot rename <id> <hex>   → "ok" | "err ..."
 *   EnzFingerprintRoot remove <id>         → "ok" | "err ..."
 *   EnzFingerprintRoot sensor              → "sensor <type> <x> <y> <radius> <hal lights it 0|1>"
 *       (Android's sensor types: 1 rear, 2 / 3 under the screen (ultrasonic / optical), 4 power
 *       key, 5 home key; the place in the panel's pixels, for an under-display one), or
 *       "sensor none"; then "ok"
 *   EnzFingerprintRoot enroll              → stdin: Android's lock PIN (first line; never on the
 *       command line), then "cancel" to stop, or a finger on an under-display sensor (below). stdout: "wrongpin <timeout ms>" | "acquired <info>"
 *       | "progress <remaining>" | "done" | "error <code>" | "err ..."
 *   Enrolling needs Android's own credential: Android checks it (gatekeeper) before a print is
 *   added, as its Settings does.
 *
 * Lock screen (through RootServices), one command per line:  listen | cancel  (EOF: stop, exit)
 *   | down <x> <y> <size> | up <x> <y> <size>: a finger on / off an under-display sensor, in the
 *   panel's pixels. Android's own system UI reports these from its overlay; with our lock screen
 *   nobody else does, and the sensor only reads while it is told a finger is there.
 * stdout, one event per line:   ready | ok | fail | error <code> | unavailable <why>
 *   ok: an enrolled finger; fail: a finger that isn't (the sensor keeps listening);
 *   error: the session ended (5 = canceled, 7 / 9 = lock-out ...)
 */
@SuppressLint({"PrivateApi", "DiscouragedPrivateApi", "BlockedPrivateApi"})
public final class EnzFingerprintRoot {
    private static String keyguardPackage = "com.android.systemui";
    private static final String RECEIVER = "android.hardware.fingerprint.IFingerprintServiceReceiver";

    private static Object service;
    private static Object receiver;
    private static IBinder token;
    private static long requestId = -1;
    /** The lock screen wants a finger read (listen, until cancel) */
    private static volatile boolean wanted;
    /** The receiver of the current listening request, and whether Android still runs it: Android's
     * own lock screen (locked under the shell's) starts requests of its own now and then, and the
     * newest wins: ours ends with "canceled" and a touch then goes to no request at all */
    private static Receiver listening;
    private static volatile boolean active;

    private static boolean shared;

    private static boolean init() {
        android.content.res.Resources res = android.content.res.Resources.getSystem();
        int id = res.getIdentifier("config_keyguardComponent", "string", "android");
        if (id != 0) {
            android.content.ComponentName component = android.content.ComponentName.unflattenFromString(res.getString(id));
            if (component != null) keyguardPackage = component.getPackageName();
        }
        try {
            Class<?> sm = Class.forName("android.os.ServiceManager");
            IBinder b = (IBinder) sm.getMethod("getService", String.class).invoke(null, "fingerprint");
            if (b == null) throw new IllegalStateException("no fingerprint service");
            service = Class.forName("android.hardware.fingerprint.IFingerprintService$Stub")
                    .getMethod("asInterface", IBinder.class).invoke(null, b);
            Receiver r = new Receiver();
            receiver = Class.forName(RECEIVER + "$Stub").getMethod("asInterface", IBinder.class).invoke(null, r);
        } catch (Throwable t) {
            emit("unavailable " + t.getClass().getSimpleName());
            return false;
        }
        return true;
    }

    public static void main(String[] args) {
        if (args.length > 0 && init()) {
            try {
                admin(args);
            } catch (Throwable t) {
                Throwable c = t.getCause() != null ? t.getCause() : t;
                emit("err " + c);
            }
            System.exit(0);
            return;
        }
    }

    static void command(String cmd) {
        if (!shared) {
            if (!cmd.equals("listen")) return;
            shared = true;
            if (!init()) return;
            emit("ready");
        }
        switch (cmd) {
            case "listen": wanted = true; listen(); break;
            case "cancel": wanted = false; cancel(); break;
            default: pointer(cmd); break;
        }
    }

    private static synchronized void emit(String s) {
        System.out.println(shared ? "fp " + s : s);
        System.out.flush();
    }

    private static synchronized void listen() {
        cancel();
        try {
            Class<?> builderClass = Class.forName("android.hardware.fingerprint.FingerprintAuthenticateOptions$Builder");
            Object builder = builderClass.getConstructor().newInstance();
            builderClass.getMethod("setUserId", int.class).invoke(builder, 0);
            builderClass.getMethod("setSensorId", int.class).invoke(builder, -1);
            builderClass.getMethod("setOpPackageName", String.class).invoke(builder, keyguardPackage);
            Object options = builderClass.getMethod("build").invoke(builder);
            token = new Binder();
            // a receiver of its own: the old request's "canceled" must not end this one
            Receiver r = new Receiver();
            receiver = Class.forName(RECEIVER + "$Stub").getMethod("asInterface", IBinder.class).invoke(null, r);
            Method auth = find("authenticate", 4);
            Object[] a = new Object[4];
            Class<?>[] types = auth.getParameterTypes();
            for (int i = 0; i < 4; i++) {
                if (types[i] == IBinder.class) a[i] = token;
                else if (types[i] == long.class) a[i] = 0L;
                else if (types[i].getName().equals(RECEIVER)) a[i] = receiver;
                else a[i] = options;
            }
            Object id = auth.invoke(service, a);
            requestId = id instanceof Long ? (Long) id : -1;
            listening = r;
            active = requestId >= 0;
        } catch (Throwable t) {
            Throwable c = t.getCause() != null ? t.getCause() : t;
            emit("unavailable " + c);
        }
    }

    private static synchronized void cancel() {
        if (token == null) return;
        try {
            Method m = find("cancelAuthentication", -1);
            Class<?>[] types = m.getParameterTypes();
            Object[] a = new Object[types.length];
            boolean pkg = false;
            for (int i = 0; i < types.length; i++) {
                if (types[i] == IBinder.class) a[i] = token;
                else if (types[i] == long.class) a[i] = requestId;
                else if (types[i] == String.class && !pkg) { a[i] = keyguardPackage; pkg = true; }
                else a[i] = null;
            }
            m.invoke(service, a);
        } catch (Throwable ignored) {
        }
        token = null;
        requestId = -1;
    }

    private static final String SETTINGS_PACKAGE = "com.android.settings";
    /** Set by the receiver for the one-shot operations: (challenge), removed, enrolled … */
    private static final java.util.concurrent.LinkedBlockingQueue<long[]> EVENTS = new java.util.concurrent.LinkedBlockingQueue<>();
    static final long EV_CHALLENGE = 1, EV_REMOVED = 2, EV_ERROR = 3;

    private static void admin(String[] args) throws Throwable {
        switch (args[0]) {
            case "list": {
                java.util.List<?> prints = (java.util.List<?>) find("getEnrolledFingerprints", 3)
                        .invoke(service, 0, SETTINGS_PACKAGE, null);
                for (Object fp : prints) {
                    int id = fingerId(fp);
                    CharSequence name = (CharSequence) fp.getClass().getMethod("getName").invoke(fp);
                    emit("fp " + id + " " + hex(name == null ? "" : name.toString()));
                }
                emit("ok");
                break;
            }
            case "rename": {
                String name = new String(unhex(args[2]), "UTF-8");
                find("rename", 3).invoke(service, Integer.parseInt(args[1]), 0, name);
                emit("ok");
                break;
            }
            case "remove": {
                token = new Binder();
                find("remove", 5).invoke(service, token, Integer.parseInt(args[1]), 0, receiver, SETTINGS_PACKAGE);
                long[] ev = EVENTS.poll(10, java.util.concurrent.TimeUnit.SECONDS);
                if (ev != null && ev[0] == EV_REMOVED) emit("ok");
                else emit("err " + (ev == null ? "timeout" : "error " + ev[1]));
                break;
            }
            case "sensor": {
                Object p = sensorProps();
                if (p == null) {
                    emit("sensor none");
                } else {
                    int type = p.getClass().getField("sensorType").getInt(p);
                    Object loc = p.getClass().getMethod("getLocation").invoke(p);
                    Class<?> lc = loc.getClass();
                    int x = lc.getField("sensorLocationX").getInt(loc);
                    int y = lc.getField("sensorLocationY").getInt(loc);
                    int r = lc.getField("sensorRadius").getInt(loc);
                    boolean halLight = true;
                    try { halLight = p.getClass().getField("halControlsIllumination").getBoolean(p); } catch (Throwable ignored) {}
                    emit("sensor " + type + " " + x + " " + y + " " + r + " " + (halLight ? 1 : 0));
                }
                emit("ok");
                break;
            }
            case "enroll": enroll(); break;
            case "probe": probe(); break;
            default: emit("err unknown op");
        }
    }

    private static void enroll() throws Throwable {
        BufferedReader in = new BufferedReader(new InputStreamReader(System.in));
        String pin = in.readLine();
        if (pin == null || pin.isEmpty()) { emit("err no pin"); return; }
        int sensor = sensorId();
        // Android's own PIN, checked first (as its Settings does on Android 13+): a match gives a
        // one-time gatekeeper handle, exchanged below for the hardware auth token of a challenge
        Class<?> credClass = Class.forName("com.android.internal.widget.LockscreenCredential");
        Object cred = credClass.getMethod("createPin", CharSequence.class).invoke(null, pin);
        pin = null;
        Class<?> sm = Class.forName("android.os.ServiceManager");
        IBinder lb = (IBinder) sm.getMethod("getService", String.class).invoke(null, "lock_settings");
        Object locks = Class.forName("com.android.internal.widget.ILockSettings$Stub")
                .getMethod("asInterface", IBinder.class).invoke(null, lb);
        Method verify = null, verifyHandle = null, removeHandle = null;
        for (Method m : locks.getClass().getMethods()) {
            Class<?>[] t = m.getParameterTypes();
            if (m.getName().equals("verifyCredential") && t.length == 3 && t[1] == int.class) verify = m;
            if (m.getName().equals("verifyGatekeeperPasswordHandle") && t.length == 3) verifyHandle = m;
            if (m.getName().equals("removeGatekeeperPasswordHandle") && t.length == 1) removeHandle = m;
        }
        if (verify == null || verifyHandle == null) { emit("err this Android has no gatekeeper handle API"); return; }
        // flags 1 = VERIFY_FLAG_REQUEST_GK_PW_HANDLE
        Object first = verify.invoke(locks, cred, 0, 1);
        try { credClass.getMethod("zeroize").invoke(cred); } catch (Throwable ignored) {}
        Class<?> rc = first.getClass();
        if (!(Boolean) rc.getMethod("isMatched").invoke(first)) {
            emit("wrongpin " + rc.getMethod("getTimeout").invoke(first));
            return;
        }
        long handle = (Long) rc.getMethod("getGatekeeperPasswordHandle").invoke(first);
        token = new Binder();
        find("generateChallenge", 5).invoke(service, token, sensor, 0, receiver, SETTINGS_PACKAGE);
        long[] ev = EVENTS.poll(10, java.util.concurrent.TimeUnit.SECONDS);
        if (ev == null || ev[0] != EV_CHALLENGE) {
            if (removeHandle != null) removeHandle.invoke(locks, handle);
            emit("err no challenge");
            return;
        }
        long challenge = ev[1];
        try {
            Object resp = verifyHandle.invoke(locks, handle, challenge, 0);
            if (removeHandle != null) removeHandle.invoke(locks, handle);
            if (!(Boolean) rc.getMethod("isMatched").invoke(resp)) {
                emit("err Android didn't confirm the PIN");
                return;
            }
            byte[] hat = (byte[]) rc.getMethod("getGatekeeperHAT").invoke(resp);
            Class<?> ob = Class.forName("android.hardware.fingerprint.FingerprintEnrollOptions$Builder");
            Object options = ob.getMethod("build").invoke(ob.getConstructor().newInstance());
            Method enroll = find("enroll", 7);
            // enrollReason 2 = ENROLL_ENROLL (an enrollment, not the find-sensor tutorial)
            Object id = enroll.invoke(service, token, hat, 0, receiver, SETTINGS_PACKAGE, 2, options);
            requestId = id instanceof Long ? (Long) id : -1;
            enrolling = true;
            // stdin: "cancel" stops it; the receiver reports progress until done or an error
            final long rid = requestId;
            Thread t = new Thread(() -> {
                try {
                    String line;
                    while ((line = in.readLine()) != null) {
                        if (line.trim().equals("cancel")) break;
                        pointer(line.trim());
                    }
                    if (enrolling) find("cancelEnrollment", 2).invoke(service, token, rid);
                } catch (Throwable ignored) {
                }
            });
            t.setDaemon(true);
            t.start();
            synchronized (EnzFingerprintRoot.class) {
                while (enrolling) EnzFingerprintRoot.class.wait(1000);
            }
        } finally {
            try { find("revokeChallenge", 5).invoke(service, token, sensor, 0, SETTINGS_PACKAGE, challenge); } catch (Throwable ignored) {}
        }
    }

    /** Dev check: every call enrollment needs resolves, and a challenge round-trips (no PIN used) */
    private static void probe() throws Throwable {
        Class<?> sm = Class.forName("android.os.ServiceManager");
        IBinder lb = (IBinder) sm.getMethod("getService", String.class).invoke(null, "lock_settings");
        Object locks = Class.forName("com.android.internal.widget.ILockSettings$Stub")
                .getMethod("asInterface", IBinder.class).invoke(null, lb);
        int found = 0;
        for (Method m : locks.getClass().getMethods()) {
            Class<?>[] t = m.getParameterTypes();
            if (m.getName().equals("verifyCredential") && t.length == 3 && t[1] == int.class) found++;
            if (m.getName().equals("verifyGatekeeperPasswordHandle") && t.length == 3) found++;
            if (m.getName().equals("removeGatekeeperPasswordHandle") && t.length == 1) found++;
        }
        emit("lock_settings calls " + found + "/3");
        Class.forName("com.android.internal.widget.LockscreenCredential").getMethod("createPin", CharSequence.class);
        Class<?> vr = Class.forName("com.android.internal.widget.VerifyCredentialResponse");
        vr.getMethod("getGatekeeperPasswordHandle");
        vr.getMethod("getGatekeeperHAT");
        Class<?> ob = Class.forName("android.hardware.fingerprint.FingerprintEnrollOptions$Builder");
        ob.getMethod("build").invoke(ob.getConstructor().newInstance());
        find("enroll", 7);
        find("cancelEnrollment", 2);
        find("revokeChallenge", 5);
        find("generateChallenge", 5);
        emit("fingerprint calls ok");
        token = new Binder();
        find("generateChallenge", 5).invoke(service, token, 0, 0, receiver, SETTINGS_PACKAGE);
        long[] ev = EVENTS.poll(10, java.util.concurrent.TimeUnit.SECONDS);
        if (ev == null || ev[0] != EV_CHALLENGE) { emit("err no challenge"); return; }
        find("revokeChallenge", 5).invoke(service, token, 0, 0, SETTINGS_PACKAGE, ev[1]);
        emit("challenge round-trip ok");
        emit("ok");
    }

    private static volatile boolean enrolling;

    /** The (first) fingerprint sensor's properties, or null */
    private static Object sensorProps() {
        try {
            java.util.List<?> props = (java.util.List<?>) find("getSensorPropertiesInternal", 1).invoke(service, SETTINGS_PACKAGE);
            return props == null || props.isEmpty() ? null : props.get(0);
        } catch (Throwable t) {
            return null;
        }
    }

    private static int sensorId() {
        Object p = sensorProps();
        try {
            return p == null ? 0 : p.getClass().getField("sensorId").getInt(p);
        } catch (Throwable t) {
            return 0;
        }
    }

    private static long downAt;

    /**
     * "down x y size" / "up x y size": a finger on an under-display sensor, told to Android as its
     * system UI does (onPointerDown, then UI ready: the sensor's light is up; onPointerUp). Only
     * while a request (listening or enrolling) is running; anything else is ignored.
     */
    private static synchronized void pointer(String line) {
        String[] f = line.split(" ");
        boolean down = f[0].equals("down");
        // a finger while Android has ended our request (its own lock screen took the sensor): ask
        // again first, and give the request a moment to start before the finger reaches it
        if (down && wanted && !enrolling && !active) {
            listen();
            try {
                Thread.sleep(150);
            } catch (InterruptedException ignored) {
            }
        }
        if (f.length != 4 || !(down || f[0].equals("up")) || requestId < 0) return;
        try {
            float x = Float.parseFloat(f[1]), y = Float.parseFloat(f[2]), size = Float.parseFloat(f[3]);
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
            int sensor = sensorId();
            if (down) {
                find("onPointerDown", 3).invoke(service, requestId, sensor, pc);
                // 2 = UDFPS_UI_READY: the sensor may read now (the HAL lights it, or the shell did)
                find("onUdfpsUiEvent", 3).invoke(service, 2, requestId, sensor);
            } else {
                find("onPointerUp", 3).invoke(service, requestId, sensor, pc);
            }
        } catch (Throwable t) {
            Throwable c = t.getCause() != null ? t.getCause() : t;
            System.err.println("pointer: " + c);
        }
    }

    private static void endEnroll() {
        synchronized (EnzFingerprintRoot.class) {
            enrolling = false;
            EnzFingerprintRoot.class.notifyAll();
        }
    }

    private static int fingerId(Object fp) throws Throwable {
        try {
            return (Integer) fp.getClass().getMethod("getBiometricId").invoke(fp);
        } catch (NoSuchMethodException e) {
            return (Integer) fp.getClass().getMethod("getFingerId").invoke(fp);
        }
    }

    private static String hex(String s) throws Exception {
        StringBuilder b = new StringBuilder();
        for (byte x : s.getBytes("UTF-8")) b.append(String.format("%02x", x & 0xff));
        return b.length() == 0 ? "-" : b.toString();
    }

    private static byte[] unhex(String h) {
        if (h.equals("-")) return new byte[0];
        byte[] out = new byte[h.length() / 2];
        for (int i = 0; i < out.length; i++) out[i] = (byte) Integer.parseInt(h.substring(i * 2, i * 2 + 2), 16);
        return out;
    }

    private static Object readFingerprint(Parcel data) {
        try {
            Object creator = Class.forName("android.hardware.fingerprint.Fingerprint").getField("CREATOR").get(null);
            return data.readTypedObject((android.os.Parcelable.Creator<?>) creator);
        } catch (Throwable t) {
            return null;
        }
    }

    private static Method find(String name, int params) throws NoSuchMethodException {
        for (Method m : service.getClass().getMethods()) {
            if (m.getName().equals(name) && (params < 0 || m.getParameterTypes().length == params)) return m;
        }
        throw new NoSuchMethodException(name);
    }

    private static int code(String name) {
        try {
            Field f = Class.forName(RECEIVER + "$Stub").getDeclaredField("TRANSACTION_" + name);
            f.setAccessible(true);
            return f.getInt(null);
        } catch (Throwable t) {
            return -1;
        }
    }

    /** IFingerprintServiceReceiver, answered by hand (only what the lock screen needs) */
    private static final class Receiver extends Binder {
        private final int succeeded = code("onAuthenticationSucceeded");
        private final int failed = code("onAuthenticationFailed");
        private final int error = code("onError");
        private final int acquired = code("onAcquired");
        private final int enrollResult = code("onEnrollResult");
        private final int removed = code("onRemoved");
        private final int challenge = code("onChallengeGenerated");

        Receiver() {
            attachInterface(null, RECEIVER);
        }

        @Override
        protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) {
            if (code == INTERFACE_TRANSACTION) {
                if (reply != null) reply.writeString(RECEIVER);
                return true;
            }
            if ((code == succeeded || code == error) && this == listening) active = false;
            if (code == succeeded) {
                emit("ok");
            } else if (code == failed) {
                emit("fail");
            } else if (code == error) {
                int e = -1;
                try {
                    data.enforceInterface(RECEIVER);
                    e = data.readInt();
                } catch (Throwable ignored) {
                }
                emit("error " + e);
                EVENTS.offer(new long[] {EV_ERROR, e});
                if (enrolling) endEnroll();
            } else if (code == challenge) {
                try {
                    data.enforceInterface(RECEIVER);
                    data.readInt();
                    data.readInt();
                    EVENTS.offer(new long[] {EV_CHALLENGE, data.readLong()});
                } catch (Throwable ignored) {
                }
            } else if (code == removed) {
                EVENTS.offer(new long[] {EV_REMOVED, 0});
            } else if (code == acquired) {
                try {
                    data.enforceInterface(RECEIVER);
                    if (enrolling) emit("acquired " + data.readInt());
                } catch (Throwable ignored) {
                }
            } else if (code == enrollResult) {
                try {
                    data.enforceInterface(RECEIVER);
                    readFingerprint(data);
                    int remaining = data.readInt();
                    emit("progress " + remaining);
                    if (remaining <= 0) {
                        emit("done");
                        endEnroll();
                    }
                } catch (Throwable ignored) {
                }
            }
            return true;
        }
    }
}
