package com.example.compositorapp;

import java.io.ByteArrayOutputStream;
import java.nio.charset.Charset;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;

/**
 * Minimal MMS PDU codec (OMA MMS Encapsulation 1.2 over WAP WSP), just what a phone needs:
 * read m-notification-ind (a picture message is waiting) and m-retrieve-conf (the downloaded
 * message), and write m-send-req (send one). Plain Java, no Android classes.
 */
final class MmsPdu {
    // Message types (X-Mms-Message-Type)
    static final int SEND_REQ = 0x80;
    static final int NOTIFICATION_IND = 0x82;
    static final int RETRIEVE_CONF = 0x84;

    // Header fields (already | 0x80)
    private static final int H_BCC = 0x81, H_CC = 0x82, H_CONTENT_LOCATION = 0x83, H_CONTENT_TYPE = 0x84,
            H_DATE = 0x85, H_FROM = 0x89, H_MESSAGE_CLASS = 0x8A, H_MESSAGE_ID = 0x8B, H_MESSAGE_TYPE = 0x8C,
            H_MMS_VERSION = 0x8D, H_MESSAGE_SIZE = 0x8E, H_SUBJECT = 0x96, H_TO = 0x97, H_TRANSACTION_ID = 0x98,
            H_DELIVERY_REPORT = 0x86, H_READ_REPORT = 0x90, H_EXPIRY = 0x88;

    static final class Part {
        String contentType = "application/octet-stream";
        String name = "";
        String charset = "utf-8";
        byte[] data = new byte[0];

        String text() {
            try {
                return new String(data, Charset.forName(charset));
            } catch (Exception e) {
                return new String(data, StandardCharsets.UTF_8);
            }
        }
    }

    static final class Message {
        int type;
        String transactionId = "";
        String messageId = "";
        String contentLocation = "";
        String from = "";
        final List<String> to = new ArrayList<>();
        String subject = "";
        long dateSec;
        long size;
        long expirySec;
        String contentType = "";
        final List<Part> parts = new ArrayList<>();
    }

    // ── decoding ──

    private static final class Reader {
        final byte[] b;
        int p;

        Reader(byte[] b) {
            this.b = b;
        }

        boolean more() {
            return p < b.length;
        }

        int peek() {
            return b[p] & 0xFF;
        }

        int u8() {
            return b[p++] & 0xFF;
        }

        long uintvar() {
            long v = 0;
            for (int i = 0; i < 5 && more(); i++) {
                int x = u8();
                v = (v << 7) | (x & 0x7F);
                if ((x & 0x80) == 0) break;
            }
            return v;
        }

        /** Value-length (WSP 8.4.2.2): 0–30 itself, 31 then uintvar */
        int valueLength() {
            int x = u8();
            if (x < 31) return x;
            if (x == 31) return (int) uintvar();
            throw new IllegalStateException("not a value length");
        }

        String text() {
            int start = p;
            if (more() && (peek() == 0x7F || peek() == 0x22)) start = ++p;
            while (more() && b[p] != 0) p++;
            String s = new String(b, start, p - start, StandardCharsets.UTF_8);
            if (more()) p++; // the 0
            return s;
        }

        long longInteger() {
            int n = u8();
            long v = 0;
            for (int i = 0; i < n && more(); i++) v = (v << 8) | u8();
            return v;
        }

        /** Short-integer or Long-integer */
        long integer() {
            if (peek() >= 0x80) return u8() & 0x7F;
            return longInteger();
        }

        /** Any value, skipped by its general shape (WSP 8.4.1.2) */
        void skipValue() {
            int x = peek();
            if (x <= 30) {
                p += 1 + x;
            } else if (x == 31) {
                p++;
                p += (int) uintvar();
            } else if (x < 128) {
                text();
            } else {
                p++;
            }
        }

        /** Encoded-string-value: text, or Value-length Char-set Text */
        String encodedString() {
            int x = peek();
            if (x > 30) return text();
            int len = valueLength();
            int end = p + len;
            String cs = charsetName((int) integer());
            int start = p;
            int stop = start;
            while (stop < end && b[stop] != 0) stop++;
            String s;
            try {
                s = new String(b, start, stop - start, Charset.forName(cs));
            } catch (Exception e) {
                s = new String(b, start, stop - start, StandardCharsets.UTF_8);
            }
            p = end;
            return s;
        }
    }

    static String charsetName(int mib) {
        switch (mib) {
            case 3: return "us-ascii";
            case 4: return "iso-8859-1";
            case 1000: return "utf-16";
            case 1015: return "utf-16";
            default: return "utf-8";
        }
    }

    /** Well-known content types (WSP Assigned Numbers, the ones MMS uses) */
    static String wellKnownType(int code) {
        switch (code) {
            case 0x00: return "*/*";
            case 0x02: return "text/html";
            case 0x03: return "text/plain";
            case 0x06: return "text/x-vcalendar";
            case 0x07: return "text/x-vcard";
            case 0x1D: return "image/gif";
            case 0x1E: return "image/jpeg";
            case 0x1F: return "image/tiff";
            case 0x20: return "image/png";
            case 0x21: return "image/vnd.wap.wbmp";
            case 0x23: return "application/vnd.wap.multipart.mixed";
            case 0x26: return "application/vnd.wap.multipart.alternative";
            case 0x33: return "application/vnd.wap.multipart.related";
            default: return "application/octet-stream";
        }
    }

    /** Content-type-value with its parameters (charset / name) into `part` */
    private static String contentType(Reader r, Part part) {
        int x = r.peek();
        if (x >= 0x80) {
            r.u8();
            return wellKnownType(x & 0x7F);
        }
        if (x > 31) return r.text();
        int len = r.valueLength();
        int end = r.p + len;
        String type;
        if (r.peek() >= 0x80) type = wellKnownType(r.u8() & 0x7F);
        else if (r.peek() > 31) type = r.text();
        else type = wellKnownType((int) r.longInteger());
        // parameters
        while (r.p < end) {
            int pk = r.peek();
            if (pk >= 0x80) {
                int param = r.u8() & 0x7F;
                if (param == 0x01 && part != null) { // charset
                    if (r.peek() > 31 && r.peek() < 128) part.charset = r.text();
                    else part.charset = charsetName((int) r.integer());
                } else if ((param == 0x05 || param == 0x17) && part != null) { // name / name (1.4)
                    part.name = r.text();
                } else {
                    r.skipValue();
                }
            } else {
                r.text(); // untyped parameter name
                if (r.p < end) r.skipValue();
            }
        }
        r.p = end;
        return type;
    }

    static Message parse(byte[] pdu) {
        Reader r = new Reader(pdu);
        Message m = new Message();
        while (r.more()) {
            int h = r.u8();
            if (h < 0x80) {
                // application header: name and value are text
                r.p--;
                r.text();
                r.text();
                continue;
            }
            switch (h) {
                case H_MESSAGE_TYPE:
                    m.type = r.u8();
                    break;
                case H_TRANSACTION_ID:
                    m.transactionId = r.text();
                    break;
                case H_MESSAGE_ID:
                    m.messageId = r.text();
                    break;
                case H_CONTENT_LOCATION:
                    m.contentLocation = r.text();
                    break;
                case H_FROM: {
                    int len = r.valueLength();
                    int end = r.p + len;
                    if (r.peek() == 0x80) { // address present
                        r.u8();
                        m.from = stripType(r.encodedString());
                    }
                    r.p = end;
                    break;
                }
                case H_TO:
                    m.to.add(stripType(r.encodedString()));
                    break;
                case H_SUBJECT:
                    m.subject = r.encodedString();
                    break;
                case H_DATE:
                    m.dateSec = r.longInteger();
                    break;
                case H_MESSAGE_SIZE:
                    m.size = r.longInteger();
                    break;
                case H_EXPIRY: {
                    int len = r.valueLength();
                    int end = r.p + len;
                    int token = r.u8();
                    long v = r.integer();
                    m.expirySec = token == 0x80 ? v : System.currentTimeMillis() / 1000 + v;
                    r.p = end;
                    break;
                }
                case H_CONTENT_TYPE: {
                    m.contentType = contentType(r, null);
                    if (m.contentType.contains("multipart")) parseMultipart(r, m);
                    else {
                        Part p = new Part();
                        p.contentType = m.contentType;
                        p.data = copy(pdu, r.p, pdu.length - r.p);
                        m.parts.add(p);
                    }
                    return m; // the body ends the PDU
                }
                default:
                    r.skipValue();
            }
        }
        return m;
    }

    private static void parseMultipart(Reader r, Message m) {
        long count = r.uintvar();
        for (long i = 0; i < count && r.more(); i++) {
            int headersLen = (int) r.uintvar();
            int dataLen = (int) r.uintvar();
            int headersEnd = r.p + headersLen;
            Part part = new Part();
            part.contentType = contentType(r, part);
            while (r.p < headersEnd) {
                int h = r.u8();
                if (h == 0x8E && part.name.isEmpty()) { // Content-Location
                    part.name = r.text();
                } else if (h >= 0x80) {
                    r.skipValue();
                } else {
                    r.p--;
                    r.text();
                    if (r.p < headersEnd) r.text();
                }
            }
            r.p = headersEnd;
            int len = Math.min(dataLen, r.b.length - r.p);
            part.data = copy(r.b, r.p, Math.max(0, len));
            r.p += Math.max(0, len);
            m.parts.add(part);
        }
    }

    private static byte[] copy(byte[] b, int off, int len) {
        byte[] out = new byte[len];
        System.arraycopy(b, off, out, 0, len);
        return out;
    }

    /** "+353…/TYPE=PLMN" → "+353…" */
    static String stripType(String a) {
        int i = a.indexOf("/TYPE=");
        return i < 0 ? a : a.substring(0, i);
    }

    // ── encoding ──

    private static void uintvar(ByteArrayOutputStream o, long v) {
        byte[] tmp = new byte[5];
        int n = 0;
        do {
            tmp[n++] = (byte) (v & 0x7F);
            v >>>= 7;
        } while (v != 0);
        for (int i = n - 1; i >= 0; i--) o.write(i == 0 ? tmp[i] : (tmp[i] | 0x80));
    }

    private static void valueLength(ByteArrayOutputStream o, int len) {
        if (len < 31) o.write(len);
        else {
            o.write(31);
            uintvar(o, len);
        }
    }

    private static void text(ByteArrayOutputStream o, String s) {
        byte[] b = s.getBytes(StandardCharsets.UTF_8);
        if (b.length > 0 && (b[0] & 0xFF) >= 0x80) o.write(0x7F);
        o.write(b, 0, b.length);
        o.write(0);
    }

    /** Encoded-string-value in UTF-8 (charset 106), for anything that isn't plain ASCII */
    private static void encodedString(ByteArrayOutputStream o, String s) {
        boolean ascii = true;
        for (int i = 0; i < s.length(); i++) if (s.charAt(i) >= 0x80) ascii = false;
        if (ascii) {
            text(o, s);
            return;
        }
        ByteArrayOutputStream v = new ByteArrayOutputStream();
        v.write(0xEA); // utf-8, short-integer 106
        text(v, s);
        valueLength(o, v.size());
        byte[] vb = v.toByteArray();
        o.write(vb, 0, vb.length);
    }

    /** Content type of a part as bytes (well-known code where there is one, utf-8 for text) */
    private static byte[] partType(Part p) {
        ByteArrayOutputStream o = new ByteArrayOutputStream();
        String t = p.contentType.toLowerCase();
        if (t.equals("text/plain")) {
            // Value-length, text/plain, Charset = utf-8
            o.write(3);
            o.write(0x83);
            o.write(0x81);
            o.write(0xEA);
        } else if (t.equals("image/jpeg")) {
            o.write(0x9E);
        } else if (t.equals("image/gif")) {
            o.write(0x9D);
        } else if (t.equals("image/png")) {
            o.write(0xA0);
        } else {
            text(o, t);
        }
        return o.toByteArray();
    }

    /** m-send-req to `to` with `parts` (the sender is filled in by the network) */
    static byte[] sendReq(String transactionId, List<String> to, String subject, List<Part> parts) {
        ByteArrayOutputStream o = new ByteArrayOutputStream();
        o.write(H_MESSAGE_TYPE);
        o.write(SEND_REQ);
        o.write(H_TRANSACTION_ID);
        text(o, transactionId);
        o.write(H_MMS_VERSION);
        o.write(0x92); // 1.2
        o.write(H_DATE);
        long now = System.currentTimeMillis() / 1000;
        byte[] d = {(byte) (now >>> 24), (byte) (now >>> 16), (byte) (now >>> 8), (byte) now};
        o.write(4);
        o.write(d, 0, 4);
        o.write(H_FROM);
        o.write(1);
        o.write(0x81); // insert-address-token
        for (String a : to) {
            o.write(H_TO);
            String addr = a.contains("@") ? a : a.replaceAll("[^0-9+*#]", "") + "/TYPE=PLMN";
            encodedString(o, addr);
        }
        if (subject != null && !subject.isEmpty()) {
            o.write(H_SUBJECT);
            encodedString(o, subject);
        }
        o.write(H_MESSAGE_CLASS);
        o.write(0x80); // personal
        o.write(H_DELIVERY_REPORT);
        o.write(0x81); // no
        o.write(H_READ_REPORT);
        o.write(0x81); // no
        o.write(H_CONTENT_TYPE);
        o.write(0xA3); // application/vnd.wap.multipart.mixed (must be the last header)
        uintvar(o, parts.size());
        for (Part p : parts) {
            ByteArrayOutputStream h = new ByteArrayOutputStream();
            byte[] ct = partType(p);
            h.write(ct, 0, ct.length);
            if (!p.name.isEmpty()) {
                h.write(0x8E); // Content-Location
                text(h, p.name);
            }
            uintvar(o, h.size());
            uintvar(o, p.data.length);
            byte[] hb = h.toByteArray();
            o.write(hb, 0, hb.length);
            o.write(p.data, 0, p.data.length);
        }
        return o.toByteArray();
    }
}
