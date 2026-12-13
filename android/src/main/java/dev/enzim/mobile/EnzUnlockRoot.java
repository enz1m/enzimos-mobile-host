package dev.enzim.mobile;

import android.annotation.SuppressLint;
import android.os.IBinder;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.lang.reflect.Method;

/**
 * Unlocks the Android user with its lock-screen PIN after a reboot, for the shell's lock screen
 * (so it can stand in for Android's at boot). Runs as root through `app_process`, one-shot.
 *
 * stdin: the PIN (first line; never on a command line). stdout, one line:
 *   ok | wrongpin <timeout ms> | err …
 *
 * Settings → Security → Android screen lock also uses it (the phone's own Settings app is hidden
 * behind the shell), with a mode argument:
 *   status   no stdin; prints "status none | pin | pattern | password"
 *   clear    the PIN on stdin; checks it, then removes Android's screen lock:
 *            ok | wrongpin <timeout ms> | notpin | err …
 *   set      a new PIN on stdin, only while there is no screen lock: ok | notnone | err …
 *   change   the current PIN, then the new one (two lines): checks the current one and puts the
 *            new one in its place, as Android's Settings changes a PIN (fingerprints stay):
 *            ok | wrongpin <timeout ms> | notpin | err …
 *
 * Android's lock settings check the PIN (gatekeeper, with its own throttling); a match is what
 * unlocks the user's credential-encrypted storage, exactly as when Android's own lock screen checks it.
 */
@SuppressLint({"PrivateApi", "DiscouragedPrivateApi", "BlockedPrivateApi"})
public final class EnzUnlockRoot {
    private EnzUnlockRoot() {}

    public static void main(String[] args) {
        String mode = args.length > 0 ? args[0] : "unlock";
        try {
            if (mode.equals("status")) {
                emit("status " + credentialType(lockSettings()));
                return;
            }
            String pin;
            String next = null;
            try (BufferedReader in = new BufferedReader(new InputStreamReader(System.in))) {
                pin = in.readLine();
                if (mode.equals("change")) next = in.readLine();
            }
            if (mode.equals("change") && (next == null || next.length() < 4 || !next.chars().allMatch(Character::isDigit))) {
                emit("err no new pin");
                return;
            }
            if (pin == null || pin.isEmpty() || !pin.chars().allMatch(Character::isDigit)) {
                emit("err no pin");
                return;
            }
            Class<?> credClass = Class.forName("com.android.internal.widget.LockscreenCredential");
            Object cred = credClass.getMethod("createPin", CharSequence.class).invoke(null, pin);
            pin = null;
            Object locks = lockSettings();
            if (mode.equals("set")) {
                if (!credentialType(locks).equals("none")) { zeroize(credClass, cred); emit("notnone"); return; }
                Method set = setLockCredential(locks);
                if (set == null) { zeroize(credClass, cred); emit("err this Android has no setLockCredential"); return; }
                Object done = set.invoke(locks, cred, credClass.getMethod("createNone").invoke(null), 0);
                zeroize(credClass, cred);
                emit(Boolean.FALSE.equals(done) ? "err Android refused" : "ok");
                return;
            }
            if ((mode.equals("clear") || mode.equals("change")) && !credentialType(locks).equals("pin")) {
                zeroize(credClass, cred);
                emit("notpin");
                return;
            }
            Method verify = null;
            for (Method m : locks.getClass().getMethods()) {
                Class<?>[] t = m.getParameterTypes();
                if (m.getName().equals("verifyCredential") && t.length == 3 && t[1] == int.class) verify = m;
            }
            if (verify == null) { emit("err this Android has no verifyCredential"); return; }
            // flags 0: a plain check; on a match Android unlocks the user (its storage and keystore)
            Object r = verify.invoke(locks, cred, 0, 0);
            Class<?> rc = r.getClass();
            if (!(Boolean) rc.getMethod("isMatched").invoke(r)) {
                zeroize(credClass, cred);
                emit("wrongpin " + rc.getMethod("getTimeout").invoke(r));
                return;
            }
            if (mode.equals("change")) {
                // the new PIN in place of the old, the old as proof (biometrics stay enrolled)
                Method set = setLockCredential(locks);
                if (set == null) { zeroize(credClass, cred); emit("err this Android has no setLockCredential"); return; }
                Object fresh = credClass.getMethod("createPin", CharSequence.class).invoke(null, next);
                next = null;
                Object done = set.invoke(locks, fresh, cred, 0);
                zeroize(credClass, cred);
                zeroize(credClass, fresh);
                emit(Boolean.FALSE.equals(done) ? "err Android refused" : "ok");
                return;
            }
            if (mode.equals("clear")) {
                // the screen lock set to none, the current PIN as proof: what Android's Settings does
                // for Screen lock → None
                Method set = setLockCredential(locks);
                if (set == null) { zeroize(credClass, cred); emit("err this Android has no setLockCredential"); return; }
                Object none = credClass.getMethod("createNone").invoke(null);
                Object done = set.invoke(locks, none, cred, 0);
                zeroize(credClass, cred);
                emit(Boolean.FALSE.equals(done) ? "err Android refused" : "ok");
                return;
            }
            zeroize(credClass, cred);
            // the user is present: Android's strong-auth requirement (the PIN after a reboot) is
            // met, which Android's own lock screen reports after a PIN. Without it Android takes no
            // fingerprint until its lock screen has seen the PIN (and with SystemUI off, never)
            try {
                locks.getClass().getMethod("userPresent", int.class).invoke(locks, 0);
            } catch (Throwable ignored) {
            }
            emit("ok");
        } catch (Throwable t) {
            Throwable c = t.getCause() != null ? t.getCause() : t;
            emit("err " + c);
        } finally {
            System.exit(0);
        }
    }

    private static Method setLockCredential(Object locks) {
        for (Method m : locks.getClass().getMethods()) {
            Class<?>[] t = m.getParameterTypes();
            if (m.getName().equals("setLockCredential") && t.length == 3 && t[2] == int.class) return m;
        }
        return null;
    }

    private static Object lockSettings() throws Exception {
        Class<?> sm = Class.forName("android.os.ServiceManager");
        IBinder lb = (IBinder) sm.getMethod("getService", String.class).invoke(null, "lock_settings");
        return Class.forName("com.android.internal.widget.ILockSettings$Stub")
                .getMethod("asInterface", IBinder.class).invoke(null, lb);
    }

    /** User 0's screen lock: none | pin | pattern | password */
    private static String credentialType(Object locks) throws Exception {
        int t = (Integer) locks.getClass().getMethod("getCredentialType", int.class).invoke(locks, 0);
        // LockPatternUtils: -1 none, 1 pattern, 2 password or PIN (old), 3 PIN, 4 password
        switch (t) {
            case -1: return "none";
            case 1: return "pattern";
            case 3: return "pin";
            default: return "password";
        }
    }

    private static void zeroize(Class<?> credClass, Object cred) {
        try { credClass.getMethod("zeroize").invoke(cred); } catch (Throwable ignored) {}
    }

    private static void emit(String s) {
        System.out.println(s);
        System.out.flush();
    }
}
