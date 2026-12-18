package dev.enzim.mobile;

import android.content.Context;
import android.content.Intent;
import android.os.Binder;
import android.os.Bundle;
import android.os.Parcel;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.util.HashMap;
import java.util.Map;

/** Owner keyguard. TrustManager updates keystore with the enrolled biometric IDs when
 * WindowManager's showing state changes. Never report a credential check from this path. */
final class KeyguardRoot extends Binder {
    private static final String IFACE = "com.android.internal.policy.IKeyguardService";
    private final Map<Integer, Method> calls = new HashMap<>();
    private boolean showing = true;
    private Object monitor;

    void attach() throws Exception {
        Class<?> thread = Class.forName("android.app.ActivityThread");
        Context context = (Context) thread.getMethod("getSystemContext").invoke(thread.getMethod("systemMain").invoke(null));
        Class<?> stub = Class.forName(IFACE + "$Stub");
        for (Method method : Class.forName(IFACE).getDeclaredMethods()) {
            Field f;
            try { f = stub.getDeclaredField("TRANSACTION_" + method.getName()); }
            catch (NoSuchFieldException ignored) { continue; }
            f.setAccessible(true);
            calls.put(f.getInt(null), method);
        }
        Bundle extras = new Bundle();
        extras.putBinder("helper", this);
        for (Map.Entry<Integer, Method> call : calls.entrySet()) {
            switch (call.getValue().getName()) {
                case "addStateMonitorCallback": extras.putInt("add", call.getKey()); break;
                case "restoreKeyguardState": extras.putInt("restore", call.getKey()); break;
            }
        }
        // Use the active overlay, including during a live upgrade from the in-host relay.
        android.content.res.Resources res = android.content.res.Resources.getSystem();
        int id = res.getIdentifier("config_keyguardComponent", "string", "android");
        if (id == 0) return;
        android.content.ComponentName service = android.content.ComponentName.unflattenFromString(res.getString(id));
        if (service == null || !ShellKeyguard.class.getName().equals(service.getClassName())) return;
        String pkg = service.getPackageName();
        if (context.getPackageManager().checkSignatures("dev.enzim.mobile", pkg)
                != android.content.pm.PackageManager.SIGNATURE_MATCH) return;
        context.sendBroadcast(new Intent().setClassName(pkg, ShellKeyguard.Attach.class.getName())
                .addFlags(Intent.FLAG_RECEIVER_FOREGROUND).putExtras(extras));
    }

    @Override protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) {
        Method method = calls.get(code);
        if (method == null) return true;
        long identity = Binder.clearCallingIdentity();
        try {
            data.enforceInterface(IFACE);
            switch (method.getName()) {
                case "addStateMonitorCallback":
                case "restoreKeyguardState":
                case "onScreenTurningOn":
                    Object[] args = EnzStatusBarRoot.Bar.read(data, method.getParameterTypes());
                    if (args == null) break;
                    for (int n = 0; n < args.length; n++) {
                        if (args[n] == null) continue;
                        switch (method.getParameterTypes()[n].getSimpleName()) {
                            case "IKeyguardStateCallback":
                                synchronized (this) {
                                    monitor = args[n];
                                    show(showing);
                                    // Only reached after registerStatusBar and a real WindowManager
                                    // callback through the independent relay, including trust sync.
                                    java.io.File pending = new java.io.File("/data/adb/enzimos-systemui-pending");
                                    if (pending.delete()) System.err.println("status bar and keyguard registered");
                                }
                                break;
                            case "IKeyguardDrawnCallback":
                                args[n].getClass().getMethod("onDrawn").invoke(args[n]);
                                break;
                        }
                    }
                    break;
            }
        } catch (Throwable e) { System.err.println("keyguard " + method.getName() + ": " + e); }
        finally { Binder.restoreCallingIdentity(identity); }
        return true;
    }

    synchronized void show(boolean locked) throws Exception {
        showing = locked;
        // ActivityTaskManager keeps its own visibility bit. A stale true value immediately
        // stops ordinary activities (including USB consent) behind the shell.
        try {
            Object tasks = SystemConsent.service("activity_task", "android.app.IActivityTaskManager");
            tasks.getClass().getMethod("setLockScreenShown", boolean.class, boolean.class)
                    .invoke(tasks, locked, false);
        } catch (Exception e) {
            System.err.println("keyguard visibility unavailable: " + e.getClass().getSimpleName());
        }
        if (monitor == null) return;
        Class<?> c = monitor.getClass();
        c.getMethod("onShowingStateChanged", boolean.class, int.class).invoke(monitor, locked, 0);
        try { c.getMethod("onInputRestrictedStateChanged", boolean.class).invoke(monitor, locked); }
        catch (NoSuchMethodException ignored) { /* Optional on newer keyguards. */ }
        Object window = SystemConsent.service("window", "android.view.IWindowManager");
        // The callback above is one-way. Let WindowManager consume it before TrustManager queries it.
        for (int n = 0; n < 20; n++) {
            if ((boolean) window.getClass().getMethod("isKeyguardLocked").invoke(window) == locked) break;
            Thread.sleep(10);
        }
        Object trust = SystemConsent.service("trust", "android.app.trust.ITrustManager");
        trust.getClass().getMethod("reportKeyguardShowingChanged").invoke(trust);
    }
}
