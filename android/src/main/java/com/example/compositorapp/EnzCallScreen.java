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
