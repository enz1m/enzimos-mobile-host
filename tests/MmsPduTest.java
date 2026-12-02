package com.example.compositorapp;
import java.util.*;
import java.nio.charset.StandardCharsets;
public class MmsPduTest {
    static void check(boolean ok, String what) { System.out.println((ok ? "PASS " : "FAIL ") + what); if (!ok) System.exit(1); }
    public static void main(String[] a) {
        // 1. send-req round trip
        List<MmsPdu.Part> parts = new ArrayList<>();
        MmsPdu.Part t = new MmsPdu.Part(); t.contentType = "text/plain"; t.name = "text.txt"; t.data = "Héllo 👋 from enzim".getBytes(StandardCharsets.UTF_8); parts.add(t);
        MmsPdu.Part img = new MmsPdu.Part(); img.contentType = "image/jpeg"; img.name = "photo.jpg"; img.data = new byte[70000]; new Random(1).nextBytes(img.data); parts.add(img);
        byte[] pdu = MmsPdu.sendReq("T123", Arrays.asList("+353 89 123 4567"), "Sübject", parts);
        MmsPdu.Message m = MmsPdu.parse(pdu);
        check(m.type == MmsPdu.SEND_REQ, "type send-req");
        check(m.transactionId.equals("T123"), "transaction id");
        check(m.to.size() == 1 && m.to.get(0).equals("+353891234567"), "to: " + m.to);
        check(m.subject.equals("Sübject"), "utf-8 subject: " + m.subject);
        check(m.contentType.contains("multipart.mixed"), "multipart");
        check(m.parts.size() == 2, "2 parts");
        check(m.parts.get(0).contentType.equals("text/plain") && m.parts.get(0).text().equals("Héllo 👋 from enzim"), "text part: " + m.parts.get(0).text());
        check(m.parts.get(0).name.equals("text.txt"), "text name");
        check(m.parts.get(1).contentType.equals("image/jpeg") && Arrays.equals(m.parts.get(1).data, img.data), "jpeg part 70 kB intact");
        check(m.parts.get(1).name.equals("photo.jpg"), "image name");
        // 2. a typical m-notification-ind (hand-built per OMA-MMS-ENC 1.2 §6.2)
        java.io.ByteArrayOutputStream o = new java.io.ByteArrayOutputStream();
        o.write(0x8C); o.write(0x82);                       // type notification-ind
        o.write(0x98); o.writeBytes("tid42\0".getBytes());   // transaction id
        o.write(0x8D); o.write(0x92);                       // version 1.2
        o.write(0x89); byte[] from = "+15550100/TYPE=PLMN\0".getBytes(); o.write(from.length + 1); o.write(0x80); o.writeBytes(from);
        o.write(0x8A); o.write(0x80);                       // class personal
        o.write(0x8E); o.write(2); o.write(0x30); o.write(0x39);  // size 12345
        o.write(0x88); o.write(3); o.write(0x81); o.write(0x82); o.write(0x30); // expiry (relative): skipped, not checked
        o.write(0x83); o.writeBytes("http://mmsc.example/abc?x=1\0".getBytes());
        MmsPdu.Message n = MmsPdu.parse(o.toByteArray());
        check(n.type == MmsPdu.NOTIFICATION_IND, "notification type");
        check(n.transactionId.equals("tid42"), "notification tid");
        check(n.from.equals("+15550100"), "notification from: " + n.from);
        check(n.size == 12345, "size " + n.size);
        check(n.contentLocation.equals("http://mmsc.example/abc?x=1"), "content location: " + n.contentLocation);
        // 3. retrieve-conf with a related multipart (smil + text + image, charset param, Date)
        java.io.ByteArrayOutputStream r = new java.io.ByteArrayOutputStream();
        r.write(0x8C); r.write(0x84);
        r.write(0x8B); r.writeBytes("mid-1\0".getBytes());
        r.write(0x85); r.write(4); r.write(0x67); r.write(0x40); r.write(0x00); r.write(0x00);
        r.write(0x89); byte[] f2 = "+15550199/TYPE=PLMN\0".getBytes(); r.write(f2.length + 1); r.write(0x80); r.writeBytes(f2);
        r.write(0x96); r.writeBytes("Hi\0".getBytes());
        r.write(0x84); // content-type: general form related; type=application/smil; start=<smil>
        java.io.ByteArrayOutputStream ct = new java.io.ByteArrayOutputStream();
        ct.write(0xB3); ct.write(0x89); ct.writeBytes("application/smil\0".getBytes()); ct.write(0x8A); ct.writeBytes("<smil>\0".getBytes());
        r.write(ct.size()); r.writeBytes(ct.toByteArray());
        r.write(3); // 3 parts
        byte[][] datas = {"<smil/>".getBytes(), "Look at this".getBytes(), new byte[]{1,2,3,4,5}};
        byte[][] hdrs = {
            concat(new byte[]{}, "application/smil\0".getBytes()),
            new byte[]{3, (byte)0x83, (byte)0x81, (byte)0xEA},
            concat(new byte[]{(byte)0x9E, (byte)0x8E}, "pic.jpg\0".getBytes())
        };
        for (int i = 0; i < 3; i++) { r.write(hdrs[i].length); r.write(datas[i].length); r.writeBytes(hdrs[i]); r.writeBytes(datas[i]); }
        MmsPdu.Message rc = MmsPdu.parse(r.toByteArray());
        check(rc.type == MmsPdu.RETRIEVE_CONF, "retrieve-conf");
        check(rc.from.equals("+15550199") && rc.subject.equals("Hi") && rc.messageId.equals("mid-1"), "rc headers");
        check(rc.dateSec == 0x67400000L, "date");
        check(rc.parts.size() == 3, "3 parts");
        check(rc.parts.get(1).text().equals("Look at this"), "text");
        check(rc.parts.get(2).contentType.equals("image/jpeg") && rc.parts.get(2).name.equals("pic.jpg") && rc.parts.get(2).data.length == 5, "image");
        System.out.println("all passed");
    }
    static byte[] concat(byte[] a, byte[] b) { byte[] c = Arrays.copyOf(a, a.length + b.length); System.arraycopy(b, 0, c, a.length, b.length); return c; }
}
