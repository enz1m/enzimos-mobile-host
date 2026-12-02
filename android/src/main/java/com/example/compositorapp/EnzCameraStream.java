package com.example.compositorapp;

import android.Manifest;
import android.content.Context;
import android.content.pm.PackageManager;
import android.graphics.ImageFormat;
import android.graphics.Rect;
import android.graphics.YuvImage;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CameraMetadata;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.params.MeteringRectangle;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.media.Image;
import android.media.ImageReader;
import android.media.MediaRecorder;
import android.os.Build;
import android.util.Log;
import android.util.Range;
import android.util.Size;
import android.view.Surface;

import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;

/**
 * The camera for Linux apps' live video and recordings (org.enzim.Phone1.Camera). One camera
 * session with up to two outputs: the live stream (frames to the compositor over JNI,
 * {@link #onFrame}, which writes them to the app's socket and drops what the app can't keep up
 * with) and a recording (MediaRecorder: hardware H.264 + AAC in an MP4). An app can watch the
 * stream while recording. The camera is open only while one of them is on.
 *
 *   camera.stream_start {id, width, height, fps, format: "i420" | "jpeg"} → {width, height, format, fps}
 *   camera.stream_stop
 *   camera.record_start {id, width, height, fps, audio} → {file, width, height}
 *   camera.record_stop → {file, duration_ms}
 */
final class EnzCameraStream {
    private static final String TAG = "EnzCameraStream";

    private static Context sCtx;
    private static CameraDevice sDevice;
    private static String sDeviceId;
    private static CameraCaptureSession sSession;
    private static Range<Integer> sRange;

    /** What the session's repeating request goes to */
    private static List<Surface> sOuts = new ArrayList<>();

    // controls (while the camera is on; reset when it closes)
    private static float sZoom = 1f;
    private static boolean sTorch;
    /** Focus / metering point in frame coordinates 0..1, or null: continuous autofocus */
    private static float[] sFocus;
    private static int sEvSteps;

    // live stream
    private static ImageReader sReader;
    private static ByteBuffer sOut;
    private static boolean sJpeg;
    private static long sMinFrameNs;
    private static long sLastFrameNs;
    /** Every 5 s while streaming: frames from the camera / frames passed on, ms per frame */
    private static int sIn, sOut2;
    private static long sStatAt, sWorkNs;

    // recording
    private static MediaRecorder sRecorder;
    private static File sRecFile;
    private static long sRecStart;

    /** A frame (I420 or JPEG bytes, `len` long) for the app reading the stream */
    private static native void onFrame(ByteBuffer frame, int len, long timestampUs);

    private EnzCameraStream() {}

    static synchronized JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        sCtx = c;
        switch (what) {
            case "stream_start":
                return streamStart(c, r);
            case "stream_stop":
                streamStop();
                return EnzServices.ok();
            case "record_start":
                return recordStart(c, r);
            case "record_stop":
                return recordStop();
            case "controls":
                return controls(c);
            case "set":
                return set(c, r);
            default:
                return EnzServices.fail("unknown camera op " + what);
        }
    }

    /** Called when a stream client goes away (compositor) */
    static synchronized void stop() {
        streamStop();
    }

    private static String pickId(CameraManager cm, String id) throws Exception {
        if (!id.isEmpty()) return id;
        for (String i : cm.getCameraIdList()) {
            Integer f = cm.getCameraCharacteristics(i).get(CameraCharacteristics.LENS_FACING);
            if (f != null && f == CameraMetadata.LENS_FACING_BACK) return i;
        }
        String[] all = cm.getCameraIdList();
        return all.length > 0 ? all[0] : null;
    }

    // ── the session ──

    @SuppressWarnings("MissingPermission")
    private static String openDevice(CameraManager cm, String id) throws Exception {
        if (sDevice != null) {
            return id.equals(sDeviceId) ? null : "the camera is in use (camera " + sDeviceId + ")";
        }
        final CountDownLatch opened = new CountDownLatch(1);
        final AtomicReference<String> error = new AtomicReference<>();
        cm.openCamera(id, new CameraDevice.StateCallback() {
            @Override
            public void onOpened(CameraDevice d) {
                sDevice = d;
                sDeviceId = id;
                opened.countDown();
            }

            @Override
            public void onDisconnected(CameraDevice d) {
                Log.i(TAG, "camera taken away");
                d.close();
                synchronized (EnzCameraStream.class) {
                    if (sDevice == d) sDevice = null;
                }
                opened.countDown();
            }

            @Override
            public void onError(CameraDevice d, int e) {
                error.set(e == ERROR_CAMERA_IN_USE || e == ERROR_MAX_CAMERAS_IN_USE
                        ? "the camera is in use by another app" : "camera error " + e);
                d.close();
                synchronized (EnzCameraStream.class) {
                    if (sDevice == d) sDevice = null;
                }
                opened.countDown();
            }
        }, EnzServices.handler());
        if (!opened.await(8, TimeUnit.SECONDS)) return "the camera did not answer in time";
        if (sDevice == null) return error.get() == null ? "camera unavailable" : error.get();
        return null;
    }

    /** New capture session for the outputs now on (stream / recording); none: the camera closes */
    private static String reconfigure() throws Exception {
        if (sSession != null) {
            try {
                sSession.close();
            } catch (Exception ignored) {
            }
            sSession = null;
        }
        final List<Surface> outs = new ArrayList<>();
        if (sReader != null) outs.add(sReader.getSurface());
        if (sRecorder != null) outs.add(sRecorder.getSurface());
        if (outs.isEmpty() || sDevice == null) {
            if (sDevice != null) {
                sDevice.close();
                sDevice = null;
                sZoom = 1f;
                sTorch = false;
                sFocus = null;
                sEvSteps = 0;
                Log.i(TAG, "camera closed");
            }
            return null;
        }
        final CameraDevice d = sDevice;
        final CountDownLatch ready = new CountDownLatch(1);
        final AtomicReference<String> error = new AtomicReference<>();
        d.createCaptureSession(outs, new CameraCaptureSession.StateCallback() {
            @Override
            public void onConfigured(CameraCaptureSession s) {
                sSession = s;
                try {
                    sOuts = outs;
                    s.setRepeatingRequest(request(d).build(), null, EnzServices.handler());
                } catch (Exception e) {
                    error.set("start: " + e);
                }
                ready.countDown();
            }

            @Override
            public void onConfigureFailed(CameraCaptureSession s) {
                error.set("the camera can't do this size together with what is already running");
                ready.countDown();
            }
        }, EnzServices.handler());
        if (!ready.await(8, TimeUnit.SECONDS)) return "the camera did not answer in time";
        return error.get();
    }

    private static void capturing(boolean streamOrRecording) {
        if (sCtx == null) return;
        EnzCaptureService.use(sCtx, "camera", sReader != null);
        EnzCaptureService.use(sCtx, "recording", sRecorder != null);
    }

    // ── controls ──

    /** The repeating request: every output, with the current zoom / torch / focus / exposure */
    private static CaptureRequest.Builder request(CameraDevice d) throws Exception {
        CaptureRequest.Builder b = d.createCaptureRequest(CameraDevice.TEMPLATE_RECORD);
        for (Surface o : sOuts) b.addTarget(o);
        b.set(CaptureRequest.CONTROL_MODE, CameraMetadata.CONTROL_MODE_AUTO);
        if (sRange != null) b.set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, sRange);
        CameraCharacteristics ch = chars();
        Rect active = ch == null ? null : ch.get(CameraCharacteristics.SENSOR_INFO_ACTIVE_ARRAY_SIZE);
        if (sZoom != 1f) {
            if (Build.VERSION.SDK_INT >= 30) {
                b.set(CaptureRequest.CONTROL_ZOOM_RATIO, sZoom);
            } else if (active != null) {
                int w = (int) (active.width() / sZoom), h = (int) (active.height() / sZoom);
                int x = (active.width() - w) / 2, y = (active.height() - h) / 2;
                b.set(CaptureRequest.SCALER_CROP_REGION, new Rect(x, y, x + w, y + h));
            }
        }
        b.set(CaptureRequest.FLASH_MODE, sTorch ? CameraMetadata.FLASH_MODE_TORCH : CameraMetadata.FLASH_MODE_OFF);
        b.set(CaptureRequest.CONTROL_AE_EXPOSURE_COMPENSATION, sEvSteps);
        if (sFocus != null && active != null) {
            // the point, inside the zoomed view, as a metering square on the sensor
            float zx = 0.5f + (sFocus[0] - 0.5f) / Math.max(1f, sZoom);
            float zy = 0.5f + (sFocus[1] - 0.5f) / Math.max(1f, sZoom);
            int half = Math.min(active.width(), active.height()) / 16;
            int cx = (int) (zx * active.width()), cy = (int) (zy * active.height());
            MeteringRectangle m = new MeteringRectangle(
                    Math.max(0, cx - half), Math.max(0, cy - half), half * 2, half * 2, MeteringRectangle.METERING_WEIGHT_MAX - 1);
            b.set(CaptureRequest.CONTROL_AF_MODE, CameraMetadata.CONTROL_AF_MODE_AUTO);
            b.set(CaptureRequest.CONTROL_AF_REGIONS, new MeteringRectangle[]{m});
            b.set(CaptureRequest.CONTROL_AE_REGIONS, new MeteringRectangle[]{m});
        } else {
            b.set(CaptureRequest.CONTROL_AF_MODE, CameraMetadata.CONTROL_AF_MODE_CONTINUOUS_VIDEO);
        }
        return b;
    }

    private static CameraCharacteristics chars() {
        try {
            if (sCtx == null || sDeviceId == null) return null;
            return sCtx.getSystemService(CameraManager.class).getCameraCharacteristics(sDeviceId);
        } catch (Exception e) {
            return null;
        }
    }

    /** What this camera can do: zoom range, torch, focus, exposure steps */
    private static JSONObject controls(Context c) throws Exception {
        CameraManager cm = c.getSystemService(CameraManager.class);
        String id = sDevice != null ? sDeviceId : pickId(cm, "");
        if (id == null) return EnzServices.fail("no camera");
        CameraCharacteristics ch = cm.getCameraCharacteristics(id);
        float minZ = 1f, maxZ = 1f;
        if (Build.VERSION.SDK_INT >= 30) {
            Range<Float> zr = ch.get(CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE);
            if (zr != null) {
                minZ = zr.getLower();
                maxZ = zr.getUpper();
            }
        }
        if (maxZ <= 1f) {
            Float m = ch.get(CameraCharacteristics.SCALER_AVAILABLE_MAX_DIGITAL_ZOOM);
            if (m != null) maxZ = m;
        }
        Boolean flash = ch.get(CameraCharacteristics.FLASH_INFO_AVAILABLE);
        Integer afRegions = ch.get(CameraCharacteristics.CONTROL_MAX_REGIONS_AF);
        Range<Integer> ev = ch.get(CameraCharacteristics.CONTROL_AE_COMPENSATION_RANGE);
        android.util.Rational step = ch.get(CameraCharacteristics.CONTROL_AE_COMPENSATION_STEP);
        double st = step == null ? 0 : step.doubleValue();
        JSONObject o = EnzServices.ok();
        o.put("camera", id);
        o.put("on", sDevice != null);
        o.put("min_zoom", minZ);
        o.put("max_zoom", maxZ);
        o.put("torch", flash != null && flash);
        o.put("focus", afRegions != null && afRegions > 0);
        o.put("ev_min", ev == null ? 0 : ev.getLower() * st);
        o.put("ev_max", ev == null ? 0 : ev.getUpper() * st);
        o.put("ev_step", st);
        o.put("zoom", sZoom);
        o.put("torch_on", sTorch);
        return o;
    }

    /** Change zoom / torch / focus / exposure of the running camera */
    private static JSONObject set(Context c, JSONObject r) throws Exception {
        if (sDevice == null || sSession == null) return EnzServices.fail("the camera isn't on (open a stream or start recording)");
        CameraCharacteristics ch = chars();
        if (ch == null) return EnzServices.fail("camera unavailable");
        boolean trigger = false;
        if (r.has("zoom")) {
            float z = (float) r.getDouble("zoom");
            float min = 1f, max = 1f;
            if (Build.VERSION.SDK_INT >= 30) {
                Range<Float> zr = ch.get(CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE);
                if (zr != null) {
                    min = zr.getLower();
                    max = zr.getUpper();
                }
            } else {
                Float m = ch.get(CameraCharacteristics.SCALER_AVAILABLE_MAX_DIGITAL_ZOOM);
                if (m != null) max = m;
            }
            sZoom = Math.max(min, Math.min(max, z));
        }
        if (r.has("torch")) {
            Boolean flash = ch.get(CameraCharacteristics.FLASH_INFO_AVAILABLE);
            if (r.getBoolean("torch") && (flash == null || !flash)) return EnzServices.fail("this camera has no torch");
            sTorch = r.getBoolean("torch");
        }
        if (r.has("focus_x")) {
            double x = r.getDouble("focus_x"), y = r.optDouble("focus_y", 0.5);
            if (x < 0 || y < 0) {
                sFocus = null;
            } else {
                sFocus = new float[]{(float) Math.min(1, x), (float) Math.min(1, y)};
                trigger = true;
            }
        }
        if (r.has("ev")) {
            Range<Integer> ev = ch.get(CameraCharacteristics.CONTROL_AE_COMPENSATION_RANGE);
            android.util.Rational step = ch.get(CameraCharacteristics.CONTROL_AE_COMPENSATION_STEP);
            if (ev != null && step != null && step.doubleValue() > 0) {
                int steps = (int) Math.round(r.getDouble("ev") / step.doubleValue());
                sEvSteps = Math.max(ev.getLower(), Math.min(ev.getUpper(), steps));
            }
        }
        CaptureRequest.Builder b = request(sDevice);
        // the first frame with the new settings says what the camera actually does
        final CountDownLatch seen = new CountDownLatch(1);
        final AtomicReference<android.hardware.camera2.TotalCaptureResult> result = new AtomicReference<>();
        sSession.setRepeatingRequest(b.build(), new CameraCaptureSession.CaptureCallback() {
            @Override
            public void onCaptureCompleted(CameraCaptureSession ss, CaptureRequest rq, android.hardware.camera2.TotalCaptureResult tr) {
                if (result.compareAndSet(null, tr)) seen.countDown();
            }
        }, EnzServices.handler());
        if (trigger) {
            // focus there now (one AF trigger), then it holds
            b.set(CaptureRequest.CONTROL_AF_TRIGGER, CameraMetadata.CONTROL_AF_TRIGGER_START);
            sSession.capture(b.build(), null, EnzServices.handler());
        }
        JSONObject o = EnzServices.ok();
        if (seen.await(1500, TimeUnit.MILLISECONDS)) {
            android.hardware.camera2.TotalCaptureResult tr = result.get();
            Integer fs = tr.get(android.hardware.camera2.CaptureResult.FLASH_STATE);
            o.put("flash_state", fs == null ? -1 : fs); // 3 = fired (torch on)
            Integer evr = tr.get(android.hardware.camera2.CaptureResult.CONTROL_AE_EXPOSURE_COMPENSATION);
            o.put("ev_steps_applied", evr == null ? 0 : evr);
            if (Build.VERSION.SDK_INT >= 30) {
                Float zr = tr.get(android.hardware.camera2.CaptureResult.CONTROL_ZOOM_RATIO);
                o.put("zoom_applied", zr == null ? -1 : zr);
            }
        }
        o.put("zoom", sZoom);
        o.put("torch", sTorch);
        o.put("ev", sEvSteps * (ch.get(CameraCharacteristics.CONTROL_AE_COMPENSATION_STEP) == null ? 0
                : ch.get(CameraCharacteristics.CONTROL_AE_COMPENSATION_STEP).doubleValue()));
        return o;
    }

    // ── live stream ──

    private static JSONObject streamStart(Context c, JSONObject r) throws Exception {
        if (c.checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            return EnzServices.fail("camera permission not granted");
        }
        if (sReader != null) return EnzServices.fail("the camera is streaming to another app");
        CameraManager cm = c.getSystemService(CameraManager.class);
        String id = pickId(cm, r.optString("id"));
        if (id == null) return EnzServices.fail("no camera");
        CameraCharacteristics ch = cm.getCameraCharacteristics(id);
        Size size = nearest(ch, Math.max(160, r.optInt("width", 640)), Math.max(120, r.optInt("height", 480)), ImageFormat.YUV_420_888);
        if (size == null) return EnzServices.fail("camera has no video output");
        int fps = Math.max(1, Math.min(30, r.optInt("fps", 15)));
        String err = openDevice(cm, id);
        if (err != null) return EnzServices.fail(err);
        sJpeg = "jpeg".equals(r.optString("format"));
        sMinFrameNs = 1_000_000_000L / fps - 2_000_000L;
        sLastFrameNs = 0;
        sStatAt = 0;
        sIn = 0;
        sOut2 = 0;
        sWorkNs = 0;
        int w = size.getWidth(), h = size.getHeight();
        sOut = ByteBuffer.allocateDirect(w * h * 3 / 2);
        sReader = ImageReader.newInstance(w, h, ImageFormat.YUV_420_888, 3);
        sReader.setOnImageAvailableListener(EnzCameraStream::onImage, EnzServices.handler());
        if (sRecorder == null) sRange = pickRange(ch, fps);
        err = reconfigure();
        if (err != null) {
            streamStop();
            return EnzServices.fail(err);
        }
        capturing(true);
        Log.i(TAG, "fps range " + sRange + "; streaming " + w + "x" + h + " @" + fps + " " + (sJpeg ? "jpeg" : "i420") + " from camera " + id);
        JSONObject o = EnzServices.ok();
        o.put("width", w);
        o.put("height", h);
        o.put("format", sJpeg ? "jpeg" : "i420");
        o.put("fps", fps);
        return o;
    }

    private static void streamStop() {
        if (sReader == null) return;
        ImageReader rd = sReader;
        sReader = null;
        try {
            reconfigure();
        } catch (Exception e) {
            Log.w(TAG, "stream stop: " + e);
        }
        rd.close();
        sOut = null;
        capturing(false);
        Log.i(TAG, "stream stopped");
    }

    private static void onImage(ImageReader rd) {
        try (Image img = rd.acquireLatestImage()) {
            if (img == null || sOut == null) return;
            long ts = img.getTimestamp();
            sIn++;
            long now = System.nanoTime();
            if (sStatAt == 0) sStatAt = now;
            if (now - sStatAt > 5_000_000_000L) {
                Log.i(TAG, "5 s: " + sIn + " frames in, " + sOut2 + " out, "
                        + (sOut2 == 0 ? 0 : sWorkNs / sOut2 / 1_000_000) + " ms each");
                sIn = 0;
                sOut2 = 0;
                sWorkNs = 0;
                sStatAt = now;
            }
            if (ts - sLastFrameNs < sMinFrameNs) return;
            sLastFrameNs = ts;
            sOut2++;
            int len = packI420(img, sOut);
            if (sJpeg) {
                byte[] jpeg = toJpeg(sOut, len, img.getWidth(), img.getHeight());
                ByteBuffer jb = ByteBuffer.allocateDirect(jpeg.length);
                jb.put(jpeg);
                onFrame(jb, jpeg.length, ts / 1000);
            } else {
                onFrame(sOut, len, ts / 1000);
            }
            sWorkNs += System.nanoTime() - now;
        } catch (Throwable t) {
            Log.w(TAG, "frame: " + t);
        }
    }

    // ── recording ──

    @SuppressWarnings("deprecation")
    private static JSONObject recordStart(Context c, JSONObject r) throws Exception {
        if (c.checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            return EnzServices.fail("camera permission not granted");
        }
        boolean audio = r.optBoolean("audio", true);
        if (audio && c.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            return EnzServices.fail("microphone permission not granted");
        }
        if (sRecorder != null) return EnzServices.fail("already recording");
        CameraManager cm = c.getSystemService(CameraManager.class);
        String id = pickId(cm, r.optString("id"));
        if (id == null) return EnzServices.fail("no camera");
        CameraCharacteristics ch = cm.getCameraCharacteristics(id);
        Size size = nearest(ch, Math.max(320, r.optInt("width", 1920)), Math.max(240, r.optInt("height", 1080)), -1);
        if (size == null) return EnzServices.fail("camera can't record video");
        int fps = Math.max(10, Math.min(30, r.optInt("fps", 30)));
        String err = openDevice(cm, id);
        if (err != null) return EnzServices.fail(err);

        File dir = new File(EnzShared.dir(c), "camera");
        //noinspection ResultOfMethodCallIgnored
        dir.mkdirs();
        sRecFile = new File(dir, "VID_" + System.currentTimeMillis() + ".mp4");
        MediaRecorder m = Build.VERSION.SDK_INT >= 31 ? new MediaRecorder(c) : new MediaRecorder();
        try {
            if (audio) m.setAudioSource(MediaRecorder.AudioSource.CAMCORDER);
            m.setVideoSource(MediaRecorder.VideoSource.SURFACE);
            m.setOutputFormat(MediaRecorder.OutputFormat.MPEG_4);
            m.setOutputFile(sRecFile.getPath());
            m.setVideoEncoder(MediaRecorder.VideoEncoder.H264);
            // ~0.1 bit per pixel per frame: 1080p30 ≈ 6 Mbit/s, 720p30 ≈ 2.8 Mbit/s
            m.setVideoEncodingBitRate(Math.max(1_000_000, (int) (size.getWidth() * (long) size.getHeight() * fps / 10)));
            m.setVideoFrameRate(fps);
            m.setVideoSize(size.getWidth(), size.getHeight());
            if (audio) {
                m.setAudioEncoder(MediaRecorder.AudioEncoder.AAC);
                m.setAudioSamplingRate(48000);
                m.setAudioEncodingBitRate(128000);
                m.setAudioChannels(1);
            }
            Integer orient = ch.get(CameraCharacteristics.SENSOR_ORIENTATION);
            if (orient != null) m.setOrientationHint(orient); // upright in portrait
            m.setOnErrorListener((mr, what, extra) -> Log.w(TAG, "recorder error " + what + "/" + extra));
            m.prepare();
        } catch (Exception e) {
            m.release();
            //noinspection ResultOfMethodCallIgnored
            sRecFile.delete();
            if (sReader == null) reconfigure();
            return EnzServices.fail("can't record: " + e.getMessage());
        }
        sRecorder = m;
        sRange = pickRange(ch, fps);
        err = reconfigure();
        if (err != null) {
            sRecorder = null;
            m.release();
            //noinspection ResultOfMethodCallIgnored
            sRecFile.delete();
            reconfigure();
            return EnzServices.fail(err);
        }
        m.start();
        sRecStart = System.currentTimeMillis();
        capturing(true);
        Log.i(TAG, "recording " + size + " @" + fps + (audio ? " with sound" : "") + " from camera " + id);
        JSONObject o = EnzServices.ok();
        o.put("file", "camera/" + sRecFile.getName());
        o.put("width", size.getWidth());
        o.put("height", size.getHeight());
        return o;
    }

    private static JSONObject recordStop() throws Exception {
        if (sRecorder == null) return EnzServices.fail("not recording");
        MediaRecorder m = sRecorder;
        boolean ok = true;
        try {
            m.stop();
        } catch (RuntimeException e) {
            ok = false; // stopped before any frame: nothing usable
        }
        m.release();
        sRecorder = null;
        long ms = System.currentTimeMillis() - sRecStart;
        try {
            reconfigure();
        } catch (Exception e) {
            Log.w(TAG, "after recording: " + e);
        }
        capturing(false);
        File f = sRecFile;
        sRecFile = null;
        if (!ok || f == null || f.length() == 0) {
            if (f != null) {
                //noinspection ResultOfMethodCallIgnored
                f.delete();
            }
            return EnzServices.fail("the recording was too short");
        }
        //noinspection ResultOfMethodCallIgnored
        f.setReadable(true, false);
        Log.i(TAG, "recording saved (" + ms + " ms, " + f.length() / 1024 + " KB)");
        JSONObject o = EnzServices.ok();
        o.put("file", "camera/" + f.getName());
        o.put("duration_ms", ms);
        return o;
    }

    /** The camera size nearest w×h for `format` (-1: what MediaRecorder can take) */
    private static Size nearest(CameraCharacteristics ch, int w, int h, int format) {
        StreamConfigurationMap map = ch.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
        if (map == null) return null;
        Size[] sizes = format < 0 ? map.getOutputSizes(MediaRecorder.class) : map.getOutputSizes(format);
        if (sizes == null || sizes.length == 0) return null;
        Size best = sizes[0];
        long want = (long) w * h;
        long bestDiff = Long.MAX_VALUE;
        for (Size s : sizes) {
            // prefer the same shape, then the closest area
            long diff = Math.abs((long) s.getWidth() * s.getHeight() - want)
                    + (s.getWidth() * h == s.getHeight() * w ? 0 : want / 4);
            if (diff < bestDiff) {
                bestDiff = diff;
                best = s;
            }
        }
        return best;
    }

    private static Range<Integer> pickRange(CameraCharacteristics ch, int fps) {
        Range<Integer>[] ranges = ch.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES);
        if (ranges == null) return null;
        Range<Integer> best = null;
        for (Range<Integer> r : ranges) {
            if (r.getUpper() < fps) continue;
            // a range ending at the asked rate, as wide as possible below (keeps exposure free)
            if (best == null || Math.abs(r.getUpper() - fps) < Math.abs(best.getUpper() - fps)
                    || (r.getUpper().equals(best.getUpper()) && r.getLower() < best.getLower())) best = r;
        }
        return best;
    }

    /** Image → tightly packed I420 (Y, then U, then V) in `out`; returns the length */
    private static int packI420(Image img, ByteBuffer out) {
        int w = img.getWidth(), h = img.getHeight();
        out.clear();
        Image.Plane[] p = img.getPlanes();
        copyPlane(p[0], w, h, out);
        copyPlane(p[1], w / 2, h / 2, out);
        copyPlane(p[2], w / 2, h / 2, out);
        return out.position();
    }

    private static void copyPlane(Image.Plane plane, int w, int h, ByteBuffer out) {
        ByteBuffer src = plane.getBuffer();
        int rowStride = plane.getRowStride();
        int pixStride = plane.getPixelStride();
        byte[] row = new byte[rowStride];
        for (int y = 0; y < h; y++) {
            int start = y * rowStride;
            int need = (w - 1) * pixStride + 1;
            src.position(start);
            src.get(row, 0, Math.min(need, src.remaining()));
            if (pixStride == 1) {
                out.put(row, 0, w);
            } else {
                for (int x = 0; x < w; x++) out.put(row[x * pixStride]);
            }
        }
    }

    private static byte[] toJpeg(ByteBuffer i420, int len, int w, int h) {
        // YuvImage wants NV21 (Y, then interleaved V/U)
        byte[] nv21 = new byte[len];
        int ySize = w * h, q = ySize / 4;
        i420.position(0);
        i420.get(nv21, 0, ySize);
        byte[] u = new byte[q], v = new byte[q];
        i420.get(u, 0, q);
        i420.get(v, 0, q);
        for (int i = 0; i < q; i++) {
            nv21[ySize + 2 * i] = v[i];
            nv21[ySize + 2 * i + 1] = u[i];
        }
        ByteArrayOutputStream o = new ByteArrayOutputStream(len / 6);
        new YuvImage(nv21, ImageFormat.NV21, w, h, null).compressToJpeg(new Rect(0, 0, w, h), 75, o);
        return o.toByteArray();
    }
}
