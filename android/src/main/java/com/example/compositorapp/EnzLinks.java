package com.example.compositorapp;

import android.app.ActivityOptions;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.net.Uri;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import org.json.JSONObject;

/**
 * Links from the Linux side for Android apps (EnzServices "links.*"): what a Linux app or the
 * browser can't open itself, an Android app may (an OAuth login returning to the app that started
 * it, a shop's app link, `intent:` and `market:` links).
 *
 *   links.app {uri}                     the Android app for it: {package, component, label}, or
 *                                       fail when none takes it
 *   links.open {uri, package, display}  open it in that app, on the virtual display the shell's
 *                                       frame shows (-1: Android's own)
 *
 * As on Android: a web link goes to an app only when the app is verified (or approved by the user)
 * for its domain; browsers and enzUI itself never take a link here.
 */
final class EnzLinks {
    private EnzLinks() {}

    /** Schemes never handed to an Android app from here */
    private static final Set<String> REFUSED = new HashSet<>(java.util.Arrays.asList(
            "file", "content", "javascript", "data", "about", "blob", "filesystem", "chrome", "android-app"));
    /** An app that sent a link to the Linux browser lately (EnzOpen): its own scheme comes back to it */
    private static volatile String sRecentSender;
    private static volatile long sRecentAt;
    private static final long RECENT_MS = 30 * 60 * 1000L;

    /** EnzOpen: `pkg` just opened a web link in the Linux browser */
    static void noteSender(String pkg) {
        if (pkg == null || !EnzApps.validPackage(pkg)) return;
        sRecentSender = pkg;
        sRecentAt = System.currentTimeMillis();
    }

    static JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        switch (what) {
            case "app":
                return app(c, r.optString("uri"));
            case "open":
                return open(c, r.optString("uri"), r.optString("package"), r.optInt("display", -1));
            default:
                return EnzServices.fail("unknown links op " + what);
        }
    }

    /** The link as a VIEW intent (an `intent:` link: its data and package only), or null */
    static Intent viewIntent(String uri) {
        if (uri == null || uri.length() > 8192) return null;
        for (int i = 0; i < uri.length(); i++) if (Character.isISOControl(uri.charAt(i))) return null;
        Uri data;
        String pkg = null;
        if (uri.regionMatches(true, 0, "intent:", 0, 7)) {
            // (web pages' intent links: data and package taken, the rest — component, extras,
            // flags, selector — dropped, as browsers do)
            try {
                Intent parsed = Intent.parseUri(uri, Intent.URI_INTENT_SCHEME);
                data = parsed.getData();
                pkg = parsed.getPackage();
                if (data == null && pkg == null) return null;
            } catch (Exception e) {
                return null;
            }
        } else {
            data = Uri.parse(uri);
        }
        if (data != null) {
            String scheme = data.getScheme();
            if (scheme == null || REFUSED.contains(scheme.toLowerCase(Locale.ROOT))) return null;
        }
        Intent i = data != null ? new Intent(Intent.ACTION_VIEW, data) : new Intent(Intent.ACTION_MAIN);
        i.addCategory(Intent.CATEGORY_BROWSABLE);
        if (pkg != null) {
            if (!EnzApps.validPackage(pkg)) return null;
            i.setPackage(pkg);
        }
        return i;
    }

    private static JSONObject app(Context c, String uri) throws Exception {
        Intent i = viewIntent(uri);
        if (i == null) return EnzServices.fail("not a link for an app");
        PackageManager pm = c.getPackageManager();
        Set<String> browsers = browsers(pm);
        boolean web = i.getData() != null && i.getData().getScheme() != null
                && i.getData().getScheme().toLowerCase(Locale.ROOT).matches("https?");
        String host = web ? i.getData().getHost() : null;
        List<ResolveInfo> found = i.getData() == null
                ? pm.queryIntentActivities(new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
                        .setPackage(i.getPackage()), 0)
                : pm.queryIntentActivities(i, PackageManager.MATCH_DEFAULT_ONLY);
        List<ResolveInfo> apps = new ArrayList<>();
        for (ResolveInfo ri : found) {
            String p = ri.activityInfo.packageName;
            if (p.equals(c.getPackageName()) || browsers.contains(p) || EnzApps.moduleDisabled(p)) continue;
            if (web && !linkApproved(p, host)) continue;
            apps.add(ri);
        }
        if (apps.isEmpty()) return EnzServices.fail("no Android app takes this link");
        // the app that started a login gets its answer back (several may share a scheme)
        ResolveInfo pick = apps.get(0);
        String recent = sRecentSender;
        if (recent != null && System.currentTimeMillis() - sRecentAt < RECENT_MS) {
            for (ResolveInfo ri : apps) if (ri.activityInfo.packageName.equals(recent)) pick = ri;
        }
        String pkg = pick.activityInfo.packageName;
        // the frame shows the app as its launcher entry starts it (else the activity found)
        String component = pkg + "/" + pick.activityInfo.name;
        Intent launch = pm.getLaunchIntentForPackage(pkg);
        if (launch != null && launch.getComponent() != null) {
            component = launch.getComponent().flattenToShortString();
        }
        JSONObject o = EnzServices.ok();
        o.put("package", pkg);
        o.put("component", component);
        o.put("label", String.valueOf(pick.activityInfo.applicationInfo.loadLabel(pm)));
        return o;
    }

    private static JSONObject open(Context c, String uri, String pkg, int display) throws Exception {
        Intent i;
        if (uri.startsWith("enzui-contact-call:") && uri.substring(19).matches("[0-9]{1,18}")) {
            // a contact's call entry of the app (EnzCallLog.callback: calling back in WhatsApp…)
            i = EnzCallLog.entryIntent(c, Long.parseLong(uri.substring(19)));
            if (i == null) return EnzServices.fail("no such contact entry");
            i.setPackage(pkg);
            i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            ActivityOptions o = ActivityOptions.makeBasic();
            if (display >= 0) o.setLaunchDisplayId(display);
            c.startActivity(i, o.toBundle());
            return EnzServices.ok();
        }
        i = viewIntent(uri);
        if (i == null) return EnzServices.fail("not a link for an app");
        if (!EnzApps.validPackage(pkg) || pkg.equals(c.getPackageName())) return EnzServices.fail("not an app");
        if (i.getPackage() != null && !i.getPackage().equals(pkg)) return EnzServices.fail("the link names another app");
        if (i.getData() == null) {
            // (an intent: link naming only the app: the app as its launcher entry starts it)
            Intent launch = c.getPackageManager().getLaunchIntentForPackage(pkg);
            if (launch == null) return EnzServices.fail("the app has no start screen");
            i = launch;
        }
        i.setPackage(pkg);
        i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        ActivityOptions opts = ActivityOptions.makeBasic();
        if (display >= 0) opts.setLaunchDisplayId(display);
        c.startActivity(i, opts.toBundle());
        return EnzServices.ok();
    }

    /** Packages that open any web link (a browser takes every https address) */
    private static Set<String> browsers(PackageManager pm) {
        Set<String> out = new HashSet<>();
        Intent probe = new Intent(Intent.ACTION_VIEW, Uri.parse("https://enzui-probe.invalid/"))
                .addCategory(Intent.CATEGORY_BROWSABLE);
        for (ResolveInfo ri : pm.queryIntentActivities(probe, PackageManager.MATCH_ALL)) {
            out.add(ri.activityInfo.packageName);
        }
        return out;
    }

    /**
     * Android's rule for web links: the app is verified (or approved) for the domain and may open
     * its links, or the user turned the domain on for it (`pm get-app-links`, as root: other apps'
     * link states aren't ours to read otherwise)
     */
    static boolean linkApproved(String pkg, String host) {
        if (host == null || host.isEmpty() || !EnzApps.validPackage(pkg)) return false;
        String out = EnzApps.root("pm get-app-links --user 0 " + pkg, 10)[0];
        host = host.toLowerCase(Locale.ROOT);
        boolean allowed = !out.contains("link handling allowed: false");
        boolean verified = false, enabled = false;
        String section = "";
        for (String raw : out.split("\n")) {
            String l = raw.trim();
            if (l.equals("Enabled:") || l.equals("Disabled:")) {
                section = l;
                continue;
            }
            int colon = l.lastIndexOf(':');
            if (colon > 0 && !l.endsWith(":")) {
                String domain = l.substring(0, colon).trim().toLowerCase(Locale.ROOT);
                String state = l.substring(colon + 1).trim();
                if (covers(domain, host) && (state.equals("verified") || state.equals("approved")
                        || state.equals("migrated") || state.equals("restored") || state.startsWith("system_configured"))) {
                    verified = true;
                }
            } else if (section.equals("Enabled:") && covers(l.toLowerCase(Locale.ROOT), host)) {
                enabled = true;
            }
        }
        return (verified && allowed) || enabled;
    }

    private static boolean covers(String domain, String host) {
        if (domain.startsWith("*.")) return host.endsWith(domain.substring(1)) || host.equals(domain.substring(2));
        return domain.equals(host);
    }
}
