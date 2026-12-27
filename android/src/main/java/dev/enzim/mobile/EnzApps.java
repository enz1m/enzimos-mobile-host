package dev.enzim.mobile;

import android.content.Context;
import android.content.Intent;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.File;
import java.io.InputStreamReader;
import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.TimeUnit;

/**
 * Android apps as Settings → Android apps manages them (EnzServices "apps.*"):
 *   apps.list                        launchable apps, disabled ones too (label, version, state, icon)
 *   apps.enable / apps.disable {package}
 *   apps.uninstall {package}         user-installed apps only (system apps can only be disabled)
 *   apps.install {path}              an .apk in the shared storage (pm install -r, as root)
 *                                    → {package} it installed
 *   apps.stores                      Play Store / Play services present, microG and whether this
 *                                    Android lets it stand in for them
 * Changes run as root (`su -c pm …`); package names and paths are checked before they get there.
 */
final class EnzApps {
    private static final String TAG = "EnzApps";
    /** The stock apps the shell replaces, disabled by the enzimOS module (uninstall.sh restores them):
     *  not offered for re-enabling. The stock Phone app stays enabled (Telecom's fallback call screen)
     *  but is the shell's Phone's to stand in for, so it isn't listed either. */
    static final String[] MODULE_DISABLED = {
            "com.android.launcher3", "org.lineageos.jelly", "org.lineageos.eleven", "org.lineageos.twelve",
            "org.lineageos.glimpse", "com.android.contacts", "com.android.deskclock",
            "com.android.calculator2", "org.lineageos.etar", "org.lineageos.camelot", "com.android.messaging",
            "com.android.dialer"};

    private EnzApps() {}

    static JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        switch (what) {
            case "list":
                return list(c);
            case "enable":
                return pm(c, r.optString("package"), "enable");
            case "disable":
                return pm(c, r.optString("package"), "disable");
            case "uninstall":
                return pm(c, r.optString("package"), "uninstall");
            case "install":
                return install(c, r.optString("path"));
            case "stores":
                return stores(c);
            default:
                return EnzServices.fail("unknown apps op " + what);
        }
    }

    static boolean validPackage(String p) {
        return p != null && p.length() > 2 && p.length() < 200 && p.matches("[A-Za-z0-9_]+(\\.[A-Za-z0-9_]+)+");
    }

    static boolean moduleDisabled(String pkg) {
        for (String p : MODULE_DISABLED) if (p.equals(pkg)) return true;
        return false;
    }

    /** Disabled apps' activities only resolve with these */
    private static final int WITH_DISABLED =
            PackageManager.MATCH_DISABLED_COMPONENTS | PackageManager.MATCH_DISABLED_UNTIL_USED_COMPONENTS;

    /** Launcher entries per package, the switched-off ones too: an app with several can change its icon */
    static Map<String, Integer> launcherEntries(PackageManager pm, Intent launcher) {
        Map<String, Integer> n = new HashMap<>();
        for (ResolveInfo ri : pm.queryIntentActivities(launcher, WITH_DISABLED)) n.merge(ri.activityInfo.packageName, 1, Integer::sum);
        return n;
    }

    static void exportIcon(PackageManager pm, ResolveInfo ri, File icon) {
        try {
            android.graphics.drawable.Drawable d = ri.loadIcon(pm);
            int sz = 144;
            android.graphics.Bitmap b = android.graphics.Bitmap.createBitmap(sz, sz, android.graphics.Bitmap.Config.ARGB_8888);
            d.setBounds(0, 0, sz, sz);
            d.draw(new android.graphics.Canvas(b));
            try (java.io.FileOutputStream fo = new java.io.FileOutputStream(icon)) {
                b.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, fo);
            }
            icon.setReadable(true, false);
        } catch (Exception ignored) {}
    }

    private static JSONObject list(Context c) throws Exception {
        PackageManager pm = c.getPackageManager();
        Intent launcher = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER);
        Map<String, ResolveInfo> byPkg = new HashMap<>();
        // (the icon it shows now first: an app may ship others switched off, a disguise say)
        for (ResolveInfo ri : pm.queryIntentActivities(launcher, 0)) {
            byPkg.putIfAbsent(ri.activityInfo.packageName, ri);
        }
        Map<String, Integer> entries = launcherEntries(pm, launcher);
        for (ResolveInfo ri : pm.queryIntentActivities(launcher, WITH_DISABLED)) {
            String pkg = ri.activityInfo.packageName;
            ResolveInfo have = byPkg.get(pkg);
            if (have == null || (!have.activityInfo.applicationInfo.enabled && !have.activityInfo.enabled && ri.activityInfo.enabled)) byPkg.put(pkg, ri);
        }
        File dir = new File(EnzShared.dir(c), "android-icons");
        dir.mkdirs();
        dir.setReadable(true, false);
        dir.setExecutable(true, false);
        JSONArray arr = new JSONArray();
        for (Map.Entry<String, ResolveInfo> e : byPkg.entrySet()) {
            String pkg = e.getKey();
            if (pkg.equals(c.getPackageName()) || moduleDisabled(pkg)) continue;
            ResolveInfo ri = e.getValue();
            ApplicationInfo ai = ri.activityInfo.applicationInfo;
            JSONObject o = new JSONObject();
            o.put("package", pkg);
            o.put("component", pkg + "/" + ri.activityInfo.name);
            o.put("label", String.valueOf(ri.loadLabel(pm)));
            o.put("enabled", ai.enabled);
            // part of the Android build (updated or not): can be disabled, not uninstalled
            o.put("system", (ai.flags & ApplicationInfo.FLAG_SYSTEM) != 0);
            try {
                PackageInfo pi = pm.getPackageInfo(pkg, PackageManager.MATCH_DISABLED_COMPONENTS);
                o.put("version", pi.versionName == null ? "" : pi.versionName);
            } catch (Exception ignored) {
                o.put("version", "");
            }
            File icon = new File(dir, pkg + ".png");
            if (!icon.exists() || entries.get(pkg) > 1) exportIcon(pm, ri, icon);
            o.put("icon", "/androidcache/android-icons/" + pkg + ".png");
            arr.put(o);
        }
        JSONObject out = EnzServices.ok();
        out.put("apps", arr);
        return out;
    }

    private static boolean isSystem(Context c, String pkg) {
        try {
            ApplicationInfo ai = c.getPackageManager().getApplicationInfo(pkg, PackageManager.MATCH_DISABLED_COMPONENTS);
            return (ai.flags & ApplicationInfo.FLAG_SYSTEM) != 0;
        } catch (Exception e) {
            return false;
        }
    }

    private static JSONObject pm(Context c, String pkg, String op) throws Exception {
        if (!validPackage(pkg)) return EnzServices.fail("not a package name");
        if (pkg.equals(c.getPackageName()) || moduleDisabled(pkg)) return EnzServices.fail("this app is managed by enzimOS");
        String cmd;
        switch (op) {
            case "enable":
                cmd = "pm enable --user 0 " + pkg;
                break;
            case "disable":
                cmd = "pm disable-user --user 0 " + pkg;
                break;
            default:
                if (isSystem(c, pkg)) return EnzServices.fail("a system app can be disabled, not uninstalled");
                cmd = "pm uninstall " + pkg;
        }
        String[] res = root(cmd, 60);
        boolean ok = res[0].contains("Success") || res[0].contains("new state");
        JSONObject o = ok ? EnzServices.ok() : EnzServices.fail(res[0].trim().isEmpty() ? res[1].trim() : res[0].trim());
        o.put("output", res[0].trim());
        return o;
    }

    private static JSONObject install(Context c, String path) throws Exception {
        // the shared storage only (Linux sees it as ~/Downloads, ~/Documents, …), a plain .apk
        if (path == null || !path.startsWith("/storage/emulated/0/") || !path.toLowerCase().endsWith(".apk")
                || path.contains("/../") || path.contains("'") || path.contains("\n")
                || path.startsWith("/storage/emulated/0/Android/")) {
            return EnzServices.fail("not an .apk in the phone storage");
        }
        // system_server may not read FUSE files, nor a descriptor of one (SELinux): install a copy in
        // /data/local/tmp (which it may read), removed afterwards whatever happens
        String q = "'" + path + "'";
        String tmp = "/data/local/tmp/enz-install-" + System.nanoTime() + ".apk";
        long started = System.currentTimeMillis();
        String[] res = root("cp " + q + " " + tmp + " && chmod 644 " + tmp + " && pm install -r --user 0 " + tmp
                + "; r=$?; rm -f " + tmp + "; exit $r", 300);
        String out = (res[0] + "\n" + res[1]).trim();
        if (res[0].contains("Success")) {
            JSONObject o = EnzServices.ok();
            o.put("output", "Success");
            o.put("package", updatedSince(c.getPackageManager(), started));
            return o;
        }
        return EnzServices.fail(installError(out));
    }

    /** The package installed or updated last, at `since` or later; "" when there is none */
    private static String updatedSince(PackageManager pm, long since) {
        String pkg = "";
        long at = since;
        for (PackageInfo p : pm.getInstalledPackages(0)) {
            if (p.lastUpdateTime >= at) {
                at = p.lastUpdateTime;
                pkg = p.packageName;
            }
        }
        return pkg;
    }

    /** pm's answer as one readable line (it can be a whole Java stack trace) */
    static String installError(String out) {
        if (out.contains("Failed to parse")) return "this file isn't a valid Android app (.apk)";
        int i = out.indexOf("Failure [");
        if (i >= 0) {
            int j = out.indexOf(']', i);
            String code = out.substring(i + 9, j > i ? j : out.length());
            if (code.startsWith("INSTALL_FAILED_UPDATE_INCOMPATIBLE")) return "a different version of this app is installed (signed by someone else): uninstall it first";
            if (code.startsWith("INSTALL_FAILED_VERSION_DOWNGRADE")) return "a newer version of this app is already installed";
            if (code.startsWith("INSTALL_FAILED_INSUFFICIENT_STORAGE")) return "not enough storage";
            if (code.startsWith("INSTALL_FAILED_OLDER_SDK")) return "the app needs a newer Android version";
            if (code.startsWith("INSTALL_FAILED_NO_MATCHING_ABIS")) return "the app isn't made for this phone's processor";
            return code;
        }
        for (String line : out.split("\n")) {
            if (line.startsWith("Error: ")) return line.substring(7);
        }
        return out.isEmpty() ? "install failed" : out.split("\n")[0];
    }

    private static JSONObject stores(Context c) throws Exception {
        PackageManager pm = c.getPackageManager();
        JSONObject o = EnzServices.ok();
        boolean services = isMicrog(pm, GMS), companion = isMicrog(pm, VENDING);
        o.put("play_store", enabledApp(pm, VENDING) && !companion);
        o.put("play_services", enabledApp(pm, GMS) && !services);
        o.put("microg", services && companion);
        // (Android shows apps Google's certificate for microG only if it accepts it in Google's place)
        o.put("microg_accepted", services && hasCertificate(pm, GMS, GOOGLE_CERTIFICATE));
        o.put("fdroid", enabledApp(pm, "org.fdroid.fdroid"));
        o.put("aurora", enabledApp(pm, "com.aurora.store"));
        // LineageOS accepts microG's own builds by their signature, on its (userdebug) builds and with
        // no permission to look for; other systems with the older patch define one
        boolean spoof = pm.hasSystemFeature("org.lineageos.android") && !"user".equals(android.os.Build.TYPE);
        try {
            pm.getPermissionInfo("android.permission.FAKE_PACKAGE_SIGNATURE", 0);
            spoof = true;
        } catch (Exception ignored) {}
        o.put("signature_spoofing", spoof);
        return o;
    }

    private static final String GMS = "com.google.android.gms", VENDING = "com.android.vending";
    /** SHA-256 of the certificate Google signs Play services with */
    private static final String GOOGLE_CERTIFICATE = "f0fd6c5b410f25cb25c3b53346c8972fae30f8ee7411df910480ad6b2d60db83";

    /** microG's stand-in for a Google app (it names the signature it asks to be shown with) */
    private static boolean isMicrog(PackageManager pm, String pkg) {
        try {
            ApplicationInfo ai = pm.getApplicationInfo(pkg, PackageManager.GET_META_DATA);
            return ai.metaData != null && ai.metaData.containsKey("fake-signature");
        } catch (Exception e) {
            return false;
        }
    }

    private static boolean hasCertificate(PackageManager pm, String pkg, String sha256) {
        try {
            PackageInfo p = pm.getPackageInfo(pkg, PackageManager.GET_SIGNING_CERTIFICATES);
            for (android.content.pm.Signature sig : p.signingInfo.getApkContentsSigners()) {
                StringBuilder hex = new StringBuilder();
                for (byte b : java.security.MessageDigest.getInstance("SHA-256").digest(sig.toByteArray())) hex.append(String.format("%02x", b));
                if (hex.toString().equals(sha256)) return true;
            }
        } catch (Exception ignored) {}
        return false;
    }

    private static boolean enabledApp(PackageManager pm, String pkg) {
        try {
            return pm.getApplicationInfo(pkg, 0).enabled;
        } catch (Exception e) {
            return false;
        }
    }

    /** {stdout, stderr} of a root command (the caller built it from checked parts) */
    /**
     * `pkg`'s tasks on Android's own display (where an app's full-screen intent or its own activity
     * start puts them) moved to `display`, the shell's frame: launching onto a display
     * doesn't move a task that already exists elsewhere. True when one was moved.
     */
    static boolean pullTasks(String pkg, int display) {
        if (display < 0 || !validPackage(pkg)) return false;
        String list = root("am stack list", 8)[0];
        boolean moved = false;
        int rootTask = -1, rootDisplay = -1;
        for (String l : list.split("\n")) {
            java.util.regex.Matcher m = java.util.regex.Pattern.compile("^RootTask id=(\\d+) .*displayId=(\\d+)").matcher(l);
            if (m.find()) {
                rootTask = Integer.parseInt(m.group(1));
                rootDisplay = Integer.parseInt(m.group(2));
                continue;
            }
            if (rootTask >= 0 && rootDisplay == 0 && display != 0 && l.trim().matches("taskId=\\d+: " + java.util.regex.Pattern.quote(pkg) + "/.*")) {
                root("am display move-stack " + rootTask + " " + display, 8);
                Log.i("EnzApps", "moved " + pkg + "'s task to display " + display);
                moved = true;
                rootTask = -1;
            }
        }
        return moved;
    }

    static String[] root(String cmd, int timeoutSec) {
        String su = "su";
        for (String cand : new String[]{"/system/bin/su", "/debug_ramdisk/su", "/sbin/su"}) {
            if (new File(cand).exists()) { su = cand; break; }
        }
        try {
            Process p = new ProcessBuilder(su, "-c", cmd).start();
            StringBuilder out = new StringBuilder(), err = new StringBuilder();
            Thread t = new Thread(() -> drain(p.getErrorStream(), err));
            t.start();
            drain(p.getInputStream(), out);
            if (!p.waitFor(timeoutSec, TimeUnit.SECONDS)) {
                p.destroy();
                return new String[]{out.toString(), "timed out"};
            }
            t.join(1000);
            return new String[]{out.toString(), err.toString()};
        } catch (Exception e) {
            Log.w(TAG, "root: " + e);
            return new String[]{"", e.toString()};
        }
    }

    private static void drain(java.io.InputStream in, StringBuilder sb) {
        try (BufferedReader r = new BufferedReader(new InputStreamReader(in))) {
            String l;
            while ((l = r.readLine()) != null) sb.append(l).append('\n');
        } catch (Exception ignored) {}
    }
}
