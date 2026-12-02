package com.example.compositorapp;

import android.content.Context;
import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioTrack;
import android.system.Os;
import android.util.Log;

import java.io.File;
import java.io.FileInputStream;

/**
 * Linux audio → Android speaker/headphones.
 *
 * PulseAudio in the chroot (started by phone-shell) has a pipe sink writing raw PCM
 * (s16le, 48 kHz, stereo) into a FIFO in our cache dir (/androidcache/audio.fifo in the chroot).
 * This thread reads it and plays it through an AudioTrack on the media stream, so Android's
 * media volume, the volume keys, Bluetooth and headphones routing all apply.
 */
public final class AudioBridge {
    private static final String TAG = "EnzAudio";
    private static final int RATE = 48000;
    /** F_SETPIPE_SZ: keep the FIFO small, so audio lags video as little as possible */
    private static final int F_SETPIPE_SZ = 1031;
    private static volatile boolean started;
    private static volatile long lastDataMs;

    private AudioBridge() {}

    public static void start(Context ctx) {
        if (started) return;
        started = true;
        final File fifo = new File(EnzShared.dir(ctx), "audio.fifo");
        Thread t = new Thread(() -> run(fifo), "enz-audio");
        t.setDaemon(true);
        t.setPriority(Thread.MAX_PRIORITY);
        t.start();
    }

    private static AudioTrack buildTrack() {
        int min = AudioTrack.getMinBufferSize(RATE, AudioFormat.CHANNEL_OUT_STEREO, AudioFormat.ENCODING_PCM_16BIT);
        return new AudioTrack.Builder()
                .setAudioAttributes(new AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
                        .build())
                .setAudioFormat(new AudioFormat.Builder()
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setSampleRate(RATE)
                        .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                        .build())
                .setBufferSizeInBytes(Math.max(min * 2, RATE * 4 / 10)) // ≥ 100 ms
                .setTransferMode(AudioTrack.MODE_STREAM)
                .build();
    }

    private static void run(File fifo) {
        try {
            // owner (this app) reads; PulseAudio writes as root: no one else may
            if (!fifo.exists()) {
                Os.mkfifo(fifo.getPath(), 0600);
            }
            Os.chmod(fifo.getPath(), 0600);
        } catch (Exception e) {
            Log.w(TAG, "audio fifo: " + e.getMessage());
            return;
        }
        final AudioTrack track = buildTrack();
        // PulseAudio keeps the FIFO open while idle, so a read just blocks: pause the
        // track after a short silence so the audio path can sleep
        Thread watchdog = new Thread(() -> {
            while (true) {
                try { Thread.sleep(500); } catch (InterruptedException ignored) {}
                if (track.getPlayState() == AudioTrack.PLAYSTATE_PLAYING
                        && System.currentTimeMillis() - lastDataMs > 1500) {
                    track.pause();
                    track.flush();
                }
            }
        }, "enz-audio-idle");
        watchdog.setDaemon(true);
        watchdog.start();

        byte[] buf = new byte[RATE * 4 / 50]; // 20 ms
        while (true) {
            try (FileInputStream in = new FileInputStream(fifo)) { // blocks until a writer opens it
                try { Os.fcntlInt(in.getFD(), F_SETPIPE_SZ, 16384); } catch (Exception ignored) {}
                Log.i(TAG, "audio stream connected");
                int n;
                while ((n = in.read(buf)) > 0) {
                    lastDataMs = System.currentTimeMillis();
                    if (track.getPlayState() != AudioTrack.PLAYSTATE_PLAYING) {
                        track.play();
                    }
                    track.write(buf, 0, n);
                }
            } catch (Exception e) {
                Log.w(TAG, "audio stream: " + e.getMessage());
            }
            track.pause();
            track.flush();
            try { Thread.sleep(500); } catch (InterruptedException ignored) {}
        }
    }
}
