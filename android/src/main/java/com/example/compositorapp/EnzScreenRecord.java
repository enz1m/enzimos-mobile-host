package com.example.compositorapp;

import android.annotation.SuppressLint;
import android.hardware.display.VirtualDisplay;
import android.media.AudioFormat;
import android.media.AudioRecord;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.media.MediaFormat;
import android.media.MediaMuxer;
import android.os.Looper;

import java.io.File;
import java.io.FileOutputStream;
import java.nio.ByteBuffer;
import java.util.ArrayList;

/**
 * Screen recording: a helper started as root through `app_process` (enzui-screenrecord, in the
 * Linux system). The whole screen is mirrored onto a virtual display whose surface is the hardware
 * H.264 encoder's input: frames go from the GPU to the encoder without a copy. Sound (optional)
 * comes from the microphone or from what the phone plays, AAC; MediaMuxer writes the MP4.
 *
 *   EnzScreenRecord <output.mp4> <state file> <stop file> <audio: none|mic|device> [max side px]
 *
 * Recording stops when the stop file appears (or the process is told to stop: SIGTERM ends the
 * file properly too). The state file says what it's doing (JSON, one line): {"state":"recording",
 * "started":ms,"w":…,"h":…} then {"state":"done","path":…,"ms":…} or {"state":"failed","error":…}.
 * Windows Android marks secure (banking apps, DRM video) record black, as on Android.
 */
@SuppressLint({"PrivateApi", "WrongConstant"})
public final class EnzScreenRecord {
    // DisplayManager.VIRTUAL_DISPLAY_FLAG_* (some hidden)
    static final int FLAG_PUBLIC = 1;
    static final int FLAG_AUTO_MIRROR = 1 << 4;
    static final int FLAG_TRUSTED = 1 << 10;
    static final int FLAG_ALWAYS_UNLOCKED = 1 << 12;

    static volatile boolean stop = false;
    /** counted down when the file is finished: a SIGTERM waits for it (the shutdown hook) */
    static final java.util.concurrent.CountDownLatch finished = new java.util.concurrent.CountDownLatch(1);

    static void state(String path, String json) {
        try {
            File tmp = new File(path + ".tmp");
            try (FileOutputStream o = new FileOutputStream(tmp)) { o.write((json + "\n").getBytes("UTF-8")); }
            tmp.setReadable(true, false);
            tmp.renameTo(new File(path));
        } catch (Exception ignored) { }
    }

    static String esc(String s) {
        return s.replace("\\", "\\\\").replace("\"", "\\\"").replace("\n", " ");
    }

    /** The encoder's largest supported size at the screen's aspect ratio, at most maxSide */
    static int[] fit(int w, int h, int maxSide) {
        MediaCodecInfo.VideoCapabilities caps = null;
        for (MediaCodecInfo info : new MediaCodecList(MediaCodecList.REGULAR_CODECS).getCodecInfos()) {
            if (!info.isEncoder()) continue;
            for (String t : info.getSupportedTypes()) {
                if (t.equalsIgnoreCase(MediaFormat.MIMETYPE_VIDEO_AVC)) {
                    caps = info.getCapabilitiesForType(t).getVideoCapabilities();
                    break;
                }
            }
            if (caps != null) break;
        }
        double scale = Math.min(1.0, (double) maxSide / Math.max(w, h));
        for (int i = 0; i < 40; i++) {
            int fw = ((int) Math.round(w * scale)) & ~15;
            int fh = ((int) Math.round(h * scale)) & ~15;
            if (fw >= 16 && fh >= 16 && (caps == null || caps.isSizeSupported(fw, fh))) return new int[] {fw, fh};
            scale *= 0.92;
        }
        return new int[] {720 & ~15, (int) (720.0 * h / w) & ~15};
    }

    public static void main(String[] args) {
        if (args.length < 4) {
            System.err.println("usage: EnzScreenRecord <out.mp4> <state> <stop> <none|mic|device> [max side]");
            System.exit(2);
        }
        String out = args[0], stateFile = args[1], stopFile = args[2], audio = args[3];
        int maxSide = args.length > 4 ? Integer.parseInt(args[4]) : 2400;
        new File(stopFile).delete();
        Runtime.getRuntime().addShutdownHook(new Thread(() -> {
            stop = true;
            try { finished.await(5, java.util.concurrent.TimeUnit.SECONDS); } catch (InterruptedException ignored) { }
        }));
        int code = 0;
        try {
            run(out, stateFile, stopFile, audio, maxSide);
        } catch (Throwable t) {
            state(stateFile, "{\"state\":\"failed\",\"error\":\"" + esc(String.valueOf(t)) + "\"}");
            t.printStackTrace();
            code = 1;
        }
        finished.countDown();
        System.exit(code);
    }

    static void run(String out, String stateFile, String stopFile, String audio, int maxSide) throws Exception {
        if (Looper.myLooper() == null) Looper.prepare();
        // the screen: the default display's real size and density
        Class<?> g = Class.forName("android.hardware.display.DisplayManagerGlobal");
        Object global = g.getMethod("getInstance").invoke(null);
        Object info = g.getMethod("getDisplayInfo", int.class).invoke(global, 0);
        int sw = info.getClass().getField("logicalWidth").getInt(info);
        int sh = info.getClass().getField("logicalHeight").getInt(info);
        int dpi = info.getClass().getField("logicalDensityDpi").getInt(info);
        int[] size = fit(sw, sh, maxSide);
        int w = size[0], h = size[1];

        // video: the encoder's input surface, which the mirroring display renders into
        MediaFormat vf = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h);
        vf.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
        vf.setInteger(MediaFormat.KEY_BIT_RATE, Math.max(4_000_000, w * h * 6));
        vf.setInteger(MediaFormat.KEY_FRAME_RATE, 60);
        vf.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2);
        // a still screen still makes frames now and then (a player can seek)
        vf.setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 100_000);
        MediaCodec video = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC);
        video.configure(vf, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
        android.view.Surface surface = video.createInputSurface();

        // sound
        AudioRecord rec = null;
        MediaCodec aac = null;
        final int rate = 44100;
        if (!audio.equals("none")) {
            int source = audio.equals("device") ? 8 /* MediaRecorder.AudioSource.REMOTE_SUBMIX */
                    : 1 /* MediaRecorder.AudioSource.MIC */;
            int ch = AudioFormat.CHANNEL_IN_STEREO;
            int min = AudioRecord.getMinBufferSize(rate, ch, AudioFormat.ENCODING_PCM_16BIT);
            rec = new AudioRecord(source, rate, ch, AudioFormat.ENCODING_PCM_16BIT, Math.max(min, 16384) * 2);
            if (rec.getState() != AudioRecord.STATE_INITIALIZED) {
                rec.release();
                rec = null;
            } else {
                MediaFormat af = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, rate, 2);
                af.setInteger(MediaFormat.KEY_AAC_PROFILE, MediaCodecInfo.CodecProfileLevel.AACObjectLC);
                af.setInteger(MediaFormat.KEY_BIT_RATE, 160_000);
                af.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 16384);
                aac = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_AAC);
                aac.configure(af, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
            }
        }

        new File(out).getParentFile().mkdirs();
        File part = new File(out + ".part");
        MediaMuxer muxer = new MediaMuxer(part.getPath(), MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4);

        video.start();
        int flags = FLAG_PUBLIC | FLAG_AUTO_MIRROR | FLAG_TRUSTED | FLAG_ALWAYS_UNLOCKED;
        android.hardware.display.VirtualDisplayConfig config =
                new android.hardware.display.VirtualDisplayConfig.Builder("enzUI screen recording", w, h, dpi)
                        .setFlags(flags)
                        .setSurface(surface)
                        .build();
        java.lang.reflect.Method m = g.getMethod("createVirtualDisplay", android.content.Context.class,
                android.media.projection.MediaProjection.class,
                android.hardware.display.VirtualDisplayConfig.class,
                VirtualDisplay.Callback.class, java.util.concurrent.Executor.class);
        VirtualDisplay vd = (VirtualDisplay) m.invoke(global, new VdHelper.FakeContext(), null, config, null, null);

        final long t0 = System.nanoTime() / 1000;
        if (aac != null) { aac.start(); rec.startRecording(); }
        state(stateFile, "{\"state\":\"recording\",\"started\":" + System.currentTimeMillis()
                + ",\"w\":" + w + ",\"h\":" + h + ",\"audio\":\"" + (aac != null ? audio : "none") + "\"}");

        // the muxer starts once every track's format is known; samples before that wait
        final int[] track = {-1, -1};
        final boolean[] started = {false};
        final ArrayList<Object[]> pending = new ArrayList<>();
        final Object lock = new Object();
        final boolean withAudio = aac != null;

        final MediaCodec aacF = aac;
        final AudioRecord recF = rec;
        Thread audioThread = null;
        if (withAudio) {
            audioThread = new Thread(() -> {
                byte[] buf = new byte[8192];
                MediaCodec.BufferInfo bi = new MediaCodec.BufferInfo();
                boolean eos = false;
                long frames = 0;
                while (true) {
                    if (!eos) {
                        int in = aacF.dequeueInputBuffer(10_000);
                        if (in >= 0) {
                            ByteBuffer ib = aacF.getInputBuffer(in);
                            int n = recF.read(buf, 0, Math.min(buf.length, ib.remaining()));
                            long pts = t0 + frames * 1_000_000L / rate;
                            if (n > 0) frames += n / 4;
                            if (stop) {
                                aacF.queueInputBuffer(in, 0, 0, pts, MediaCodec.BUFFER_FLAG_END_OF_STREAM);
                                eos = true;
                            } else {
                                ib.put(buf, 0, Math.max(n, 0));
                                aacF.queueInputBuffer(in, 0, Math.max(n, 0), pts, 0);
                            }
                        }
                    }
                    int o = aacF.dequeueOutputBuffer(bi, 10_000);
                    if (o == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                        synchronized (lock) { track[1] = muxer.addTrack(aacF.getOutputFormat()); maybeStart(muxer, track, started, pending, true, lock); }
                    } else if (o >= 0) {
                        write(muxer, aacF, o, bi, 1, track, started, pending, lock);
                        if ((bi.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) break;
                    }
                }
            }, "enz-record-audio");
            audioThread.start();
        }

        MediaCodec.BufferInfo bi = new MediaCodec.BufferInfo();
        boolean eosSent = false;
        while (true) {
            if (!eosSent && (stop || new File(stopFile).exists())) {
                stop = true;
                video.signalEndOfInputStream();
                eosSent = true;
            }
            int o = video.dequeueOutputBuffer(bi, 50_000);
            if (o == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                synchronized (lock) { track[0] = muxer.addTrack(video.getOutputFormat()); maybeStart(muxer, track, started, pending, withAudio, lock); }
            } else if (o >= 0) {
                write(muxer, video, o, bi, 0, track, started, pending, lock);
                if ((bi.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) break;
            }
        }
        vd.release();
        if (audioThread != null) audioThread.join(5000);
        long ms = (System.nanoTime() / 1000 - t0) / 1000;
        video.stop(); video.release();
        if (aac != null) { rec.stop(); rec.release(); aac.stop(); aac.release(); }
        synchronized (lock) {
            if (started[0]) muxer.stop();
            muxer.release();
        }
        new File(stopFile).delete();
        if (!started[0] || !part.renameTo(new File(out))) {
            part.delete();
            state(stateFile, "{\"state\":\"failed\",\"error\":\"nothing was recorded\"}");
            return;
        }
        state(stateFile, "{\"state\":\"done\",\"path\":\"" + esc(out) + "\",\"ms\":" + ms + "}");
    }

    static void maybeStart(MediaMuxer muxer, int[] track, boolean[] started, ArrayList<Object[]> pending,
                           boolean withAudio, Object lock) {
        if (started[0] || track[0] < 0 || (withAudio && track[1] < 0)) return;
        muxer.start();
        started[0] = true;
        for (Object[] p : pending) {
            muxer.writeSampleData(track[(Integer) p[0]], (ByteBuffer) p[1], (MediaCodec.BufferInfo) p[2]);
        }
        pending.clear();
    }

    static void write(MediaMuxer muxer, MediaCodec codec, int index, MediaCodec.BufferInfo bi, int which,
                      int[] track, boolean[] started, ArrayList<Object[]> pending, Object lock) {
        ByteBuffer buf = codec.getOutputBuffer(index);
        if ((bi.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) == 0 && bi.size > 0 && buf != null) {
            synchronized (lock) {
                if (started[0]) {
                    muxer.writeSampleData(track[which], buf, bi);
                } else {
                    // (kept until the muxer starts: a copy, the codec's buffer goes back)
                    ByteBuffer copy = ByteBuffer.allocateDirect(bi.size);
                    buf.position(bi.offset).limit(bi.offset + bi.size);
                    copy.put(buf).flip();
                    MediaCodec.BufferInfo c = new MediaCodec.BufferInfo();
                    c.set(0, bi.size, bi.presentationTimeUs, bi.flags);
                    pending.add(new Object[] {which, copy, c});
                }
            }
        }
        codec.releaseOutputBuffer(index, false);
    }
}
