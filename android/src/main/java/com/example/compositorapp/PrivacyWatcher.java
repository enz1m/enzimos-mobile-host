package com.example.compositorapp;

import android.annotation.SuppressLint;
import android.app.AppOpsManager;
import android.content.Context;
import android.os.IBinder;
import android.os.Looper;

import java.lang.reflect.Constructor;
import java.util.List;

/**
 * Camera / microphone / location in use, for the shell's own privacy indicators.
 *
 * Runs as root through `app_process` (like VdHelper): root may watch app ops, an app would
 * need WATCH_APPOPS. SystemUI's own dots are switched off (DeviceConfig `privacy`) because the
 * shell draws them inside its status bar and Control Center instead.
 *
 * stdout: "op <name> <uid> <package> <1|0>" for every change (current users first);
 * exits when stdin closes (the compositor went away).
 */
@SuppressLint({"PrivateApi", "DiscouragedPrivateApi"})
public final class PrivacyWatcher {
    static final String[] OPS = {
            "android:camera",
            "android:record_audio",
            "android:phone_call_camera",
            "android:phone_call_microphone",
            "android:monitor_location_high_power",
    };

    /** Minimal Context (like VdHelper.FakeContext) without a PackageManager */
    static final class NoPmContext extends android.content.ContextWrapper {
        NoPmContext() { super(null); }
        @Override public String getPackageName() { return "root"; }
        @Override public String getOpPackageName() { return "root"; }
        @Override public Context getApplicationContext() { return this; }
        @Override public android.content.pm.PackageManager getPackageManager() { return null; }
    }

    static synchronized void emit(String op, int uid, String pkg, boolean active) {
        System.out.println("op " + op + " " + uid + " " + pkg + " " + (active ? 1 : 0));
        System.out.flush();
    }

    public static void main(String[] args) throws Exception {
        if (Looper.getMainLooper() == null) Looper.prepareMainLooper();
        IBinder b = (IBinder) Class.forName("android.os.ServiceManager")
                .getMethod("getService", String.class).invoke(null, "appops");
        Class<?> iface = Class.forName("com.android.internal.app.IAppOpsService");
        Object svc = Class.forName("com.android.internal.app.IAppOpsService$Stub")
                .getMethod("asInterface", IBinder.class).invoke(null, b);
        Constructor<AppOpsManager> c = AppOpsManager.class.getDeclaredConstructor(Context.class, iface);
        c.setAccessible(true);
        // No PackageManager here: the constructor only uses it for optional debug config
        AppOpsManager aom = c.newInstance(new NoPmContext(), svc);

        aom.startWatchingActive(OPS, Runnable::run, (op, uid, pkg, active) -> emit(op, uid, pkg, active));

        // Whoever is already using them (started before us)
        try {
            List<?> pkgs = (List<?>) AppOpsManager.class.getMethod("getPackagesForOps", String[].class)
                    .invoke(aom, (Object) OPS);
            if (pkgs != null) {
                for (Object po : pkgs) {
                    String pkg = (String) po.getClass().getMethod("getPackageName").invoke(po);
                    int uid = (int) po.getClass().getMethod("getUid").invoke(po);
                    List<?> entries = (List<?>) po.getClass().getMethod("getOps").invoke(po);
                    for (Object e : entries) {
                        if ((boolean) e.getClass().getMethod("isRunning").invoke(e)) {
                            emit((String) e.getClass().getMethod("getOpStr").invoke(e), uid, pkg, true);
                        }
                    }
                }
            }
        } catch (Exception e) {
            System.out.println("initial: " + e);
        }
        System.out.println("ready");
        System.out.flush();

        Thread stdin = new Thread(() -> {
            try {
                while (System.in.read() >= 0) { /* nothing to read; EOF ends us */ }
            } catch (Exception ignored) {}
            System.exit(0);
        }, "stdin");
        stdin.setDaemon(true);
        stdin.start();
        Looper.loop();
    }
}
