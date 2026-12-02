package com.example.compositorapp;

import android.annotation.SuppressLint;
import android.hardware.display.VirtualDisplay;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaFormat;
import android.os.Bundle;
import android.os.Looper;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.Surface;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.DataOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;

/**
 * App Link: Android apps of this phone in windows on a PC (enzimOS desktop, tools/applink).
 * Started as root through `app_process` like VdHelper (whose virtual display and input code it
 * reuses). Every PC window is one TCP connection: the app runs on its own virtual display of the
 * window's size, encoded to H.264 by the phone's hardware encoder; the window's input and its new
 * sizes come back (a resized window re-lays the app out at the new size, like a desktop window).
 *
 * Port 47870 (TCP + UDP discovery). Every request carries the pairing code from
 * <shared>/applink.token (made on first start; Settings shows it).
 *
 * Client → phone, the first line (JSON):
 *   {"op":"hello","token":…}                         → {"ok":true,"name":…} (checks the code)
 *   {"op":"list","token":…}                          → {"ok":true,"apps":[{label,component,icon(base64 png)}]}
 *   {"op":"open","token":…,"component":…,"w":…,"h":…,"dpi":…} → {"ok":true} and then the stream
 * The stream (phone → client): packets [u32 length][u8 kind][payload]; kind 1 = H.264 (Annex-B,
 * codec config and frames as the encoder gives them), kind 2 = JSON ({"size":[w,h]} when a new
 * size starts: the next H.264 is at that size).
 * Then client → phone, JSON lines: {"t":"touch","a":"d|m|u","x":0..1,"y":0..1},
 * {"t":"scroll","x","y","dx","dy"}, {"t":"key","code":android keycode,"meta":…,"down":bool},
 * {"t":"text","s":…}, {"t":"resize","w","h","dpi"}, {"t":"back"}.
 */
@SuppressLint({"PrivateApi", "DiscouragedPrivateApi", "WrongConstant"})
public final class AppStream {
    static final int PORT = 47870;
    static final String PKG = "com.example.compositorapp";
    static final File CACHE = new File(EnzShared.PATH);
    static String token;
    static int failures;
    static volatile long lockedUntil;

    // ── Pairing code ──────────────────────────────────────────────────────────

    static String loadToken() throws IOException {
        File f = new File(CACHE, "applink.token");
        if (f.isFile()) {
            String t = new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8).trim();
            if (t.length() >= 6) return t;
        }
        // six digits: typed on the PC once
        java.security.SecureRandom r = new java.security.SecureRandom();
        String t = String.format(java.util.Locale.ROOT, "%06d", r.nextInt(1_000_000));
        Files.write(f.toPath(), t.getBytes(StandardCharsets.UTF_8));
        f.setReadable(true, false);
        return t;
    }

    // ── The app list (the compositor's own, through its bridge) ──────────────

    static JSONArray launcherApps() {
        JSONArray out = new JSONArray();
        try (android.net.LocalSocket s = new android.net.LocalSocket()) {
            s.connect(new android.net.LocalSocketAddress(new File(CACHE, "android-bridge.sock").getPath(),
                    android.net.LocalSocketAddress.Namespace.FILESYSTEM));
            s.getOutputStream().write("{\"cmd\":\"get_android_apps\"}\n".getBytes(StandardCharsets.UTF_8));
            BufferedReader in = new BufferedReader(new InputStreamReader(s.getInputStream(), StandardCharsets.UTF_8));
            for (int i = 0; i < 8; i++) {
                String line = in.readLine();
                if (line == null) break;
                JSONObject o = new JSONObject(line);
                if (!"data".equals(o.optString("type"))) continue;
                JSONArray items = o.optJSONArray("items");
                if (items == null) break;
                for (int k = 0; k < items.length(); k++) {
                    JSONObject a = items.getJSONObject(k);
                    JSONObject e = new JSONObject();
                    e.put("label", a.optString("label"));
                    e.put("component", a.optString("component"));
                    String icon = a.optString("icon").replace("/androidcache/", CACHE.getPath() + "/");
                    File f = new File(icon);
                    if (f.isFile() && f.length() < 512 * 1024) {
                        e.put("icon", android.util.Base64.encodeToString(Files.readAllBytes(f.toPath()), android.util.Base64.NO_WRAP));
                    }
                    out.put(e);
                }
                break;
            }
        } catch (Exception e) {
            System.err.println("applink: app list: " + e);
        }
        return out;
    }

    // ── One window: a virtual display + an encoder that follows its size ─────

    static final class Window {
        final Socket sock;
        final DataOutputStream out;
        VirtualDisplay vd;
        int displayId;
        volatile Encoder enc;
        int w, h, dpi;

        Window(Socket sock) throws IOException {
            this.sock = sock;
            this.out = new DataOutputStream(new java.io.BufferedOutputStream(sock.getOutputStream(), 1 << 16));
        }

        synchronized void packet(int kind, byte[] data, int off, int len) throws IOException {
            out.writeInt(len);
            out.writeByte(kind);
            out.write(data, off, len);
            out.flush();
        }

        void sizePacket() throws IOException {
            byte[] j = ("{\"size\":[" + w + "," + h + "]}").getBytes(StandardCharsets.UTF_8);
            packet(2, j, 0, j.length);
        }
    }

    /** Sizes the encoder takes: even, within its limits, never tiny */
    static int[] fit(int w, int h) {
        w = Math.max(160, w);
        h = Math.max(160, h);
        // H.264 level limits of phone encoders: keep the long side ≤ 2560, the area ≤ 2560×1600
        double k = Math.min(1.0, Math.min(2560.0 / Math.max(w, h), Math.sqrt(2560.0 * 1600 / ((double) w * h))));
        w = (int) (w * k) & ~15;
        h = (int) (h * k) & ~15;
        return new int[]{Math.max(160, w), Math.max(160, h)};
    }

    static final class Encoder {
        final MediaCodec codec;
        final Surface surface;
        final Thread drain;
        volatile boolean stop;

        Encoder(Window win, int w, int h) throws IOException {
            MediaFormat f = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h);
            f.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
            // ~0.12 bits per pixel at 60 fps: crisp text, a few Mbit/s for a phone-sized window
            int bitrate = (int) Math.max(2_000_000, Math.min(24_000_000, (long) w * h * 60 * 12 / 100));
            f.setInteger(MediaFormat.KEY_BIT_RATE, bitrate);
            f.setInteger(MediaFormat.KEY_FRAME_RATE, 60);
            f.setFloat(MediaFormat.KEY_MAX_FPS_TO_ENCODER, 60f);
            f.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 10);
            // a still screen still sends a frame now and then (a new viewer sees it at once)
            f.setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 100_000);
            f.setInteger(MediaFormat.KEY_LATENCY, 0);
            f.setInteger(MediaFormat.KEY_PRIORITY, 0);
            try { f.setInteger(MediaFormat.KEY_LOW_LATENCY, 1); } catch (Throwable ignored) {}
            codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC);
            codec.configure(f, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
            surface = codec.createInputSurface();
            codec.start();
            drain = new Thread(() -> {
                MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
                byte[] buf = new byte[1 << 18];
                boolean first = true;
                try {
                    while (!stop) {
                        int i = codec.dequeueOutputBuffer(info, 100_000);
                        if (i < 0) continue;
                        ByteBuffer b = codec.getOutputBuffer(i);
                        if (b != null && info.size > 0 && first) {
                            first = false;
                            System.err.println("applink: first output " + w + "x" + h);
                        }
                        if (b != null && info.size > 0) {
                            if (buf.length < info.size) buf = new byte[info.size * 2];
                            b.position(info.offset);
                            b.get(buf, 0, info.size);
                            if (!stop) win.packet(1, buf, 0, info.size);
                        }
                        codec.releaseOutputBuffer(i, false);
                    }
                } catch (Exception e) {
                    if (!stop) {
                        System.err.println("applink: stream ended: " + e);
                        try { win.sock.close(); } catch (IOException ignored) {}
                    }
                }
            }, "applink-enc");
            drain.start();
        }

        void close() {
            stop = true;
            try { drain.join(500); } catch (InterruptedException ignored) {}
            try { codec.stop(); } catch (Exception ignored) {}
            codec.release();
            surface.release();
        }

        void keyframe() {
            Bundle b = new Bundle();
            b.putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0);
            try { codec.setParameters(b); } catch (Exception ignored) {}
        }
    }

    /**
     * New window size: a new encoder at that size, the display resized and moved onto it (the
     * app relayouts), then the old encoder closed. The display is never without a surface: with
     * none it turned off and stayed silent on the new one.
     */
    static void resize(Window win, int w, int h, int dpi) throws IOException {
        int[] s = fit(w, h);
        dpi = Math.max(80, Math.min(640, dpi));
        if (s[0] == win.w && s[1] == win.h && dpi == win.dpi) return;
        long t0 = SystemClock.uptimeMillis();
        Encoder e = new Encoder(win, s[0], s[1]);
        Encoder old = win.enc;
        win.w = s[0];
        win.h = s[1];
        win.dpi = dpi;
        win.sizePacket();
        win.vd.resize(win.w, win.h, win.dpi);
        win.vd.setSurface(e.surface);
        win.enc = e;
        if (old != null) old.close();
        System.err.println("applink: resized to " + win.w + "x" + win.h + "@" + win.dpi + " in "
                + (SystemClock.uptimeMillis() - t0) + " ms");
    }

    // ── Input on the window's display ─────────────────────────────────────────

    static void touch(Window win, char a, float x, float y, long[] downTime) throws Exception {
        long now = SystemClock.uptimeMillis();
        if (a == 'd') downTime[0] = now;
        int action = a == 'd' ? MotionEvent.ACTION_DOWN : a == 'u' ? MotionEvent.ACTION_UP : MotionEvent.ACTION_MOVE;
        java.util.LinkedHashMap<Integer, float[]> f = new java.util.LinkedHashMap<>();
        f.put(0, new float[]{x * win.w, y * win.h});
        VdHelper.injectFingers(downTime[0], now, action, f, win.displayId);
    }

    static void scroll(Window win, float x, float y, float dx, float dy) throws Exception {
        long now = SystemClock.uptimeMillis();
        MotionEvent.PointerProperties[] p = {new MotionEvent.PointerProperties()};
        p[0].id = 0;
        p[0].toolType = MotionEvent.TOOL_TYPE_MOUSE;
        MotionEvent.PointerCoords[] c = {new MotionEvent.PointerCoords()};
        c[0].x = x * win.w;
        c[0].y = y * win.h;
        c[0].setAxisValue(MotionEvent.AXIS_VSCROLL, dy);
        c[0].setAxisValue(MotionEvent.AXIS_HSCROLL, dx);
        MotionEvent ev = MotionEvent.obtain(now, now, MotionEvent.ACTION_SCROLL, 1, p, c, 0, 0, 1f, 1f, 0, 0,
                InputDevice.SOURCE_MOUSE, 0);
        VdHelper.inject(ev, win.displayId);
        ev.recycle();
    }

    static void key(Window win, int code, int meta, boolean down) throws Exception {
        long now = SystemClock.uptimeMillis();
        KeyEvent ev = new KeyEvent(now, now, down ? KeyEvent.ACTION_DOWN : KeyEvent.ACTION_UP, code, 0, meta,
                KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0, InputDevice.SOURCE_KEYBOARD);
        VdHelper.inject(ev, win.displayId);
    }

    static final KeyCharacterMap KCM = KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD);

    /** Typed text as the key events that make it (what the virtual keyboard map can type) */
    static void text(Window win, String s) throws Exception {
        KeyEvent[] evs = KCM.getEvents(s.toCharArray());
        if (evs == null) {
            // a character the key map can't type (é, emoji): one at a time, skipping what fails
            for (char ch : s.toCharArray()) {
                KeyEvent[] one = KCM.getEvents(new char[]{ch});
                if (one != null) for (KeyEvent e : one) VdHelper.inject(e, win.displayId);
            }
            return;
        }
        for (KeyEvent e : evs) VdHelper.inject(e, win.displayId);
    }

    // ── A connection ──────────────────────────────────────────────────────────

    static void reply(OutputStream o, JSONObject j) throws IOException {
        o.write((j.toString() + "\n").getBytes(StandardCharsets.UTF_8));
        o.flush();
    }

    static JSONObject err(String e) {
        JSONObject o = new JSONObject();
        try { o.put("ok", false); o.put("error", e); } catch (Exception ignored) {}
        return o;
    }

    static void handle(Socket s) {
        Window win = null;
        try {
            s.setTcpNoDelay(true);
            BufferedReader in = new BufferedReader(new InputStreamReader(s.getInputStream(), StandardCharsets.UTF_8));
            String first = in.readLine();
            if (first == null) return;
            JSONObject req = new JSONObject(first);
            OutputStream o = s.getOutputStream();
            if (SystemClock.uptimeMillis() < lockedUntil) {
                reply(o, err("too many wrong codes: try again in a minute"));
                return;
            }
            if (!token.equals(req.optString("token"))) {
                Thread.sleep(800); // (no fast guessing)
                // five wrong codes (from anywhere) close the door for a minute: a 6-digit code
                // can't be walked through
                synchronized (AppStream.class) {
                    if (++failures >= 5) {
                        failures = 0;
                        lockedUntil = SystemClock.uptimeMillis() + 60_000;
                    }
                }
                reply(o, err("wrong pairing code"));
                return;
            }
            failures = 0;
            String op = req.optString("op");
            if ("hello".equals(op)) {
                JSONObject r = new JSONObject();
                r.put("ok", true);
                r.put("name", android.os.Build.MODEL);
                reply(o, r);
                return;
            }
            if ("list".equals(op)) {
                JSONObject r = new JSONObject();
                r.put("ok", true);
                r.put("apps", launcherApps());
                reply(o, r);
                return;
            }
            if (!"open".equals(op)) {
                reply(o, err("unknown op"));
                return;
            }
            String component = req.optString("component");
            int[] sz = fit(req.optInt("w", 720), req.optInt("h", 1280));
            win = new Window(s);
            win.w = sz[0];
            win.h = sz[1];
            win.dpi = Math.max(80, Math.min(640, req.optInt("dpi", 240)));
            Encoder e0 = new Encoder(win, win.w, win.h);
            win.enc = e0;
            win.vd = VdHelper.createDisplay("enzUI-applink", win.w, win.h, win.dpi, e0.surface);
            win.displayId = win.vd.getDisplay().getDisplayId();
            VdHelper.imeOnDisplay(win.displayId);
            Process p = Runtime.getRuntime().exec(new String[]{"am", "start", "--display",
                    String.valueOf(win.displayId), "--activity-reorder-to-front", "-n", component});
            p.waitFor();
            JSONObject r = new JSONObject();
            r.put("ok", true);
            r.put("display", win.displayId);
            reply(o, r);
            win.sizePacket();
            System.err.println("applink: " + component + " on display " + win.displayId + " " + win.w + "x" + win.h);
            long[] downTime = {0};
            String line;
            while ((line = in.readLine()) != null) {
                try {
                    JSONObject m = new JSONObject(line);
                    switch (m.optString("t")) {
                        case "touch":
                            touch(win, m.optString("a", "m").charAt(0), (float) m.optDouble("x"), (float) m.optDouble("y"), downTime);
                            break;
                        case "scroll":
                            scroll(win, (float) m.optDouble("x"), (float) m.optDouble("y"),
                                    (float) m.optDouble("dx"), (float) m.optDouble("dy"));
                            break;
                        case "key":
                            key(win, m.optInt("code"), m.optInt("meta"), m.optBoolean("down", true));
                            break;
                        case "text":
                            text(win, m.optString("s"));
                            break;
                        case "back":
                            key(win, KeyEvent.KEYCODE_BACK, 0, true);
                            key(win, KeyEvent.KEYCODE_BACK, 0, false);
                            break;
                        case "resize":
                            resize(win, m.optInt("w"), m.optInt("h"), m.optInt("dpi", win.dpi));
                            break;
                        case "keyframe":
                            if (win.enc != null) win.enc.keyframe();
                            break;
                        default:
                    }
                } catch (Exception ex) {
                    System.err.println("applink: " + line + ": " + ex);
                }
            }
        } catch (Exception e) {
            System.err.println("applink: connection: " + e);
        } finally {
            if (win != null) {
                // the window closed: the display goes (and with it the app's activity), then the encoder
                if (win.vd != null) win.vd.release();
                Encoder e = win.enc;
                win.enc = null;
                if (e != null) e.close();
            }
            try { s.close(); } catch (IOException ignored) {}
        }
    }

    /** "ENZ-APPLINK?" on UDP → "ENZ-APPLINK <port> <model>" (the PC finds the phone on the LAN) */
    static void discovery() {
        try (DatagramSocket d = new DatagramSocket(PORT)) {
            byte[] b = new byte[64];
            while (true) {
                DatagramPacket q = new DatagramPacket(b, b.length);
                d.receive(q);
                String m = new String(q.getData(), 0, q.getLength(), StandardCharsets.UTF_8);
                if (!m.startsWith("ENZ-APPLINK?")) continue;
                byte[] a = ("ENZ-APPLINK " + PORT + " " + android.os.Build.MODEL).getBytes(StandardCharsets.UTF_8);
                d.send(new DatagramPacket(a, a.length, q.getAddress(), q.getPort()));
            }
        } catch (Exception e) {
            System.err.println("applink: discovery off: " + e);
        }
    }

    public static void main(String[] args) throws Exception {
        if (Looper.getMainLooper() == null) Looper.prepareMainLooper();
        token = loadToken();
        new Thread(AppStream::discovery, "applink-discovery").start();
        try (ServerSocket ss = new ServerSocket(PORT, 8, InetAddress.getByName("0.0.0.0"))) {
            System.err.println("applink: listening on " + PORT);
            while (true) {
                Socket s = ss.accept();
                new Thread(() -> handle(s), "applink-conn").start();
            }
        }
    }
}
