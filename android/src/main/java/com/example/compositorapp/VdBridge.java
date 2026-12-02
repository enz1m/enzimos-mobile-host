package com.example.compositorapp;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.database.Cursor;
import android.graphics.SurfaceTexture;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Process;
import android.util.Log;
import android.view.Surface;

/**
 * Compositor side of "Android apps inside the shell" (see VdHelper).
 *
 * The root helper asks this provider for a Surface (`call("surface", "WxH")`); the virtual
 * display renders the Android app into it. The Surface belongs to a SurfaceTexture that the
 * compositor's render thread attaches to its GL context and samples as an external texture,
 * so frames never leave the GPU.
 */
public class VdBridge extends ContentProvider {
    private static final String TAG = "EnzVd";
    /** Android apps at once (desktop mode keeps several as desktop windows; the phone shows one) */
    static final int SLOTS = 4;

    /** One app's surface: its SurfaceTexture and the Surface its virtual display renders into */
    private static final class Slot {
        SurfaceTexture texture;
        Surface surface;
        volatile boolean frameAvailable;
        /** Bumped for every new SurfaceTexture, so the render thread knows to attach it */
        int generation;
    }

    private static final Slot[] slots = new Slot[SLOTS];
    static {
        for (int i = 0; i < SLOTS; i++) slots[i] = new Slot();
    }
    private static HandlerThread thread;

    private static native void nativeFrameAvailable(int slot);

    @Override
    public boolean onCreate() {
        return true;
    }

    private static Slot slot(int i) {
        return i >= 0 && i < SLOTS ? slots[i] : null;
    }

    @Override
    public Bundle call(String method, String arg, Bundle extras) {
        // Only root (the helper, via `su`) may ask for the surface
        int uid = android.os.Binder.getCallingUid();
        if (uid != 0 && uid != Process.myUid()) {
            Log.w(TAG, "refused surface request from uid " + uid);
            return null;
        }
        if (!"surface".equals(method) || arg == null) return null;
        // "WxH" (slot 0) or "WxH@slot"
        int at = arg.indexOf('@');
        int index = at < 0 ? 0 : Integer.parseInt(arg.substring(at + 1));
        String[] wh = (at < 0 ? arg : arg.substring(0, at)).split("x");
        int w = Integer.parseInt(wh[0]);
        int h = Integer.parseInt(wh[1]);
        if (slot(index) == null) return null;
        Bundle out = new Bundle();
        out.putParcelable("surface", obtain(index, w, h));
        return out;
    }

    /** A fresh surface of w×h in `index` (replaces that slot's previous one) */
    static synchronized Surface obtain(int index, int w, int h) {
        if (thread == null) {
            thread = new HandlerThread("enz-vd-frames");
            thread.start();
        }
        release(index);
        Slot s = slots[index];
        s.texture = new SurfaceTexture(false); // detached: the GL thread attaches it
        s.texture.setDefaultBufferSize(w, h);
        s.texture.setOnFrameAvailableListener(st -> {
            s.frameAvailable = true;
            try { nativeFrameAvailable(index); } catch (Throwable ignored) {}
        }, new Handler(thread.getLooper()));
        s.surface = new Surface(s.texture);
        s.frameAvailable = false;
        s.generation++;
        Log.i(TAG, "surface " + index + ": " + w + "x" + h);
        return s.surface;
    }

    /** The display was resized (desktop mode): its frames come at the new size */
    static synchronized void resize(int index, int w, int h) {
        Slot s = slot(index);
        if (s != null && s.texture != null) s.texture.setDefaultBufferSize(w, h);
    }

    static synchronized void release(int index) {
        Slot s = slot(index);
        if (s == null) return;
        if (s.surface != null) s.surface.release();
        if (s.texture != null) s.texture.release();
        s.surface = null;
        s.texture = null;
    }

    // ---- called from the compositor's render thread (GL context current) over JNI ----

    /** Attach the slot's current SurfaceTexture to GL texture `tex`; false if there is none yet */
    public static synchronized boolean attach(int index, int tex) {
        Slot s = slot(index);
        if (s == null || s.texture == null) return false;
        try {
            s.texture.attachToGLContext(tex);
            return true;
        } catch (Exception e) {
            Log.w(TAG, "attach: " + e.getMessage());
            return false;
        }
    }

    /** Latch the slot's newest frame if one arrived; returns true if the texture changed */
    public static synchronized boolean update(int index) {
        Slot s = slot(index);
        if (s == null || s.texture == null || !s.frameAvailable) return false;
        s.frameAvailable = false;
        try {
            s.texture.updateTexImage();
            return true;
        } catch (Exception e) {
            Log.w(TAG, "update: " + e.getMessage());
            return false;
        }
    }

    /** Render thread (context current): detach the slot from GL, then free its surface */
    public static synchronized void releaseFromGl(int index) {
        Slot s = slot(index);
        if (s == null) return;
        if (s.texture != null) {
            try { s.texture.detachFromGLContext(); } catch (Exception ignored) {}
        }
        release(index);
    }

    /** Generation of the slot's current SurfaceTexture (0 = none yet) */
    public static synchronized int generation(int index) {
        Slot s = slot(index);
        return s != null && s.texture != null ? s.generation : 0;
    }

    @Override public Cursor query(Uri u, String[] p, String s, String[] a, String o) { return null; }
    @Override public String getType(Uri u) { return null; }
    @Override public Uri insert(Uri u, ContentValues v) { return null; }
    @Override public int delete(Uri u, String s, String[] a) { return 0; }
    @Override public int update(Uri u, ContentValues v, String s, String[] a) { return 0; }
}
