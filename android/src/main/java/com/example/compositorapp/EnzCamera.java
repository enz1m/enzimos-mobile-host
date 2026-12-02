package com.example.compositorapp;

import android.Manifest;
import android.content.Context;
import android.content.pm.PackageManager;
import android.graphics.ImageFormat;
import android.graphics.SurfaceTexture;
import android.hardware.camera2.CameraAccessException;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CameraMetadata;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.media.Image;
import android.media.ImageReader;
import android.util.Log;
import android.util.Size;
import android.view.Surface;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.File;
import java.io.FileOutputStream;
import java.nio.ByteBuffer;
import java.util.Arrays;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;

/**
 * Still photos for the phone services (org.enzim.Phone1.Camera), through Camera2, without a
 * preview on screen: a hidden low-resolution preview runs ~0.8 s so focus and exposure settle,
 * then one full-resolution JPEG is taken. The camera is open only for that moment.
 *
 *   camera.list                         [{id, facing, width, height}]
 *   camera.take {id}                    {file}: the JPEG in the shared cache (seen by the
 *                                       chroot as /androidcache/camera/…; enzim-phoned moves
 *                                       it where the app asked)
 */
final class EnzCamera {
    private static final String TAG = "EnzCamera";
    private static final Object LOCK = new Object();

    private EnzCamera() {}

    static JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        CameraManager cm = c.getSystemService(CameraManager.class);
        if (cm == null) return EnzServices.fail("no camera service");
        switch (what) {
            case "list": {
                JSONArray a = new JSONArray();
                for (String id : cm.getCameraIdList()) {
                    CameraCharacteristics ch = cm.getCameraCharacteristics(id);
                    Integer f = ch.get(CameraCharacteristics.LENS_FACING);
                    Size s = largestJpeg(ch);
                    JSONObject o = new JSONObject();
                    o.put("id", id);
                    o.put("facing", f == null ? "external"
                            : f == CameraMetadata.LENS_FACING_FRONT ? "front"
                            : f == CameraMetadata.LENS_FACING_BACK ? "back" : "external");
                    o.put("width", s == null ? 0 : s.getWidth());
                    o.put("height", s == null ? 0 : s.getHeight());
                    a.put(o);
                }
                JSONObject o = EnzServices.ok();
                o.put("cameras", a);
                return o;
            }
            case "take": {
                if (c.checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
                    return EnzServices.fail("camera permission not granted");
                }
                String id = r.optString("id");
                if (id.isEmpty()) id = firstFacing(cm, CameraMetadata.LENS_FACING_BACK);
                if (id == null) return EnzServices.fail("no camera");
                synchronized (LOCK) {
                    return take(c, cm, id);
                }
            }
            default:
                return EnzServices.fail("unknown camera op " + what);
        }
    }

    private static String firstFacing(CameraManager cm, int facing) throws CameraAccessException {
        String any = null;
        for (String id : cm.getCameraIdList()) {
            Integer f = cm.getCameraCharacteristics(id).get(CameraCharacteristics.LENS_FACING);
            if (any == null) any = id;
            if (f != null && f == facing) return id;
        }
        return any;
    }

    private static Size largestJpeg(CameraCharacteristics ch) {
        StreamConfigurationMap map = ch.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
        if (map == null) return null;
        Size[] sizes = map.getOutputSizes(ImageFormat.JPEG);
        if (sizes == null || sizes.length == 0) return null;
        Size best = sizes[0];
        for (Size s : sizes) {
            if ((long) s.getWidth() * s.getHeight() > (long) best.getWidth() * best.getHeight()) best = s;
        }
        return best;
    }

    @SuppressWarnings("MissingPermission")
    private static JSONObject take(Context c, CameraManager cm, String id) throws Exception {
        CameraCharacteristics ch = cm.getCameraCharacteristics(id);
        Size size = largestJpeg(ch);
        if (size == null) return EnzServices.fail("camera has no JPEG output");
        Integer sensorOrientation = ch.get(CameraCharacteristics.SENSOR_ORIENTATION);

        final ImageReader reader = ImageReader.newInstance(size.getWidth(), size.getHeight(), ImageFormat.JPEG, 1);
        final SurfaceTexture warm = new SurfaceTexture(0);
        warm.setDefaultBufferSize(640, 480);
        final Surface warmSurface = new Surface(warm);
        final AtomicReference<CameraDevice> dev = new AtomicReference<>();
        final AtomicReference<byte[]> jpeg = new AtomicReference<>();
        final AtomicReference<String> error = new AtomicReference<>();
        final CountDownLatch done = new CountDownLatch(1);

        reader.setOnImageAvailableListener(rd -> {
            try (Image img = rd.acquireLatestImage()) {
                if (img != null) {
                    ByteBuffer b = img.getPlanes()[0].getBuffer();
                    byte[] bytes = new byte[b.remaining()];
                    b.get(bytes);
                    jpeg.set(bytes);
                }
            } catch (Exception e) {
                error.set("read: " + e);
            }
            done.countDown();
        }, EnzServices.handler());

        cm.openCamera(id, new CameraDevice.StateCallback() {
            @Override
            public void onOpened(CameraDevice d) {
                dev.set(d);
                try {
                    d.createCaptureSession(Arrays.asList(warmSurface, reader.getSurface()),
                            new CameraCaptureSession.StateCallback() {
                                @Override
                                public void onConfigured(CameraCaptureSession s) {
                                    try {
                                        CaptureRequest.Builder p = d.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
                                        p.addTarget(warmSurface);
                                        p.set(CaptureRequest.CONTROL_MODE, CameraMetadata.CONTROL_MODE_AUTO);
                                        p.set(CaptureRequest.CONTROL_AF_MODE, CameraMetadata.CONTROL_AF_MODE_CONTINUOUS_PICTURE);
                                        s.setRepeatingRequest(p.build(), null, EnzServices.handler());
                                        // let focus / exposure settle, then the still
                                        EnzServices.handler().postDelayed(() -> {
                                            try {
                                                CaptureRequest.Builder still = d.createCaptureRequest(CameraDevice.TEMPLATE_STILL_CAPTURE);
                                                still.addTarget(reader.getSurface());
                                                still.set(CaptureRequest.CONTROL_MODE, CameraMetadata.CONTROL_MODE_AUTO);
                                                still.set(CaptureRequest.CONTROL_AF_MODE, CameraMetadata.CONTROL_AF_MODE_CONTINUOUS_PICTURE);
                                                still.set(CaptureRequest.JPEG_QUALITY, (byte) 92);
                                                if (sensorOrientation != null) {
                                                    still.set(CaptureRequest.JPEG_ORIENTATION, sensorOrientation);
                                                }
                                                s.capture(still.build(), null, EnzServices.handler());
                                            } catch (Exception e) {
                                                error.set("capture: " + e);
                                                done.countDown();
                                            }
                                        }, 800);
                                    } catch (Exception e) {
                                        error.set("preview: " + e);
                                        done.countDown();
                                    }
                                }

                                @Override
                                public void onConfigureFailed(CameraCaptureSession s) {
                                    error.set("could not configure the camera");
                                    done.countDown();
                                }
                            }, EnzServices.handler());
                } catch (Exception e) {
                    error.set("session: " + e);
                    done.countDown();
                }
            }

            @Override
            public void onDisconnected(CameraDevice d) {
                error.set("camera disconnected");
                d.close();
                done.countDown();
            }

            @Override
            public void onError(CameraDevice d, int e) {
                error.set(e == ERROR_CAMERA_IN_USE || e == ERROR_MAX_CAMERAS_IN_USE
                        ? "the camera is in use by another app" : "camera error " + e);
                d.close();
                done.countDown();
            }
        }, EnzServices.handler());

        boolean finished = done.await(10, TimeUnit.SECONDS);
        CameraDevice d = dev.get();
        if (d != null) {
            try {
                d.close();
            } catch (Exception ignored) {
            }
        }
        reader.close();
        warmSurface.release();
        warm.release();
        if (!finished) return EnzServices.fail("the camera did not answer in time");
        if (jpeg.get() == null) return EnzServices.fail(error.get() == null ? "no picture" : error.get());

        File dir = new File(EnzShared.dir(c), "camera");
        //noinspection ResultOfMethodCallIgnored
        dir.mkdirs();
        // only the newest few stay here (enzim-phoned moves them out)
        File[] old = dir.listFiles();
        if (old != null) {
            Arrays.sort(old, (a, b) -> Long.compare(a.lastModified(), b.lastModified()));
            for (int i = 0; i < old.length - 4; i++) {
                //noinspection ResultOfMethodCallIgnored
                old[i].delete();
            }
        }
        File out = new File(dir, "IMG_" + System.currentTimeMillis() + ".jpg");
        try (FileOutputStream fo = new FileOutputStream(out)) {
            fo.write(jpeg.get());
        }
        //noinspection ResultOfMethodCallIgnored
        out.setReadable(true, false);
        Log.i(TAG, "photo " + size + " from camera " + id + " → " + out.getName());
        JSONObject o = EnzServices.ok();
        o.put("file", "camera/" + out.getName());
        o.put("width", size.getWidth());
        o.put("height", size.getHeight());
        return o;
    }
}
