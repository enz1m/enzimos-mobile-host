package dev.enzim.mobile;

import android.app.Activity;
import android.content.ContentResolver;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.provider.AlarmClock;
import android.provider.CalendarContract;
import android.provider.MediaStore;
import android.provider.OpenableColumns;
import android.util.Log;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Date;
import java.util.List;
import java.util.Locale;
import java.util.TimeZone;
import org.json.JSONObject;

/**
 * What Android apps ask the system to open, handed to the shell and its Linux apps (enzimOS is the
 * default for them, the stock apps are off):
 *  - links (http, https, mailto): the Linux app for them (xdg-open: Browser, Mail)
 *  - files (images, video, audio, PDF, EPUB, calendars): a file in the phone's shared folders opens
 *    where it is (the same folders are linked into the Linux home), anything else is copied to
 *    /androidcache/opened first; then the Linux app for its type
 *  - a new calendar event: an .ics of it, which Calendar opens as an import
 *  - alarms and timers: set straight away (EnzAlarms), the shell's Clock shows them
 * Invisible: it hands over and finishes.
 */
public class EnzOpen extends Activity {
    private static final String TAG = "EnzOpen";
    /** Android's shared storage, and where its folders are in the apps' Linux home (link-storage.sh) */
    private static final String STORAGE = "/storage/emulated/0/";
    private static final String[][] LINKED = {
            {"Pictures/", "Pictures/"}, {"DCIM/", "DCIM/"}, {"Download/", "Downloads/"},
            {"Documents/", "Documents/"}, {"Music/", "Music/"}, {"Movies/", "Videos/"}};
    private static final String APPS_HOME = "/home/enzimos/";
    /** The app's shared folder, as the chroot sees it */
    private static final String SHARED_IN_CHROOT = "/androidcache/";
    /** Copies kept for the Linux apps (older ones are removed) */
    private static final int KEEP_COPIES = 20;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        final Intent intent = getIntent();
        final Context app = getApplicationContext();
        // the app that opened a web link (a login): links back to it go to it (EnzLinks)
        Uri referrer = getReferrer();
        if (referrer != null && "android-app".equals(referrer.getScheme())) {
            EnzLinks.noteSender(referrer.getHost());
        }
        finish();
        // (copying a file can take a while: not on the main thread)
        new Thread(() -> {
            try {
                route(app, intent);
            } catch (Exception e) {
                Log.w(TAG, "couldn't hand over " + intent + ": " + e);
            }
        }, "enz-open").start();
    }

    private static void route(Context c, Intent i) throws Exception {
        if (i == null || i.getAction() == null) return;
        String a = i.getAction();
        Uri d = i.getData();
        String scheme = d != null && d.getScheme() != null ? d.getScheme().toLowerCase(Locale.ROOT) : "";
        String type = i.resolveType(c);
        type = type != null ? type.toLowerCase(Locale.ROOT) : "";

        switch (a) {
            case AlarmClock.ACTION_SET_ALARM:
                setAlarm(i);
                return;
            case AlarmClock.ACTION_SET_TIMER:
                setTimer(i);
                return;
            case AlarmClock.ACTION_SHOW_ALARMS:
                CompositorActivity.shellGesture("open_clock:alarms");
                return;
            case AlarmClock.ACTION_SHOW_TIMERS:
                CompositorActivity.shellGesture("open_clock:timer");
                return;
            default:
                break;
        }
        if ((Intent.ACTION_INSERT.equals(a) || Intent.ACTION_EDIT.equals(a)) && type.endsWith("/event")) {
            File ics = newCopy(c, "event.ics");
            try (OutputStream o = new FileOutputStream(ics)) {
                o.write(eventIcs(i).getBytes("UTF-8"));
            }
            openFile(ics);
            return;
        }
        if (Intent.ACTION_SEND.equals(a) || Intent.ACTION_SEND_MULTIPLE.equals(a)) {
            shareIn(c, i, type);
            return;
        }
        if (scheme.equals("http") || scheme.equals("https") || scheme.equals("mailto")) {
            CompositorActivity.shellGesture("open_uri:" + d);
            return;
        }
        if (Intent.ACTION_VIEW.equals(a) && (scheme.equals("content") || scheme.equals("file"))) {
            String linked = linkedPath(c, d);
            if (linked != null) {
                CompositorActivity.shellGesture("open_file:" + linked);
            } else {
                openFile(copy(c, d, type));
            }
        }
    }

    /**
     * Shared with enzimOS from an Android app's share menu: the files (copies in their own folder
     * under /androidcache/opened, or their place in the linked folders) and the text, listed in
     * that folder's share.json for the shell's share sheet ("share_in:<that file>")
     */
    private static void shareIn(Context c, Intent i, String type) throws Exception {
        java.util.ArrayList<Uri> uris = new java.util.ArrayList<>();
        if (Intent.ACTION_SEND_MULTIPLE.equals(i.getAction())) {
            java.util.ArrayList<Uri> l = i.getParcelableArrayListExtra(Intent.EXTRA_STREAM, Uri.class);
            if (l != null) uris.addAll(l);
        } else {
            Uri u = i.getParcelableExtra(Intent.EXTRA_STREAM, Uri.class);
            if (u != null) uris.add(u);
        }
        File dir = newCopy(c, "share.json").getParentFile();
        org.json.JSONArray files = new org.json.JSONArray();
        for (Uri u : uris) {
            if (files.length() >= 50) break;
            String scheme = u.getScheme() != null ? u.getScheme().toLowerCase(Locale.ROOT) : "";
            if (!scheme.equals("content") && !scheme.equals("file")) continue;
            String linked = linkedPath(c, u);
            if (linked != null) {
                files.put(linked);
                continue;
            }
            String t = c.getContentResolver().getType(u);
            File f = copyInto(c, dir, u, t != null ? t : type);
            files.put(SHARED_IN_CHROOT + "opened/" + dir.getName() + "/" + f.getName());
        }
        CharSequence text = i.getCharSequenceExtra(Intent.EXTRA_TEXT);
        String subject = i.getStringExtra(Intent.EXTRA_SUBJECT);
        if (files.length() == 0 && (text == null || text.length() == 0)) return;
        JSONObject j = new JSONObject();
        j.put("files", files);
        j.put("text", text != null ? text.toString() : "");
        j.put("subject", subject != null ? subject : "");
        j.put("mime", type);
        File manifest = new File(dir, "share.json");
        try (OutputStream o = new FileOutputStream(manifest)) {
            o.write(j.toString().getBytes("UTF-8"));
        }
        manifest.setReadable(true, false);
        CompositorActivity.shellGesture("share_in:" + SHARED_IN_CHROOT + "opened/" + dir.getName() + "/share.json");
    }

    /** One shared stream copied into `dir` (its own name, made unique) */
    private static File copyInto(Context c, File dir, Uri d, String type) throws Exception {
        ContentResolver cr = c.getContentResolver();
        String name = null;
        try (Cursor cur = cr.query(d, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (cur != null && cur.moveToFirst()) name = cur.getString(0);
        } catch (Exception ignored) {}
        if (name == null || name.isEmpty()) name = d.getLastPathSegment();
        if (name == null || name.isEmpty() || "file".equalsIgnoreCase(d.getScheme()) && name.contains("/")) {
            String ext = android.webkit.MimeTypeMap.getSingleton().getExtensionFromMimeType(type);
            name = "file" + (ext != null ? "." + ext : "");
        }
        String safe = name.replaceAll("[/\\\\\\x00-\\x1f]", "_");
        if (safe.startsWith(".") || safe.equals("share.json")) safe = "_" + safe;
        File f = new File(dir, safe);
        for (int n = 2; f.exists(); n++) f = new File(dir, n + "_" + safe);
        try (InputStream in = cr.openInputStream(d); OutputStream o = new FileOutputStream(f)) {
            if (in == null) throw new java.io.IOException("can't read " + d);
            byte[] buf = new byte[1 << 16];
            for (int n; (n = in.read(buf)) > 0; ) o.write(buf, 0, n);
        }
        f.setReadable(true, false);
        return f;
    }

    /** A file in the shared folders linked into the Linux home: its path there (null otherwise) */
    private static String linkedPath(Context c, Uri d) {
        String path = null;
        if ("file".equalsIgnoreCase(d.getScheme())) {
            path = d.getPath();
        } else if (MediaStore.AUTHORITY.equals(d.getAuthority())) {
            try (Cursor cur = c.getContentResolver().query(d,
                    new String[] {MediaStore.MediaColumns.DATA}, null, null, null)) {
                if (cur != null && cur.moveToFirst()) path = cur.getString(0);
            } catch (Exception ignored) {}
        }
        if (path == null) return null;
        path = path.replace("/sdcard/", STORAGE);
        if (!path.startsWith(STORAGE) || path.contains("/../")) return null;
        String rest = path.substring(STORAGE.length());
        for (String[] l : LINKED) {
            if (rest.startsWith(l[0])) return APPS_HOME + l[1] + rest.substring(l[0].length());
        }
        return null;
    }

    /** The content copied to the app's shared folder (/androidcache/opened) */
    private static File copy(Context c, Uri d, String type) throws Exception {
        ContentResolver cr = c.getContentResolver();
        String name = null;
        try (Cursor cur = cr.query(d, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (cur != null && cur.moveToFirst()) name = cur.getString(0);
        } catch (Exception ignored) {}
        if ((name == null || name.isEmpty()) && "file".equalsIgnoreCase(d.getScheme())) {
            name = d.getLastPathSegment();
        }
        if (name == null || name.isEmpty()) {
            String ext = android.webkit.MimeTypeMap.getSingleton().getExtensionFromMimeType(type);
            name = "file" + (ext != null ? "." + ext : "");
        }
        File f = newCopy(c, name);
        try (InputStream in = cr.openInputStream(d); OutputStream o = new FileOutputStream(f)) {
            if (in == null) throw new java.io.IOException("can't read " + d);
            byte[] buf = new byte[1 << 16];
            for (int n; (n = in.read(buf)) > 0; ) o.write(buf, 0, n);
        } catch (Exception e) {
            deleteTree(f.getParentFile());
            throw e;
        }
        f.setReadable(true, false);
        return f;
    }

    /** A new file in /androidcache/opened/<n>/ (readable by the Linux apps), keeping the last few */
    private static File newCopy(Context c, String name) {
        File root = new File(EnzShared.dir(c), "opened");
        root.mkdirs();
        root.setReadable(true, false);
        root.setExecutable(true, false);
        File[] old = root.listFiles();
        if (old != null && old.length >= KEEP_COPIES) {
            java.util.Arrays.sort(old, (x, y) -> Long.compare(x.lastModified(), y.lastModified()));
            for (int k = 0; k <= old.length - KEEP_COPIES; k++) deleteTree(old[k]);
        }
        // (its own folder: the file keeps its name, which the Linux app shows)
        File dir = new File(root, Long.toString(System.currentTimeMillis()));
        dir.mkdirs();
        dir.setReadable(true, false);
        dir.setExecutable(true, false);
        String safe = name.replaceAll("[/\\\\\\x00-\\x1f]", "_");
        if (safe.startsWith(".")) safe = "_" + safe;
        File f = new File(dir, safe.isEmpty() ? "file" : safe);
        return f;
    }

    private static void deleteTree(File f) {
        File[] kids = f.listFiles();
        if (kids != null) for (File k : kids) deleteTree(k);
        f.delete();
    }

    private static void openFile(File f) {
        f.setReadable(true, false);
        File shared = f.getParentFile().getParentFile().getParentFile();
        String rel = f.getAbsolutePath().substring(shared.getAbsolutePath().length() + 1);
        CompositorActivity.shellGesture("open_file:" + SHARED_IN_CHROOT + rel);
    }

    /** One event as iCalendar, from the extras of an ACTION_INSERT on CalendarContract.Events */
    static String eventIcs(Intent i) {
        long begin = i.getLongExtra(CalendarContract.EXTRA_EVENT_BEGIN_TIME, System.currentTimeMillis());
        long end = i.getLongExtra(CalendarContract.EXTRA_EVENT_END_TIME, begin + 3600_000L);
        boolean allDay = i.getBooleanExtra(CalendarContract.EXTRA_EVENT_ALL_DAY, false);
        List<String> l = new ArrayList<>();
        l.add("BEGIN:VCALENDAR");
        l.add("VERSION:2.0");
        l.add("PRODID:-//enzimOS//Android handover//EN");
        l.add("BEGIN:VEVENT");
        l.add("UID:" + java.util.UUID.randomUUID() + "@enzimos");
        l.add("DTSTAMP:" + utc(System.currentTimeMillis()));
        if (allDay) {
            SimpleDateFormat day = new SimpleDateFormat("yyyyMMdd", Locale.ROOT);
            day.setTimeZone(TimeZone.getTimeZone("UTC"));
            l.add("DTSTART;VALUE=DATE:" + day.format(new Date(begin)));
            l.add("DTEND;VALUE=DATE:" + day.format(new Date(Math.max(end, begin + 86_400_000L))));
        } else {
            l.add("DTSTART:" + utc(begin));
            l.add("DTEND:" + utc(Math.max(end, begin)));
        }
        text(l, "SUMMARY", i.getStringExtra(CalendarContract.Events.TITLE));
        text(l, "DESCRIPTION", i.getStringExtra(CalendarContract.Events.DESCRIPTION));
        text(l, "LOCATION", i.getStringExtra(CalendarContract.Events.EVENT_LOCATION));
        String rrule = i.getStringExtra(CalendarContract.Events.RRULE);
        if (rrule != null && rrule.matches("[A-Z0-9=;,:+-]+")) l.add("RRULE:" + rrule);
        String emails = i.getStringExtra(Intent.EXTRA_EMAIL);
        if (emails != null) {
            for (String e : emails.split("[,;]")) {
                e = e.trim();
                if (e.matches("[^\\s:;,]+@[^\\s:;,]+")) l.add("ATTENDEE:mailto:" + e);
            }
        }
        l.add("END:VEVENT");
        l.add("END:VCALENDAR");
        return String.join("\r\n", l) + "\r\n";
    }

    private static String utc(long ms) {
        SimpleDateFormat f = new SimpleDateFormat("yyyyMMdd'T'HHmmss'Z'", Locale.ROOT);
        f.setTimeZone(TimeZone.getTimeZone("UTC"));
        return f.format(new Date(ms));
    }

    /** An iCalendar text property, escaped (RFC 5545 3.3.11) */
    private static void text(List<String> l, String key, String v) {
        if (v == null || v.trim().isEmpty()) return;
        String e = v.replace("\\", "\\\\").replace(";", "\\;").replace(",", "\\,")
                .replace("\r\n", "\\n").replace("\n", "\\n").replace("\r", "");
        l.add(key + ":" + e);
    }

    /** AlarmClock.ACTION_SET_ALARM: saved (and on), the shell's Clock shows it unless asked not to */
    private static void setAlarm(Intent i) throws Exception {
        if (!i.hasExtra(AlarmClock.EXTRA_HOUR)) {
            // no time given: the app wants the user to set one
            CompositorActivity.shellGesture("open_clock:alarms");
            return;
        }
        int hour = Math.max(0, Math.min(23, i.getIntExtra(AlarmClock.EXTRA_HOUR, 7)));
        int minute = Math.max(0, Math.min(59, i.getIntExtra(AlarmClock.EXTRA_MINUTES, 0)));
        int days = 0;
        ArrayList<Integer> list = i.getIntegerArrayListExtra(AlarmClock.EXTRA_DAYS);
        if (list != null) {
            // Calendar.SUNDAY (1) … SATURDAY (7) → bit 0 = Monday … bit 6 = Sunday
            for (int day : list) if (day >= 1 && day <= 7) days |= 1 << ((day + 5) % 7);
        }
        JSONObject alarm = new JSONObject()
                .put("id", 0).put("hour", hour).put("minute", minute).put("days", days)
                .put("label", label(i)).put("enabled", true).put("kind", "alarm");
        save(alarm);
        if (!i.getBooleanExtra(AlarmClock.EXTRA_SKIP_UI, false)) {
            CompositorActivity.shellGesture("open_clock:alarms");
        }
    }

    /** AlarmClock.ACTION_SET_TIMER: started; without a length, the shell's Timer to set one */
    private static void setTimer(Intent i) throws Exception {
        int secs = i.getIntExtra(AlarmClock.EXTRA_LENGTH, 0);
        if (secs <= 0) {
            CompositorActivity.shellGesture("open_clock:timer");
            return;
        }
        secs = Math.min(secs, 86_400);
        String label = label(i);
        JSONObject timer = new JSONObject()
                .put("id", 0).put("hour", 0).put("minute", 0).put("days", 0)
                .put("label", label.isEmpty() ? "Timer" : label).put("enabled", true).put("kind", "timer")
                .put("at", System.currentTimeMillis() + secs * 1000L).put("length_s", secs);
        save(timer);
        if (!i.getBooleanExtra(AlarmClock.EXTRA_SKIP_UI, false)) {
            CompositorActivity.shellGesture("open_clock:timer");
        }
    }

    private static String label(Intent i) {
        String m = i.getStringExtra(AlarmClock.EXTRA_MESSAGE);
        return m != null ? m.trim() : "";
    }

    private static void save(JSONObject alarm) throws Exception {
        JSONObject r = new JSONObject(EnzServices.svc(
                new JSONObject().put("op", "alarm.save").put("alarm", alarm).toString()));
        if (!r.optBoolean("ok", true)) throw new Exception("alarm.save: " + r);
    }
}
