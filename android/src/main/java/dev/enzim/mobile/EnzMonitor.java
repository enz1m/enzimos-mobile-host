package dev.enzim.mobile;

import android.app.Activity;
import android.app.Presentation;
import android.content.Context;
import android.graphics.PixelFormat;
import android.hardware.display.DisplayManager;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.view.Display;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;

import java.io.File;

/**
 * Desktop mode on a monitor the phone drives itself (DisplayPort over USB-C): a full-screen
 * window of ours on the monitor whose surface the compositor draws the desktop into
 * (`desktop.rs`, `onMonitorSurface`). EnzMonitorRoot switches the monitor on as it connects; this
 * puts the window there once Android reports it.
 *
 * The window never takes focus or touches: the keyboard and the mouse stay with the compositor's
 * activity on the phone (desktop mode captures the mouse there), so input takes the same way as
 * with a DisplayLink dock.
 */
public final class EnzMonitor {
    private static final String TAG = "EnzMonitor";
    /** Display.TYPE_EXTERNAL (hidden) */
    private static final int TYPE_EXTERNAL = 2;

    /** The monitor's window (`surface` null: gone), its size in pixels */
    static native void onMonitorSurface(android.view.Surface surface, int width, int height);

    private static Activity sActivity;
    private static DisplayManager sDm;
    private static MonitorPresentation sShown;
    private static final Handler sMain = new Handler(Looper.getMainLooper());

    private static final DisplayManager.DisplayListener LISTENER = new DisplayManager.DisplayListener() {
        @Override public void onDisplayAdded(int displayId) { update(); }
        @Override public void onDisplayRemoved(int displayId) { update(); }
        @Override public void onDisplayChanged(int displayId) { update(); }
    };

    static void start(Activity activity) {
        sActivity = activity;
        sDm = activity.getSystemService(DisplayManager.class);
        if (sDm == null) return;
        sDm.registerDisplayListener(LISTENER, sMain);
        update();
    }

    static void stop() {
        if (sDm != null) sDm.unregisterDisplayListener(LISTENER);
        dismiss();
        sDm = null;
        sActivity = null;
    }

    /** Desktop mode switched off in Settings → Connected devices (the marker desktop.rs keeps) */
    private static boolean switchedOff(Context c) {
        File f = new File(c.createDeviceProtectedStorageContext().getFilesDir(), "shared/desktop-mode-off");
        return f.exists();
    }

    private static boolean isExternal(Display d) {
        try {
            return (int) Display.class.getMethod("getType").invoke(d) == TYPE_EXTERNAL;
        } catch (Throwable t) {
            return false;
        }
    }

    /** The monitor to use: an external display that is on */
    private static Display monitor() {
        if (sDm == null) return null;
        for (Display d : sDm.getDisplays()) {
            if (d.getDisplayId() != Display.DEFAULT_DISPLAY && isExternal(d) && d.getState() != Display.STATE_OFF) {
                return d;
            }
        }
        return null;
    }

    static void update() {
        Activity a = sActivity;
        if (a == null) return;
        Display d = switchedOff(a) ? null : monitor();
        if (sShown != null && (d == null || sShown.getDisplay().getDisplayId() != d.getDisplayId())) {
            dismiss();
        }
        if (d != null && sShown == null && !a.isFinishing()) {
            try {
                sShown = new MonitorPresentation(a, d);
                sShown.show();
                Log.i(TAG, "monitor window on display " + d.getDisplayId());
            } catch (Throwable t) {
                Log.w(TAG, "monitor window", t);
                sShown = null;
            }
        }
    }

    private static void dismiss() {
        if (sShown == null) return;
        try {
            sShown.dismiss();
        } catch (Throwable ignored) { }
        sShown = null;
    }

    static final class MonitorPresentation extends Presentation {
        MonitorPresentation(Context outer, Display display) {
            super(outer, display);
        }

        @Override
        protected void onCreate(Bundle savedInstanceState) {
            super.onCreate(savedInstanceState);
            Window w = getWindow();
            // no touches (input stays with the compositor's activity on the phone, which has the
            // mouse captured), but the monitor's focused window: Android hides that display's
            // status bar only for a focused window that asks for full screen
            w.addFlags(WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE
                    | WindowManager.LayoutParams.FLAG_ALT_FOCUSABLE_IM
                    | WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON
                    | WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS
                    | WindowManager.LayoutParams.FLAG_FULLSCREEN);
            WindowManager.LayoutParams lp = w.getAttributes();
            lp.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS;
            lp.format = PixelFormat.OPAQUE;
            w.setAttributes(lp);
            w.setDecorFitsSystemWindows(false);
            SurfaceView view = new SurfaceView(getContext());
            view.getHolder().addCallback(new SurfaceHolder.Callback() {
                @Override public void surfaceCreated(SurfaceHolder h) { }
                @Override public void surfaceChanged(SurfaceHolder h, int format, int width, int height) {
                    onMonitorSurface(h.getSurface(), width, height);
                }
                @Override public void surfaceDestroyed(SurfaceHolder h) {
                    // (returns once the compositor has let go of it)
                    onMonitorSurface(null, 0, 0);
                }
            });
            setContentView(view);
            WindowInsetsController c = w.getInsetsController();
            if (c != null) {
                c.hide(WindowInsets.Type.systemBars());
                c.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
            }
        }
    }
}
