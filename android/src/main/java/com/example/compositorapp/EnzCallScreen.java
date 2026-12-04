package com.example.compositorapp;

import android.content.Context;
import android.media.AudioFormat;
import android.media.AudioManager;
import android.media.AudioRecord;
import android.media.AudioTrack;
import android.media.MediaRecorder;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import android.util.Log;

import org.json.JSONObject;

import java.io.File;
import java.io.FileDescriptor;
import java.io.FileInputStream;

/**
 * Call screening's audio: the caller's voice out of a call and sound into it, for the shell's
 * screening (the transcript, the greeting, quick answers). The microphone stays muted throughout.
 *
 *   calls.screen_start                 the caller's audio (16 kHz mono s16) into call_rx.fifo
 *   calls.screen_say {file}            a 16 kHz mono s16 file from the shared folder into the call
 *   calls.screen_stop                  both off
 *
 * Android's call audio interception (AudioManager's call uplink injection and downlink extraction,
 * CALL_AUDIO_INTERCEPTION, system APIs reached by reflection); where the modem can't, the downlink
 * capture source. Every failure is reported, never thrown: the call itself goes on as any call.
 */
final class EnzCallScreen {
    private static final String TAG = "EnzCallScreen";
    static final int RATE = 16000;

    private static volatile boolean sListening;
    /** Recording the call: both sides into a stereo WAV (caller left, you right) */
    private static volatile boolean sRecording;
    private static Thread sRecorder;
    private static long sRecordedFrames;
    private static Thread sListen;
    private static volatile Thread sSay;
    private static String sCapture = "";

    private EnzCallScreen() {}

    private static AudioFormat format(int channel) {
        return new AudioFormat.Builder()
                .setSampleRate(RATE)
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setChannelMask(channel)
                .build();
    }

    /** Android's interception says it can take this phone's calls' audio */
    private static boolean interceptable(AudioManager am) {
        try {
            return (boolean) AudioManager.class.getMethod("isPstnCallAudioInterceptable").invoke(am);
        } catch (Throwable t) {
            Log.w(TAG, "isPstnCallAudioInterceptable: " + t);
            return false;
        }
    }

    @SuppressWarnings("MissingPermission")
    private static AudioRecord downlink(AudioManager am) {
        if (interceptable(am)) {
            try {
                AudioRecord r = (AudioRecord) AudioManager.class
                        .getMethod("getCallDownlinkExtractionAudioRecord", AudioFormat.class)
                        .invoke(am, format(AudioFormat.CHANNEL_IN_MONO));
                if (r != null && r.getState() == AudioRecord.STATE_INITIALIZED) {
                    sCapture = "interception";
                    return r;
                }
                if (r != null) r.release();
            } catch (Throwable t) {
                Log.w(TAG, "downlink extraction: " + t);
            }
        }
        // the older way: the downlink as a capture source (CAPTURE_AUDIO_OUTPUT)
        for (int source : new int[] {MediaRecorder.AudioSource.VOICE_DOWNLINK, MediaRecorder.AudioSource.VOICE_CALL}) {
            try {
                int min = AudioRecord.getMinBufferSize(RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT);
                AudioRecord r = new AudioRecord(source, RATE, AudioFormat.CHANNEL_IN_MONO,
                        AudioFormat.ENCODING_PCM_16BIT, Math.max(min, RATE));
                if (r.getState() == AudioRecord.STATE_INITIALIZED) {
                    sCapture = source == MediaRecorder.AudioSource.VOICE_DOWNLINK ? "downlink" : "voice_call";
                    return r;
                }
                r.release();
            } catch (Throwable t) {
                Log.w(TAG, "capture source " + source + ": " + t);
            }
        }
        return null;
    }

    private static AudioTrack uplink(AudioManager am) {
        if (!interceptable(am)) return null;
        try {
            AudioTrack t = (AudioTrack) AudioManager.class
                    .getMethod("getCallUplinkInjectionAudioTrack", AudioFormat.class)
                    .invoke(am, format(AudioFormat.CHANNEL_OUT_MONO));
            if (t != null && t.getState() == AudioTrack.STATE_INITIALIZED) return t;
            if (t != null) t.release();
        } catch (Throwable t) {
            Log.w(TAG, "uplink injection: " + t);
        }
        return null;
    }

    static synchronized JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        AudioManager am = c.getSystemService(AudioManager.class);
        if (am == null) return EnzServices.fail("no audio service");
        switch (what) {
            case "screen_answer": {
                // the ringing call, answered with the microphone off: the caller hears only the greeting
                if (!EnzInCallService.isRinging()) return EnzServices.fail("no call ringing");
                EnzInCallService.setCallMuted(true);
                EnzInCallService.answerActiveCall();
                return EnzServices.ok();
            }
            case "screen_start": {
                File fifo = new File(EnzShared.dir(c), "call_rx.fifo");
                if (!fifo.exists()) return EnzServices.fail("the shell's call pipe isn't there");
                stopListening();
                AudioRecord rec = downlink(am);
                if (rec == null) return EnzServices.fail("this phone doesn't give the call's audio");
                sListening = true;
                final AudioRecord record = rec;
                sListen = new Thread(() -> listen(record, fifo), "enz-call-screen");
                sListen.start();
                JSONObject o = EnzServices.ok();
                o.put("capture", sCapture);
                o.put("speak", interceptable(am));
                return o;
            }
            case "screen_say": {
                String name = r.optString("file");
                if (name.isEmpty() || name.contains("/") || name.contains("..")) return EnzServices.fail("bad file");
                File f = new File(EnzShared.dir(c), name);
                if (!f.canRead()) return EnzServices.fail("no such file");
                AudioTrack t = uplink(am);
                if (t == null) return EnzServices.fail("this phone can't play into a call");
                stopSaying();
                Thread th = new Thread(() -> say(t, f), "enz-call-say");
                sSay = th;
                th.start();
                JSONObject o = EnzServices.ok();
                o.put("ms", f.length() * 1000 / (RATE * 2));
                return o;
            }
            case "screen_silence": {
                // an unknown caller, silenced: it rings on without a sound, a missed call after
                android.telecom.TelecomManager tm = c.getSystemService(android.telecom.TelecomManager.class);
                if (tm == null) return EnzServices.fail("no telecom");
                tm.silenceRinger();
                return EnzServices.ok();
            }
            case "screen_block": {
                // Android's blocked numbers (the default dialer may add them): no more calls or texts
                String number = r.optString("number").trim();
                if (number.isEmpty()) return EnzServices.fail("no number");
                android.content.ContentValues v = new android.content.ContentValues();
                v.put(android.provider.BlockedNumberContract.BlockedNumbers.COLUMN_ORIGINAL_NUMBER, number);
                c.getContentResolver().insert(android.provider.BlockedNumberContract.BlockedNumbers.CONTENT_URI, v);
                return EnzServices.ok();
            }
            case "record_start": {
                // the caller (downlink) and you (uplink), each to its pipe for the transcript and
                // both into call_rec.wav
                if (sRecording || sListening) return EnzServices.fail("already listening to this call");
                AudioRecord them = downlink(am);
                if (them == null) return EnzServices.fail("this phone doesn't give the call's audio");
                AudioRecord you = uplink(c);
                sRecording = true;
                sRecordedFrames = 0;
                File dir = EnzShared.dir(c);
                final AudioRecord a = them, b = you;
                sRecorder = new Thread(() -> record(a, b, dir), "enz-call-record");
                sRecorder.start();
                JSONObject o = EnzServices.ok();
                o.put("capture", sCapture);
                o.put("you", you != null);
                o.put("speak", interceptable(am));
                return o;
            }
            case "record_stop": {
                sRecording = false;
                Thread t = sRecorder;
                sRecorder = null;
                if (t != null) t.join(3000);
                JSONObject o = EnzServices.ok();
                o.put("file", "call_rec.wav");
                o.put("ms", sRecordedFrames * 1000 / RATE);
                return o;
            }
            case "screen_hush": {
                stopSaying();
                return EnzServices.ok();
            }
            case "screen_stop": {
                stopSaying();
                stopListening();
                return EnzServices.ok();
            }
            default:
                return EnzServices.fail("unknown screening op " + what);
        }
    }

    /** You, as the call hears you (Android's uplink capture; null where the phone doesn't give it) */
    @SuppressWarnings("MissingPermission")
    private static AudioRecord uplink(Context c) {
        try {
            int min = AudioRecord.getMinBufferSize(RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT);
            AudioRecord r = new AudioRecord(MediaRecorder.AudioSource.VOICE_UPLINK, RATE, AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT, Math.max(min, RATE));
            if (r.getState() == AudioRecord.STATE_INITIALIZED) return r;
            r.release();
        } catch (Throwable t) {
            Log.w(TAG, "uplink capture: " + t);
        }
        return null;
    }

    private static FileDescriptor openFifo(File f) {
        try {
            return Os.open(f.getPath(), OsConstants.O_WRONLY | OsConstants.O_NONBLOCK, 0);
        } catch (ErrnoException e) {
            return null;
        }
    }

    private static void wavHeader(java.io.RandomAccessFile f, long frames) throws java.io.IOException {
        long data = frames * 4;
        java.nio.ByteBuffer h = java.nio.ByteBuffer.allocate(44).order(java.nio.ByteOrder.LITTLE_ENDIAN);
        h.put("RIFF".getBytes()).putInt((int) (36 + data)).put("WAVE".getBytes())
                .put("fmt ".getBytes()).putInt(16).putShort((short) 1).putShort((short) 2)
                .putInt(RATE).putInt(RATE * 4).putShort((short) 4).putShort((short) 16)
                .put("data".getBytes()).putInt((int) data);
        f.seek(0);
        f.write(h.array());
    }

    private static void record(AudioRecord them, AudioRecord you, File dir) {
        File rx = new File(dir, "call_rx.fifo"), tx = new File(dir, "call_tx.fifo");
        FileDescriptor rxFd = null, txFd = null;
        java.io.RandomAccessFile wav = null;
        try {
            File out = new File(dir, "call_rec.wav");
            out.delete();
            wav = new java.io.RandomAccessFile(out, "rw");
            wavHeader(wav, 0);
            them.startRecording();
            if (you != null) you.startRecording();
            int n = RATE / 50; // 20 ms
            short[] a = new short[n], b = new short[n];
            byte[] stereo = new byte[n * 4], mono = new byte[n * 2], mono2 = new byte[n * 2];
            Log.i(TAG, "recording the call (" + sCapture + (you != null ? " + uplink" : "") + ")");
            while (sRecording) {
                int ra = them.read(a, 0, n);
                if (ra <= 0) continue;
                int rb = you != null ? you.read(b, 0, ra) : 0;
                for (int i = rb < 0 ? 0 : rb; i < ra; i++) b[i] = 0;
                for (int i = 0; i < ra; i++) {
                    stereo[4 * i] = (byte) a[i];
                    stereo[4 * i + 1] = (byte) (a[i] >> 8);
                    stereo[4 * i + 2] = (byte) b[i];
                    stereo[4 * i + 3] = (byte) (b[i] >> 8);
                    mono[2 * i] = (byte) a[i];
                    mono[2 * i + 1] = (byte) (a[i] >> 8);
                    mono2[2 * i] = (byte) b[i];
                    mono2[2 * i + 1] = (byte) (b[i] >> 8);
                }
                wav.write(stereo, 0, ra * 4);
                sRecordedFrames += ra;
                // the transcript's pipes (only while the shell reads them)
                if (rxFd == null) rxFd = openFifo(rx);
                if (txFd == null && you != null) txFd = openFifo(tx);
                try { if (rxFd != null) Os.write(rxFd, mono, 0, ra * 2); } catch (ErrnoException e) { if (e.errno == OsConstants.EPIPE) { try { Os.close(rxFd); } catch (Exception ignored) {} rxFd = null; } }
                try { if (txFd != null) Os.write(txFd, mono2, 0, ra * 2); } catch (ErrnoException e) { if (e.errno == OsConstants.EPIPE) { try { Os.close(txFd); } catch (Exception ignored) {} txFd = null; } }
            }
            wavHeader(wav, sRecordedFrames);
        } catch (Throwable t) {
            Log.w(TAG, "record: " + t);
        } finally {
            for (AudioRecord r : new AudioRecord[] {them, you}) {
                if (r == null) continue;
                try { r.stop(); } catch (Throwable ignored) {}
                r.release();
            }
            try { if (wav != null) wav.close(); } catch (Exception ignored) {}
            for (FileDescriptor fd : new FileDescriptor[] {rxFd, txFd}) {
                if (fd != null) try { Os.close(fd); } catch (Exception ignored) {}
            }
            sRecording = false;
            Log.i(TAG, "call recording stopped");
        }
    }

    private static void stopListening() throws InterruptedException {
        sListening = false;
        Thread t = sListen;
        sListen = null;
        if (t != null) t.join(1000);
    }

    private static void stopSaying() throws InterruptedException {
        Thread t = sSay;
        sSay = null;
        if (t != null) {
            t.interrupt();
            t.join(1000);
        }
    }

    private static void listen(AudioRecord rec, File fifo) {
        FileDescriptor fd = null;
        try {
            rec.startRecording();
            byte[] buf = new byte[RATE * 2 / 50]; // 20 ms
            Log.i(TAG, "screening: listening (" + sCapture + ")");
            while (sListening) {
                int n = rec.read(buf, 0, buf.length);
                if (n <= 0) continue;
                if (fd == null) {
                    try {
                        // non-blocking: until the shell reads, the sound is dropped
                        fd = Os.open(fifo.getPath(), OsConstants.O_WRONLY | OsConstants.O_NONBLOCK, 0);
                    } catch (ErrnoException e) {
                        continue; // ENXIO: no reader yet
                    }
                }
                try {
                    Os.write(fd, buf, 0, n);
                } catch (ErrnoException e) {
                    if (e.errno == OsConstants.EPIPE) {
                        try { Os.close(fd); } catch (Exception ignored) {}
                        fd = null;
                    }
                    // EAGAIN: the reader is behind; drop
                }
            }
        } catch (Throwable t) {
            Log.w(TAG, "listen: " + t);
        } finally {
            try { rec.stop(); } catch (Throwable ignored) {}
            rec.release();
            if (fd != null) {
                try { Os.close(fd); } catch (Exception ignored) {}
            }
            sListening = false;
            Log.i(TAG, "screening: stopped listening");
        }
    }

    private static void say(AudioTrack t, File f) {
        try (FileInputStream in = new FileInputStream(f)) {
            t.play();
            byte[] buf = new byte[RATE * 2 / 10];
            int n;
            while (!Thread.currentThread().isInterrupted() && (n = in.read(buf)) > 0) {
                int off = 0;
                while (off < n && !Thread.currentThread().isInterrupted()) {
                    int w = t.write(buf, off, n - off);
                    if (w < 0) return;
                    off += w;
                }
            }
            // let the end play out
            if (!Thread.currentThread().isInterrupted()) Thread.sleep(300);
        } catch (InterruptedException ignored) {
        } catch (Throwable e) {
            Log.w(TAG, "say: " + e);
        } finally {
            try { t.stop(); } catch (Throwable ignored) {}
            t.release();
        }
    }
}
