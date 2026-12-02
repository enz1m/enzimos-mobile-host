package com.example.compositorapp;

import android.app.Activity;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.ContentResolver;
import android.content.ContentUris;
import android.content.ContentValues;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Matrix;
import android.media.ExifInterface;
import android.net.Uri;
import android.os.Build;
import android.os.PersistableBundle;
import android.provider.Telephony;
import android.telephony.CarrierConfigManager;
import android.telephony.SmsManager;
import android.telephony.SubscriptionManager;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

/**
 * Picture / group messages (MMS). We are the default SMS app, so we own the whole flow:
 * a WAP push says a message waits → Android's MmsService downloads it into our file provider →
 * we parse it ({@link MmsPdu}) and store it in the MMS provider. Sending is the reverse:
 * build an m-send-req, hand the file to MmsService, keep the copy in the outbox → sent / failed.
 *
 *   mms.list                         recent MMS with their parts (no data)
 *   mms.save_part {part_id}          {file}: the part's data in the shared cache
 *   mms.send {to[], body, subject, files[], sub_id}  files: shared-cache paths
 */
final class EnzMms {
    private static final String TAG = "EnzMms";
    static final String AUTHORITY = "com.example.compositorapp.mms";
    private static final int PDU_HEADER_FROM = 0x89, PDU_HEADER_TO = 0x97;
    private static final int MSG_BOX_INBOX = 1, MSG_BOX_SENT = 2, MSG_BOX_OUTBOX = 4, MSG_BOX_FAILED = 5;

    private EnzMms() {}

    static File dir(Context c) {
        File d = new File(EnzShared.dir(c), "mms");
        //noinspection ResultOfMethodCallIgnored
        d.mkdirs();
        return d;
    }

    static Uri fileUri(String name) {
        return Uri.parse("content://" + AUTHORITY + "/" + name);
    }

    @SuppressWarnings("deprecation")
    private static SmsManager smsManager(Context c, int sub) {
        if (sub < 0) sub = SmsManager.getDefaultSmsSubscriptionId();
        if (Build.VERSION.SDK_INT >= 31) {
            SmsManager sm = c.getSystemService(SmsManager.class);
            return sub >= 0 ? sm.createForSubscriptionId(sub) : sm;
        }
        return sub >= 0 ? SmsManager.getSmsManagerForSubscriptionId(sub) : SmsManager.getDefault();
    }

    static JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        switch (what) {
            case "list":
                return list(c);
            case "save_part":
                return savePart(c, r.optLong("part_id", -1));
            case "send":
                return send(c, r);
            default:
                return EnzServices.fail("unknown mms op " + what);
        }
    }

    // ── reading ──

    private static JSONObject list(Context c) throws Exception {
        ContentResolver cr = c.getContentResolver();
        JSONArray out = new JSONArray();
        String[] proj = {"_id", "date", "msg_box", "sub", "read"};
        try (Cursor cu = cr.query(Telephony.Mms.CONTENT_URI, proj, null, null, "date DESC LIMIT 60")) {
            while (cu != null && cu.moveToNext()) {
                long id = cu.getLong(0);
                int box = cu.getInt(2);
                JSONObject m = new JSONObject();
                m.put("id", id);
                m.put("date_ms", cu.getLong(1) * 1000L);
                m.put("incoming", box == MSG_BOX_INBOX);
                m.put("status", box == MSG_BOX_OUTBOX ? "sending" : box == MSG_BOX_FAILED ? "failed" : "");
                m.put("subject", cu.isNull(3) ? "" : cu.getString(3));
                m.put("address", address(cr, id, box == MSG_BOX_INBOX));
                StringBuilder body = new StringBuilder();
                JSONArray atts = new JSONArray();
                try (Cursor p = cr.query(Uri.parse("content://mms/" + id + "/part"),
                        new String[]{"_id", "ct", "text", "name", "cl"}, null, null, "seq")) {
                    while (p != null && p.moveToNext()) {
                        String ct = p.isNull(1) ? "" : p.getString(1);
                        if (ct.equals("application/smil")) continue;
                        if (ct.equals("text/plain")) {
                            if (body.length() > 0) body.append('\n');
                            body.append(p.isNull(2) ? "" : p.getString(2));
                        } else {
                            JSONObject a = new JSONObject();
                            a.put("part_id", p.getLong(0));
                            a.put("mime", ct);
                            String name = !p.isNull(3) ? p.getString(3) : !p.isNull(4) ? p.getString(4) : "";
                            a.put("name", name);
                            atts.put(a);
                        }
                    }
                }
                m.put("body", body.toString());
                m.put("attachments", atts);
                out.put(m);
            }
        }
        JSONObject o = EnzServices.ok();
        o.put("messages", out);
        return o;
    }

    /** The sender (incoming) or first recipient (sent) of message `id` */
    private static String address(ContentResolver cr, long id, boolean incoming) {
        int want = incoming ? PDU_HEADER_FROM : PDU_HEADER_TO;
        try (Cursor a = cr.query(Uri.parse("content://mms/" + id + "/addr"),
                new String[]{"address", "type"}, null, null, null)) {
            String any = "";
            while (a != null && a.moveToNext()) {
                String addr = a.isNull(0) ? "" : a.getString(0);
                if (addr.equals("insert-address-token")) continue;
                if (a.getInt(1) == want) return addr;
                if (any.isEmpty()) any = addr;
            }
            return any;
        } catch (Exception e) {
            return "";
        }
    }

    private static JSONObject savePart(Context c, long partId) throws Exception {
        if (partId < 0) return EnzServices.fail("no such attachment");
        ContentResolver cr = c.getContentResolver();
        String ct = "";
        try (Cursor p = cr.query(Uri.parse("content://mms/part/" + partId), new String[]{"ct"}, null, null, null)) {
            if (p != null && p.moveToFirst() && !p.isNull(0)) ct = p.getString(0);
        }
        File out = new File(dir(c), "part_" + partId + ext(ct));
        if (!out.exists()) {
            try (InputStream in = cr.openInputStream(Uri.parse("content://mms/part/" + partId));
                 OutputStream o = new FileOutputStream(out)) {
                if (in == null) return EnzServices.fail("attachment has no data");
                byte[] buf = new byte[16384];
                int n;
                while ((n = in.read(buf)) > 0) o.write(buf, 0, n);
            }
            //noinspection ResultOfMethodCallIgnored
            out.setReadable(true, false);
        }
        JSONObject o = EnzServices.ok();
        o.put("file", "mms/" + out.getName());
        o.put("mime", ct);
        return o;
    }

    static String ext(String mime) {
        switch (mime) {
            case "image/jpeg": return ".jpg";
            case "image/png": return ".png";
            case "image/gif": return ".gif";
            case "image/webp": return ".webp";
            case "video/mp4": return ".mp4";
            case "video/3gpp": return ".3gp";
            case "audio/amr": return ".amr";
            case "audio/mpeg": return ".mp3";
            case "text/x-vcard": return ".vcf";
            default: return ".bin";
        }
    }

    static String mimeOf(String name) {
        String n = name.toLowerCase();
        if (n.endsWith(".jpg") || n.endsWith(".jpeg")) return "image/jpeg";
        if (n.endsWith(".png")) return "image/png";
        if (n.endsWith(".gif")) return "image/gif";
        if (n.endsWith(".webp")) return "image/webp";
        if (n.endsWith(".mp4")) return "video/mp4";
        if (n.endsWith(".3gp")) return "video/3gpp";
        if (n.endsWith(".mp3")) return "audio/mpeg";
        if (n.endsWith(".amr")) return "audio/amr";
        if (n.endsWith(".vcf")) return "text/x-vcard";
        if (n.endsWith(".txt")) return "text/plain";
        return "application/octet-stream";
    }

    // ── storing ──

    /** Put a message into the MMS provider; returns its id */
    private static long store(Context c, MmsPdu.Message m, int box, int sub, String peer, List<String> to) throws Exception {
        ContentResolver cr = c.getContentResolver();
        Set<String> recips = new HashSet<>();
        recips.add(peer);
        if (to != null) recips.addAll(to);
        long thread = Telephony.Threads.getOrCreateThreadId(c, recips);
        ContentValues v = new ContentValues();
        v.put("thread_id", thread);
        v.put("date", m.dateSec > 0 ? m.dateSec : System.currentTimeMillis() / 1000);
        v.put("msg_box", box);
        v.put("read", box == MSG_BOX_INBOX ? 0 : 1);
        v.put("seen", box == MSG_BOX_INBOX ? 0 : 1);
        v.put("m_type", box == MSG_BOX_INBOX ? MmsPdu.RETRIEVE_CONF : MmsPdu.SEND_REQ);
        v.put("ct_t", m.contentType.isEmpty() ? "application/vnd.wap.multipart.mixed" : m.contentType);
        v.put("v", 0x12);
        if (!m.subject.isEmpty()) {
            v.put("sub", m.subject);
            v.put("sub_cs", 106);
        }
        if (!m.messageId.isEmpty()) v.put("m_id", m.messageId);
        if (!m.transactionId.isEmpty()) v.put("tr_id", m.transactionId);
        if (sub >= 0) v.put("sub_id", sub);
        Uri uri = cr.insert(Telephony.Mms.CONTENT_URI, v);
        if (uri == null) throw new IllegalStateException("MMS provider refused the message");
        long id = ContentUris.parseId(uri);

        int seq = 0;
        for (MmsPdu.Part p : m.parts) {
            ContentValues pv = new ContentValues();
            pv.put("mid", id);
            pv.put("seq", seq);
            pv.put("ct", p.contentType);
            String name = p.name.isEmpty() ? "part" + seq + ext(p.contentType) : p.name;
            pv.put("cl", name);
            pv.put("name", name);
            pv.put("cid", "<" + name + ">");
            if (p.contentType.startsWith("text/") || p.contentType.equals("application/smil")) {
                pv.put("chset", 106);
                pv.put("text", p.text());
                cr.insert(Uri.parse("content://mms/" + id + "/part"), pv);
            } else {
                Uri pu = cr.insert(Uri.parse("content://mms/" + id + "/part"), pv);
                if (pu != null) {
                    try (OutputStream o = cr.openOutputStream(pu)) {
                        if (o != null) o.write(p.data);
                    }
                }
            }
            seq++;
        }

        Uri addrUri = Uri.parse("content://mms/" + id + "/addr");
        if (box == MSG_BOX_INBOX) {
            addAddr(cr, addrUri, peer, PDU_HEADER_FROM);
            if (to != null) for (String t : to) addAddr(cr, addrUri, t, PDU_HEADER_TO);
        } else {
            addAddr(cr, addrUri, "insert-address-token", PDU_HEADER_FROM);
            for (String t : to) addAddr(cr, addrUri, t, PDU_HEADER_TO);
        }
        return id;
    }

    private static void addAddr(ContentResolver cr, Uri u, String address, int type) {
        ContentValues a = new ContentValues();
        a.put("address", address);
        a.put("type", type);
        a.put("charset", 106);
        cr.insert(u, a);
    }

    // ── receiving ──

    /** WAP push (default SMS app only): a picture message waits on the MMSC; fetch it */
    static void onWapPush(Context c, Intent intent) {
        try {
            byte[] data = intent.getByteArrayExtra("data");
            if (data == null) return;
            MmsPdu.Message n = MmsPdu.parse(data);
            if (n.type != MmsPdu.NOTIFICATION_IND || n.contentLocation.isEmpty()) {
                Log.i(TAG, "WAP push type " + n.type + " ignored");
                return;
            }
            int sub = intent.getIntExtra("subscription", SubscriptionManager.getDefaultSmsSubscriptionId());
            String name = "dl_" + System.currentTimeMillis() + ".pdu";
            File f = new File(dir(c), name);
            //noinspection ResultOfMethodCallIgnored
            f.createNewFile();
            Uri uri = fileUri(name);
            c.grantUriPermission("com.android.phone", uri,
                    Intent.FLAG_GRANT_WRITE_URI_PERMISSION | Intent.FLAG_GRANT_READ_URI_PERMISSION);
            Intent done = new Intent(c, DownloadedReceiver.class)
                    .putExtra("file", name).putExtra("sub", sub).putExtra("from", n.from);
            PendingIntent pi = PendingIntent.getBroadcast(c, name.hashCode(), done,
                    PendingIntent.FLAG_UPDATE_CURRENT | (Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0));
            Log.i(TAG, "picture message from " + n.from + " (" + n.size + " bytes): downloading");
            smsManager(c, sub).downloadMultimediaMessage(c, n.contentLocation, uri, null, pi);
        } catch (Exception e) {
            Log.w(TAG, "WAP push: " + e);
        }
    }

    public static final class DownloadedReceiver extends BroadcastReceiver {
        @Override
        public void onReceive(Context c, Intent intent) {
            String name = intent.getStringExtra("file");
            String from = intent.getStringExtra("from");
            File f = name == null ? null : new File(dir(c), name);
            try {
                if (getResultCode() != Activity.RESULT_OK || f == null || f.length() == 0) {
                    Log.w(TAG, "download failed: " + getResultCode());
                    EnzSms.notifyText(c, from == null ? "Picture message" : from,
                            "A picture message couldn't be downloaded (mobile data / MMS settings)");
                    return;
                }
                byte[] pdu = readAll(f);
                MmsPdu.Message m = MmsPdu.parse(pdu);
                String peer = !m.from.isEmpty() ? m.from : from == null ? "" : from;
                store(c, m, MSG_BOX_INBOX, intent.getIntExtra("sub", -1), peer, m.to);
                String text = "";
                boolean picture = false;
                for (MmsPdu.Part p : m.parts) {
                    if (p.contentType.equals("text/plain") && text.isEmpty()) text = p.text();
                    if (p.contentType.startsWith("image/") || p.contentType.startsWith("video/")) picture = true;
                }
                EnzSms.notifyText(c, peer, picture ? (text.isEmpty() ? "📷 Photo" : "📷 " + text) : text);
                CompositorActivity.shellGesture("sms_received");
                Log.i(TAG, "picture message stored (" + m.parts.size() + " parts)");
            } catch (Exception e) {
                Log.w(TAG, "store download: " + e);
            } finally {
                if (f != null) {
                    //noinspection ResultOfMethodCallIgnored
                    f.delete();
                }
            }
        }
    }

    // ── sending ──

    private static JSONObject send(Context c, JSONObject r) throws Exception {
        JSONArray toA = r.optJSONArray("to");
        List<String> to = new ArrayList<>();
        if (toA != null) for (int i = 0; i < toA.length(); i++) {
            String t = toA.optString(i).trim();
            if (!t.isEmpty()) to.add(t);
        }
        if (to.isEmpty()) return EnzServices.fail("no recipient");
        int sub = r.optInt("sub_id", -1);
        List<MmsPdu.Part> parts = new ArrayList<>();
        String body = r.optString("body");
        if (!body.isEmpty()) {
            MmsPdu.Part t = new MmsPdu.Part();
            t.contentType = "text/plain";
            t.name = "text.txt";
            t.data = body.getBytes(java.nio.charset.StandardCharsets.UTF_8);
            parts.add(t);
        }
        int maxSize = maxMessageSize(c, sub);
        JSONArray files = r.optJSONArray("files");
        int budget = Math.max(50_000, maxSize - 4_000 - body.length() * 4);
        int images = 0;
        if (files != null) for (int i = 0; i < files.length(); i++) {
            String mime = mimeOf(files.optString(i));
            if (mime.startsWith("image/") && !mime.equals("image/gif")) images++;
        }
        if (files != null) for (int i = 0; i < files.length(); i++) {
            String rel = files.optString(i);
            File f = new File(EnzShared.dir(c), rel);
            if (rel.contains("..") || !f.isFile()) return EnzServices.fail("attachment not found: " + rel);
            MmsPdu.Part p = new MmsPdu.Part();
            p.contentType = mimeOf(f.getName());
            p.name = f.getName();
            byte[] data = readAll(f);
            if (p.contentType.startsWith("image/") && !p.contentType.equals("image/gif")
                    && data.length > budget / Math.max(1, images)) {
                data = shrinkJpeg(f, budget / Math.max(1, images));
                p.contentType = "image/jpeg";
                p.name = p.name.replaceAll("\\.[^.]*$", "") + ".jpg";
            }
            p.data = data;
            parts.add(p);
        }
        if (parts.isEmpty()) return EnzServices.fail("nothing to send");
        int total = 0;
        for (MmsPdu.Part p : parts) total += p.data.length;
        if (total > maxSize) return EnzServices.fail("too large for a picture message (" + total / 1024 + " KB, limit " + maxSize / 1024 + " KB)");

        String tid = "T" + Long.toHexString(System.currentTimeMillis());
        String subject = r.optString("subject");
        byte[] pdu = MmsPdu.sendReq(tid, to, subject, parts);

        MmsPdu.Message copy = new MmsPdu.Message();
        copy.transactionId = tid;
        copy.subject = subject;
        copy.contentType = "application/vnd.wap.multipart.mixed";
        copy.parts.addAll(parts);
        long id = store(c, copy, MSG_BOX_OUTBOX, sub, to.get(0), to);

        String name = "send_" + id + ".pdu";
        File f = new File(dir(c), name);
        try (FileOutputStream o = new FileOutputStream(f)) {
            o.write(pdu);
        }
        Uri uri = fileUri(name);
        c.grantUriPermission("com.android.phone", uri, Intent.FLAG_GRANT_READ_URI_PERMISSION);
        Intent done = new Intent(c, SentReceiver.class).putExtra("id", id).putExtra("file", name);
        PendingIntent pi = PendingIntent.getBroadcast(c, (int) id, done,
                PendingIntent.FLAG_UPDATE_CURRENT | (Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0));
        smsManager(c, sub).sendMultimediaMessage(c, uri, null, null, pi);
        Log.i(TAG, "picture message " + id + " (" + pdu.length + " bytes) handed to MmsService");
        CompositorActivity.shellGesture("sms_received");
        JSONObject o = EnzServices.ok();
        o.put("id", id);
        return o;
    }

    public static final class SentReceiver extends BroadcastReceiver {
        @Override
        public void onReceive(Context c, Intent intent) {
            long id = intent.getLongExtra("id", -1);
            boolean ok = getResultCode() == Activity.RESULT_OK;
            Log.i(TAG, "picture message " + id + (ok ? " sent" : " failed: " + getResultCode()));
            if (id >= 0) {
                ContentValues v = new ContentValues();
                v.put("msg_box", ok ? MSG_BOX_SENT : MSG_BOX_FAILED);
                try {
                    c.getContentResolver().update(ContentUris.withAppendedId(Telephony.Mms.CONTENT_URI, id), v, null, null);
                } catch (Exception e) {
                    Log.w(TAG, "mark sent: " + e);
                }
            }
            String name = intent.getStringExtra("file");
            if (name != null) {
                //noinspection ResultOfMethodCallIgnored
                new File(dir(c), name).delete();
            }
            CompositorActivity.shellGesture("sms_received");
        }
    }

    private static int maxMessageSize(Context c, int sub) {
        try {
            CarrierConfigManager cc = c.getSystemService(CarrierConfigManager.class);
            PersistableBundle b = cc == null ? null : (sub >= 0 ? cc.getConfigForSubId(sub) : cc.getConfig());
            if (b != null) {
                int v = b.getInt(CarrierConfigManager.KEY_MMS_MAX_MESSAGE_SIZE_INT, 0);
                if (v > 0) return v;
            }
        } catch (Exception ignored) {
        }
        return 300 * 1024;
    }

    /** A photo re-encoded to fit `maxBytes` (smaller and softer until it does), upright */
    private static byte[] shrinkJpeg(File f, int maxBytes) throws Exception {
        BitmapFactory.Options bounds = new BitmapFactory.Options();
        bounds.inJustDecodeBounds = true;
        BitmapFactory.decodeFile(f.getPath(), bounds);
        int longest = Math.max(bounds.outWidth, bounds.outHeight);
        int rotate = 0;
        try {
            int o = new ExifInterface(f.getPath()).getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL);
            rotate = o == ExifInterface.ORIENTATION_ROTATE_90 ? 90 : o == ExifInterface.ORIENTATION_ROTATE_180 ? 180
                    : o == ExifInterface.ORIENTATION_ROTATE_270 ? 270 : 0;
        } catch (Exception ignored) {
        }
        for (int target : new int[]{1600, 1280, 1024, 800, 640}) {
            BitmapFactory.Options opt = new BitmapFactory.Options();
            opt.inSampleSize = 1;
            while (longest / (opt.inSampleSize * 2) >= target) opt.inSampleSize *= 2;
            Bitmap b = BitmapFactory.decodeFile(f.getPath(), opt);
            if (b == null) throw new IllegalStateException("not an image: " + f.getName());
            float scale = Math.min(1f, target / (float) Math.max(b.getWidth(), b.getHeight()));
            Matrix mx = new Matrix();
            mx.postScale(scale, scale);
            if (rotate != 0) mx.postRotate(rotate);
            Bitmap s = Bitmap.createBitmap(b, 0, 0, b.getWidth(), b.getHeight(), mx, true);
            for (int q : new int[]{85, 75, 65}) {
                ByteArrayOutputStream o = new ByteArrayOutputStream();
                s.compress(Bitmap.CompressFormat.JPEG, q, o);
                if (o.size() <= maxBytes) return o.toByteArray();
            }
        }
        throw new IllegalStateException("picture too large even when shrunk");
    }

    static byte[] readAll(File f) throws Exception {
        try (InputStream in = new FileInputStream(f)) {
            ByteArrayOutputStream o = new ByteArrayOutputStream();
            byte[] buf = new byte[16384];
            int n;
            while ((n = in.read(buf)) > 0) o.write(buf, 0, n);
            return o.toByteArray();
        }
    }
}
