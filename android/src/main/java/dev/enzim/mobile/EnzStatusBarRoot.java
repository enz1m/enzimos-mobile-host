package dev.enzim.mobile;

import android.annotation.SuppressLint;
import android.os.Binder;
import android.os.IBinder;
import android.os.Parcel;
import android.os.Parcelable;
import android.text.TextUtils;
import android.util.Base64;

import java.io.BufferedReader;
import java.io.InputStreamReader;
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
 * STATUS_BAR_SERVICE, which root passes. Kept running while the compositor runs; ends when its
 * stdin closes. Exits at once, printing `systemui`, when SystemUI is there (it is the status bar).
 *
 * stdout, one line each:  toast <id> <long 0|1> <package> <text, base64>  |  toasthide <id>
 */
@SuppressLint({"PrivateApi", "DiscouragedPrivateApi"})
public final class EnzStatusBarRoot {
    static final String DESCRIPTOR = "com.android.internal.statusbar.IStatusBar";

    private static synchronized void emit(String s) {
        System.out.println(s);
        System.out.flush();
    }

    public static void main(String[] args) throws Exception {
        if (systemUiInstalled()) {
            emit("systemui");
            return;
        }
        Bar bar = new Bar();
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
            emit("error no registerStatusBar");
            return;
        }
        register.invoke(service, barClass.cast(asBar));
        emit("ready");
        // stdin closing (the compositor stopped or went) ends us; Android then has no status bar again
        try (BufferedReader in = new BufferedReader(new InputStreamReader(System.in))) {
            while (in.readLine() != null) { }
        } catch (Throwable ignored) {
        }
        System.exit(0);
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
    private static final class Bar extends Binder {
        private final Map<Integer, Method> byCode = new HashMap<>();
        private final Map<String, Object[]> toasts = new HashMap<>();
        private int nextToast = 1;

        Bar() {
            attachInterface(null, DESCRIPTOR);
            try {
                Class<?> stub = Class.forName(DESCRIPTOR + "$Stub");
                Class<?> iface = Class.forName(DESCRIPTOR);
                Map<String, Method> methods = new HashMap<>();
                for (Method m : iface.getMethods()) methods.put(m.getName(), m);
                for (Field f : stub.getDeclaredFields()) {
                    if (!f.getName().startsWith("TRANSACTION_")) continue;
                    f.setAccessible(true);
                    Method m = methods.get(f.getName().substring("TRANSACTION_".length()));
                    if (m != null) byCode.put(f.getInt(null), m);
                }
            } catch (Throwable t) {
                System.err.println("statusbar: " + t);
            }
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
            } catch (Throwable t) {
                System.err.println("statusbar " + m.getName() + ": " + t);
            }
            return true;
        }

        private void handle(String name, Object[] a) throws Exception {
            switch (name) {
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
                default:
                    break;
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
        private static Object[] read(Parcel p, Class<?>[] types) throws Exception {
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
