package com.example.compositorapp;

import android.app.ActivityOptions;
import android.content.ClipData;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.drawable.Drawable;
import android.net.Uri;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.File;
import java.io.FileOutputStream;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;

/**
 * Sharing from enzUI to Android apps (EnzServices "share.*"), the shell's share sheet:
 *
 *   share.targets {mime, multiple}   the apps Android's share menu would offer for it:
 *                                    {targets: [{component, label, package, icon}]} (icon: a PNG
 *                                    in the shared folder's share-icons/, as the Linux side sees it)
 *   share.send {component, files[], text, subject, mime, display}
 *                                    send it to that app, on the virtual display the shell's
 *                                    frame shows. files: paths in the shared folder's share-out/
 *                                    (the shell copies them there), handed over by a per-file grant
 *
 * enzUI itself (EnzOpen's share target) is never offered here.
 */
final class EnzShare {
    private EnzShare() {}

    static final String AUTHORITY = "com.example.compositorapp.share";

    static JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        switch (what) {
            case "targets":
                return targets(c, r.optString("mime", "*/*"), r.optBoolean("multiple"));
            case "send":
                return send(c, r);
            default:
                return EnzServices.fail("unknown share op " + what);
        }
    }

    static File outDir(Context c) {
        return new File(EnzShared.dir(c), "share-out");
    }

    private static String cleanMime(String m) {
        m = m == null ? "" : m.trim().toLowerCase(Locale.ROOT);
        return m.matches("[a-z0-9.+-]+/[a-z0-9.+*-]+") ? m : "*/*";
    }

    private static JSONObject targets(Context c, String mime, boolean multiple) throws Exception {
        PackageManager pm = c.getPackageManager();
        Intent probe = new Intent(multiple ? Intent.ACTION_SEND_MULTIPLE : Intent.ACTION_SEND).setType(cleanMime(mime));
        List<ResolveInfo> found = pm.queryIntentActivities(probe, PackageManager.MATCH_DEFAULT_ONLY);
        File icons = new File(EnzShared.dir(c), "share-icons");
        icons.mkdirs();
        icons.setReadable(true, false);
        icons.setExecutable(true, false);
        JSONArray out = new JSONArray();
        Set<String> seen = new HashSet<>();
        for (ResolveInfo ri : found) {
            if (ri.activityInfo == null || !ri.activityInfo.exported) continue;
            String pkg = ri.activityInfo.packageName;
            if (pkg.equals(c.getPackageName())) continue;
            String component = pkg + "/" + ri.activityInfo.name;
            if (!seen.add(component)) continue;
            CharSequence label = ri.loadLabel(pm);
            CharSequence appLabel = ri.activityInfo.applicationInfo.loadLabel(pm);
            JSONObject t = new JSONObject();
            t.put("component", component);
            t.put("package", pkg);
            // (an app with several targets: "Messages" and "Messages · Bubble" tell them apart)
            String l = label != null ? label.toString() : pkg;
            String a = appLabel != null ? appLabel.toString() : "";
            t.put("label", l);
            t.put("app", a);
            File png = new File(icons, component.replace('/', '_').replace('$', '_') + ".png");
            if (!png.exists()) {
                try {
                    savePng(ri.loadIcon(pm), png);
                } catch (Exception ignored) {
                }
            }
            if (png.exists()) t.put("icon", "/androidcache/share-icons/" + png.getName());
            out.put(t);
            if (out.length() >= 60) break;
        }
        return EnzServices.ok().put("targets", out);
    }

    private static void savePng(Drawable d, File f) throws Exception {
        int px = 144;
        Bitmap b = Bitmap.createBitmap(px, px, Bitmap.Config.ARGB_8888);
        d.setBounds(0, 0, px, px);
        d.draw(new Canvas(b));
        File tmp = new File(f.getPath() + ".tmp");
        try (FileOutputStream o = new FileOutputStream(tmp)) {
            b.compress(Bitmap.CompressFormat.PNG, 100, o);
        }
        tmp.setReadable(true, false);
        tmp.renameTo(f);
    }

    private static JSONObject send(Context c, JSONObject r) throws Exception {
        String component = r.optString("component");
        ComponentName cn = ComponentName.unflattenFromString(component);
        if (cn == null || !EnzApps.validPackage(cn.getPackageName()) || cn.getPackageName().equals(c.getPackageName())) {
            return EnzServices.fail("not an app");
        }
        String mime = cleanMime(r.optString("mime"));
        String text = r.optString("text", "");
        String subject = r.optString("subject", "");
        JSONArray files = r.optJSONArray("files");
        File out = outDir(c);
        String outPath = out.getCanonicalPath() + "/";
        ArrayList<Uri> uris = new ArrayList<>();
        if (files != null) {
            for (int k = 0; k < files.length() && k < 50; k++) {
                File f = new File(out, files.optString(k)).getCanonicalFile();
                if (!f.getPath().startsWith(outPath) || !f.isFile()) return EnzServices.fail("not a shared file");
                uris.add(new Uri.Builder().scheme("content").authority(AUTHORITY)
                        .appendPath(f.getPath().substring(outPath.length())).build());
            }
        }
        if (uris.isEmpty() && text.isEmpty()) return EnzServices.fail("nothing to share");
        Intent i = new Intent(uris.size() > 1 ? Intent.ACTION_SEND_MULTIPLE : Intent.ACTION_SEND);
        i.setType(uris.isEmpty() ? "text/plain" : mime);
        if (uris.size() > 1) {
            i.putParcelableArrayListExtra(Intent.EXTRA_STREAM, uris);
        } else if (uris.size() == 1) {
            i.putExtra(Intent.EXTRA_STREAM, uris.get(0));
        }
        if (!uris.isEmpty()) {
            // (the grant travels with the ClipData: every file, read only)
            ClipData clip = ClipData.newRawUri("", uris.get(0));
            for (int k = 1; k < uris.size(); k++) clip.addItem(new ClipData.Item(uris.get(k)));
            i.setClipData(clip);
            i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        }
        if (!text.isEmpty()) i.putExtra(Intent.EXTRA_TEXT, text);
        if (!subject.isEmpty()) i.putExtra(Intent.EXTRA_SUBJECT, subject);
        i.setComponent(cn);
        i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        ActivityOptions o = ActivityOptions.makeBasic();
        int display = r.optInt("display", -1);
        if (display >= 0) o.setLaunchDisplayId(display);
        c.startActivity(i, o.toBundle());
        return EnzServices.ok();
    }
}
