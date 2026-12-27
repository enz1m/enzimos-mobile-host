package dev.enzim.mobile;

import java.nio.file.Files;
import java.nio.file.Paths;

/**
 * A process that outlives Android's camera service can keep treating every camera as removed. Such
 * an app starts in a fresh process instead. Root helper only (VdHelper).
 */
final class CameraRecovery {
    private CameraRecovery() {}

    /** `pkg` is about to be shown: end its background process if the camera service is newer */
    static void beforeShow(String pkg) {
        try {
            if (!usesCamera(pkg)) return;
            long app = -1, service = -1;
            String[] pids = new java.io.File("/proc").list((d, n) -> !n.isEmpty() && Character.isDigit(n.charAt(0)));
            if (pids == null) return;
            for (String pid : pids) {
                String name = processName(pid);
                if (name.equals(pkg)) app = startTime(pid);
                else if (name.endsWith("/cameraserver")) service = startTime(pid);
            }
            if (!stale(app, service)) return;
            // "am kill" leaves a process alone that plays, records or is in a call
            Runtime.getRuntime().exec(new String[]{"am", "kill", "--user", "0", pkg}).waitFor();
            System.out.println("camera service restarted: fresh process for " + pkg);
            System.out.flush();
        } catch (Exception e) {
            System.err.println("camera check: " + e);
        }
    }

    static boolean stale(long app, long service) {
        return app >= 0 && service >= 0 && app < service;
    }

    private static boolean usesCamera(String pkg) throws Exception {
        Object pm = Class.forName("android.app.ActivityThread").getMethod("getPackageManager").invoke(null);
        Object r = pm.getClass().getMethod("checkPermission", String.class, String.class, int.class)
                .invoke(pm, "android.permission.CAMERA", pkg, 0);
        return Integer.valueOf(0).equals(r);
    }

    private static String processName(String pid) {
        try {
            String s = new String(Files.readAllBytes(Paths.get("/proc", pid, "cmdline")));
            int end = s.indexOf(0);
            return end < 0 ? s : s.substring(0, end);
        } catch (java.io.IOException gone) {
            return "";
        }
    }

    /** Clock ticks after boot (/proc/PID/stat, field 22), -1 once it is gone */
    private static long startTime(String pid) {
        try {
            return parseStart(new String(Files.readAllBytes(Paths.get("/proc", pid, "stat"))));
        } catch (java.io.IOException gone) {
            return -1;
        }
    }

    static long parseStart(String stat) {
        // (the name in brackets may hold spaces)
        String[] f = stat.substring(stat.lastIndexOf(')') + 2).trim().split(" ");
        return f.length > 19 ? Long.parseLong(f[19]) : -1;
    }
}
