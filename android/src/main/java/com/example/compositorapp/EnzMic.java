package com.example.compositorapp;

import android.Manifest;
import android.content.Context;
import android.content.pm.PackageManager;
import android.media.AudioFormat;
import android.media.AudioRecord;
import android.media.AudioManager;
import android.media.MediaRecorder;
import android.media.audiofx.AcousticEchoCanceler;
import android.media.audiofx.AutomaticGainControl;
import android.media.audiofx.NoiseSuppressor;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.File;
import java.io.FileDescriptor;
import java.util.ArrayList;
import java.util.List;

/**
 * Android microphone → Linux. PulseAudio in the chroot has three microphone sources, each a
 * pipe source on a FIFO in our cache dir (s16le 48 kHz mono):
 *   mic.fifo        "Microphone"                 Android's normal processing (MIC)
 *   mic_voice.fifo  "Microphone (calls)"          echo cancelling, noise suppression, auto gain
 *   mic_raw.fifo    "Microphone (unprocessed)"    no processing (music, measuring)
 * One microphone runs at a time, only while enzim-phoned says an allowed app records
 * (`mic.start {mode, targets}` / `mic.stop`); its sound goes to every target being recorded.
 */
final class EnzMic {
    private static final String TAG = "EnzMic";
    static final int RATE = 48000;
    private static final int F_SETPIPE_SZ = 1031;

    private static volatile boolean sRunning;
    private static Thread sThread;
    private static String sMode = "";
    /** FIFOs being written (the sources someone records from) */
    private static volatile List<String> sTargets = new ArrayList<>();
    private static String sEffects = "";

    private EnzMic() {}

    private static boolean ready(Context c, String target) {
        File f = new File(EnzShared.dir(c), target + ".fifo");
        return f.exists() && f.canWrite();
    }

    static synchronized JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        switch (what) {
            case "start": {
                if (c.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
                    return EnzServices.fail("microphone permission not granted");
                }
                String mode = r.optString("mode", "default");
                List<String> targets = new ArrayList<>();
                JSONArray t = r.optJSONArray("targets");
                if (t != null) for (int i = 0; i < t.length(); i++) {
                    String name = t.optString(i);
                    if (name.matches("mic(_voice|_raw)?") && ready(c, name)) targets.add(name);
                }
                if (targets.isEmpty()) return EnzServices.fail("the sound system's microphone input isn't set up");
                sTargets = targets;
                if (sRunning && mode.equals(sMode)) return started();
                stopNow();
                sMode = mode;
                sRunning = true;
                EnzCaptureService.use(c, "mic", true);
                final Context ctx = c.getApplicationContext();
                sThread = new Thread(() -> run(ctx, mode), "enz-mic");
                sThread.setPriority(Thread.MAX_PRIORITY);
                sThread.start();
                return started();
            }
            case "stop": {
                stopNow();
                EnzCaptureService.use(c, "mic", false);
                return EnzServices.ok();
            }
            case "caps": {
                JSONObject o = EnzServices.ok();
                o.put("echo_cancel", AcousticEchoCanceler.isAvailable());
                o.put("noise_suppression", NoiseSuppressor.isAvailable());
                o.put("auto_gain", AutomaticGainControl.isAvailable());
                AudioManager am = c.getSystemService(AudioManager.class);
                o.put("unprocessed", am != null
                        && "true".equals(am.getProperty(AudioManager.PROPERTY_SUPPORT_AUDIO_SOURCE_UNPROCESSED)));
                return o;
            }
            default:
                return EnzServices.fail("unknown mic op " + what);
        }
    }

    private static JSONObject started() throws Exception {
        JSONObject o = EnzServices.ok();
        o.put("mode", sMode);
        o.put("effects", sEffects);
        return o;
    }

    private static void stopNow() throws InterruptedException {
        sRunning = false;
        Thread t = sThread;
        sThread = null;
        if (t != null) t.join(1000);
    }

    private static int source(Context c, String mode) {
        switch (mode) {
            case "voice":
                return MediaRecorder.AudioSource.VOICE_COMMUNICATION;
            case "raw": {
                AudioManager am = c.getSystemService(AudioManager.class);
                boolean unprocessed = am != null
                        && "true".equals(am.getProperty(AudioManager.PROPERTY_SUPPORT_AUDIO_SOURCE_UNPROCESSED));
                return unprocessed ? MediaRecorder.AudioSource.UNPROCESSED : MediaRecorder.AudioSource.VOICE_RECOGNITION;
            }
            default:
                return MediaRecorder.AudioSource.MIC;
        }
    }

    /** Throw away sound still in a pipe: the next recording (maybe another app's) must not
     *  start with the end of this one */
    private static void drain(File fifo) {
        FileDescriptor rd = null;
        try {
            rd = Os.open(fifo.getPath(), OsConstants.O_RDONLY | OsConstants.O_NONBLOCK, 0);
            byte[] junk = new byte[16384];
            for (int i = 0; i < 64; i++) {
                if (Os.read(rd, junk, 0, junk.length) <= 0) break;
            }
        } catch (ErrnoException e) {
            // EAGAIN: empty
        } catch (Exception e) {
            Log.w(TAG, "drain: " + e);
        } finally {
            if (rd != null) {
                try {
                    Os.close(rd);
                } catch (Exception ignored) {
                }
            }
        }
    }

    @SuppressWarnings("MissingPermission")
    private static void run(Context c, String mode) {
        String[] names = {"mic", "mic_voice", "mic_raw"};
        FileDescriptor[] fds = new FileDescriptor[names.length];
        AudioRecord rec = null;
        List<Object> effects = new ArrayList<>();
        try {
            for (int i = 0; i < names.length; i++) {
                File f = new File(EnzShared.dir(c), names[i] + ".fifo");
                if (!f.exists()) continue;
                try {
                    // non-blocking: a source nobody records from (idle) just drops the sound
                    fds[i] = Os.open(f.getPath(), OsConstants.O_WRONLY | OsConstants.O_NONBLOCK, 0);
                    try { Os.fcntlInt(fds[i], F_SETPIPE_SZ, 16384); } catch (Exception ignored) {}
                } catch (ErrnoException e) {
                    fds[i] = null; // no PulseAudio reading it
                }
            }
            int min = AudioRecord.getMinBufferSize(RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT);
            rec = new AudioRecord(source(c, mode), RATE, AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT, Math.max(min, RATE * 2 / 5));
            if (rec.getState() != AudioRecord.STATE_INITIALIZED) {
                Log.w(TAG, "microphone unavailable");
                return;
            }
            StringBuilder fx = new StringBuilder();
            if (mode.equals("voice")) {
                int session = rec.getAudioSessionId();
                if (AcousticEchoCanceler.isAvailable()) {
                    AcousticEchoCanceler a = AcousticEchoCanceler.create(session);
                    if (a != null) { a.setEnabled(true); effects.add(a); fx.append("echo_cancel "); }
                }
                if (NoiseSuppressor.isAvailable()) {
                    NoiseSuppressor n = NoiseSuppressor.create(session);
                    if (n != null) { n.setEnabled(true); effects.add(n); fx.append("noise_suppression "); }
                }
                if (AutomaticGainControl.isAvailable()) {
                    AutomaticGainControl g = AutomaticGainControl.create(session);
                    if (g != null) { g.setEnabled(true); effects.add(g); fx.append("auto_gain"); }
                }
            }
            sEffects = fx.toString().trim();
            rec.startRecording();
            Log.i(TAG, "microphone on (" + mode + (sEffects.isEmpty() ? "" : ": " + sEffects) + ")");
            byte[] buf = new byte[RATE * 2 / 100]; // 10 ms
            while (sRunning) {
                int n = rec.read(buf, 0, buf.length);
                if (n <= 0) continue;
                List<String> targets = sTargets;
                for (int i = 0; i < names.length; i++) {
                    if (fds[i] == null || !targets.contains(names[i])) continue;
                    try {
                        Os.write(fds[i], buf, 0, n);
                    } catch (ErrnoException e) {
                        if (e.errno != OsConstants.EAGAIN) fds[i] = null;
                    }
                }
            }
        } catch (Exception e) {
            Log.w(TAG, "microphone: " + e);
        } finally {
            for (Object e : effects) {
                try {
                    ((android.media.audiofx.AudioEffect) e).release();
                } catch (Exception ignored) {
                }
            }
            if (rec != null) {
                try {
                    rec.stop();
                } catch (Exception ignored) {
                }
                rec.release();
            }
            for (int i = 0; i < names.length; i++) {
                if (fds[i] != null) {
                    try {
                        Os.close(fds[i]);
                    } catch (Exception ignored) {
                    }
                }
                drain(new File(EnzShared.dir(c), names[i] + ".fifo"));
            }
            sRunning = false;
            Log.i(TAG, "microphone off");
        }
    }
}
