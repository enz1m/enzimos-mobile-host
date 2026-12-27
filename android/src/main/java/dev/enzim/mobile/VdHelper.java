package dev.enzim.mobile;

import android.annotation.SuppressLint;
import android.content.Context;
import android.content.ContextWrapper;
import android.graphics.Bitmap;
import android.graphics.PixelFormat;
import android.hardware.HardwareBuffer;
import android.hardware.display.DisplayManager;
import android.hardware.display.VirtualDisplay;
import android.media.Image;
import android.media.ImageReader;
import android.os.Looper;

import java.io.FileOutputStream;

/**
 * Android apps inside the enzimOS shell: a helper process started as root through
 * `app_process` (like scrcpy's server). It owns a private virtual display that an Android app
 * is launched onto; frames go to the compositor and touches come back.
 *
 * Root (uid 0) passes DisplayManagerService's package check and holds the permissions for a
 * trusted, secure display (so FLAG_SECURE apps such as banking apps still render).
 */
@SuppressLint({"PrivateApi", "DiscouragedPrivateApi", "WrongConstant"})
public final class VdHelper {
    // DisplayManager.VIRTUAL_DISPLAY_FLAG_* (some hidden)
    static final int FLAG_PUBLIC = 1;
    static final int FLAG_SECURE = 1 << 2;
    static final int FLAG_OWN_CONTENT_ONLY = 1 << 3;
    static final int FLAG_SUPPORTS_TOUCH = 1 << 6;
    static final int FLAG_DESTROY_CONTENT_ON_REMOVAL = 1 << 8;
    static final int FLAG_TRUSTED = 1 << 10;
    static final int FLAG_OWN_DISPLAY_GROUP = 1 << 11;
    static final int FLAG_ALWAYS_UNLOCKED = 1 << 12;
    static final int FLAG_TOUCH_FEEDBACK_DISABLED = 1 << 13;

    /** Minimal Context for framework managers in a process without an Application */
    static final class FakeContext extends ContextWrapper {
        FakeContext() { super(null); }
        @Override public String getPackageName() { return "root"; }
        @Override public String getOpPackageName() { return "root"; }
        @Override public Context getApplicationContext() { return this; }
    }

    static VirtualDisplay createDisplay(String name, int w, int h, int dpi, android.view.Surface surface) throws Exception {
        int flags = FLAG_PUBLIC | FLAG_OWN_CONTENT_ONLY | FLAG_SUPPORTS_TOUCH | FLAG_DESTROY_CONTENT_ON_REMOVAL
                | FLAG_SECURE | FLAG_TRUSTED | FLAG_OWN_DISPLAY_GROUP | FLAG_ALWAYS_UNLOCKED
                | FLAG_TOUCH_FEEDBACK_DISABLED;
        android.hardware.display.VirtualDisplayConfig config =
                new android.hardware.display.VirtualDisplayConfig.Builder(name, w, h, dpi)
                        .setFlags(flags)
                        .setSurface(surface)
                        .build();
        // DisplayManager's public wrapper needs a real Context; the global one only the package
        Class<?> g = Class.forName("android.hardware.display.DisplayManagerGlobal");
        Object global = g.getMethod("getInstance").invoke(null);
        java.lang.reflect.Method m = g.getMethod("createVirtualDisplay", Context.class,
                android.media.projection.MediaProjection.class,
                android.hardware.display.VirtualDisplayConfig.class,
                VirtualDisplay.Callback.class, java.util.concurrent.Executor.class);
        return (VirtualDisplay) m.invoke(global, new FakeContext(), null, config, null, null);
    }

    static final String AUTHORITY = "dev.enzim.mobile.vd";

    /** The compositor's render Surface, from its VdBridge provider (Binder carries the Surface) */
    static android.view.Surface fetchSurface(int w, int h, int slot) throws Exception {
        Object am = Class.forName("android.app.ActivityManager").getMethod("getService").invoke(null);
        android.os.IBinder token = new android.os.Binder();
        Object holder = am.getClass()
                .getMethod("getContentProviderExternal", String.class, int.class, android.os.IBinder.class, String.class)
                .invoke(am, AUTHORITY, 0, token, "enzimOS");
        if (holder == null) throw new IllegalStateException("no provider " + AUTHORITY);
        Object provider = holder.getClass().getField("provider").get(holder);
        android.content.AttributionSource src = new android.content.AttributionSource.Builder(0).setPackageName("root").build();
        java.lang.reflect.Method call = provider.getClass().getMethod("call",
                android.content.AttributionSource.class, String.class, String.class, String.class, android.os.Bundle.class);
        android.os.Bundle b = (android.os.Bundle) call.invoke(provider, src, AUTHORITY, "surface", w + "x" + h + "@" + slot, null);
        try {
            am.getClass().getMethod("removeContentProviderExternalAsUser", String.class, android.os.IBinder.class, int.class)
                    .invoke(am, AUTHORITY, token, 0);
        } catch (Exception ignored) {}
        if (b == null) throw new IllegalStateException("provider refused");
        b.setClassLoader(android.view.Surface.class.getClassLoader());
        return b.getParcelable("surface");
    }

    /** The Android keyboard appears on the virtual display itself (inside our frame) */
    static void imeOnDisplay(int displayId) {
        try {
            Object binder = Class.forName("android.os.ServiceManager").getMethod("getService", String.class).invoke(null, "window");
            Object wm = Class.forName("android.view.IWindowManager$Stub").getMethod("asInterface", android.os.IBinder.class).invoke(null, binder);
            wm.getClass().getMethod("setDisplayImePolicy", int.class, int.class).invoke(wm, displayId, 0 /* LOCAL */);
        } catch (Exception e) {
            System.err.println("ime policy: " + e);
        }
    }

    static Object inputManager;
    static java.lang.reflect.Method injectMethod;

    static void inject(android.view.InputEvent ev, int displayId) throws Exception {
        if (inputManager == null) {
            try {
                Class<?> g = Class.forName("android.hardware.input.InputManagerGlobal");
                inputManager = g.getMethod("getInstance").invoke(null);
            } catch (ClassNotFoundException e) {
                inputManager = android.hardware.input.InputManager.class.getMethod("getInstance").invoke(null);
            }
            injectMethod = inputManager.getClass().getMethod("injectInputEvent", android.view.InputEvent.class, int.class);
        }
        ev.getClass().getMethod("setDisplayId", int.class).invoke(ev, displayId);
        injectMethod.invoke(inputManager, ev, 0 /* async */);
    }

    /** One touchscreen MotionEvent carrying every finger that is down */
    static void injectFingers(long downTime, long now, int action,
            java.util.LinkedHashMap<Integer, float[]> fingers, int displayId) throws Exception {
        int n = fingers.size();
        android.view.MotionEvent.PointerProperties[] props = new android.view.MotionEvent.PointerProperties[n];
        android.view.MotionEvent.PointerCoords[] coords = new android.view.MotionEvent.PointerCoords[n];
        int i = 0;
        for (java.util.Map.Entry<Integer, float[]> f : fingers.entrySet()) {
            props[i] = new android.view.MotionEvent.PointerProperties();
            props[i].id = f.getKey();
            props[i].toolType = android.view.MotionEvent.TOOL_TYPE_FINGER;
            coords[i] = new android.view.MotionEvent.PointerCoords();
            coords[i].x = f.getValue()[0];
            coords[i].y = f.getValue()[1];
            coords[i].pressure = 1f;
            coords[i].size = 1f;
            i++;
        }
        android.view.MotionEvent ev = android.view.MotionEvent.obtain(downTime, now, action, n, props, coords,
                0, 0, 1f, 1f, 0, 0, android.view.InputDevice.SOURCE_TOUCHSCREEN, 0);
        inject(ev, displayId);
        ev.recycle();
    }

    /**
     * serve <component> <w> <h> <dpi> [slot]: run one Android app on its own display until stdin
     * closes; its frames go to the compositor's surface `slot` (VdBridge: several apps at once).
     * stdin: "d x y" / "m x y" / "u x y" (touch, display px), "pd|pm|pu <pointer> x y" (more fingers:
     * a pinch; "d" / "m" / "u" are pointer 0), "k <keycode>",
     * "v 0|1" (hide or show the display), "f" (focus back to the main display), "q".
     * stdout: "ready <displayId>" once the app was launched.
     */
    static void serve(String component, int w, int h, int dpi, int slot) throws Exception {
        CameraRecovery.beforeShow(component.split("/")[0]);
        android.view.Surface surface = fetchSurface(w, h, slot);
        VirtualDisplay vd = createDisplay("enzimos-android-" + slot, w, h, dpi, surface);
        int id = vd.getDisplay().getDisplayId();
        imeOnDisplay(id);
        DisplayTasks.watch(id, component);
        Runtime.getRuntime().exec(new String[]{"am", "start", "--display", String.valueOf(id), "-n", component}).waitFor();
        System.out.println("ready " + id);
        System.out.flush();
        java.io.BufferedReader in = new java.io.BufferedReader(new java.io.InputStreamReader(System.in));
        long downTime = 0;
        // fingers down, by pointer id, in the order they landed (their MotionEvent index)
        java.util.LinkedHashMap<Integer, float[]> fingers = new java.util.LinkedHashMap<>();
        String line;
        while ((line = in.readLine()) != null) {
            String[] a = line.trim().split(" ");
            try {
                switch (a[0]) {
                    case "d": case "m": case "u":
                    case "pd": case "pm": case "pu": {
                        boolean multi = a[0].startsWith("p");
                        int pid = multi ? Integer.parseInt(a[1]) : 0;
                        float x = Float.parseFloat(a[multi ? 2 : 1]);
                        float y = Float.parseFloat(a[multi ? 3 : 2]);
                        char kind = a[0].charAt(a[0].length() - 1);
                        long now = android.os.SystemClock.uptimeMillis();
                        if (kind == 'd' && fingers.isEmpty()) downTime = now;
                        if (kind != 'd' && !fingers.containsKey(pid)) break;
                        fingers.put(pid, new float[]{x, y});
                        int index = new java.util.ArrayList<>(fingers.keySet()).indexOf(pid);
                        int shift = android.view.MotionEvent.ACTION_POINTER_INDEX_SHIFT;
                        int action = kind == 'm' ? android.view.MotionEvent.ACTION_MOVE
                                : kind == 'd' ? (fingers.size() == 1 ? android.view.MotionEvent.ACTION_DOWN
                                        : android.view.MotionEvent.ACTION_POINTER_DOWN | (index << shift))
                                : (fingers.size() == 1 ? android.view.MotionEvent.ACTION_UP
                                        : android.view.MotionEvent.ACTION_POINTER_UP | (index << shift));
                        injectFingers(downTime, now, action, fingers, id);
                        if (kind == 'u') fingers.remove(pid);
                        break;
                    }
                    case "k": {
                        // "k CODE [META]": a key press (META: Android's meta state, e.g. Shift)
                        int code = Integer.parseInt(a[1]);
                        int meta = a.length > 2 ? Integer.parseInt(a[2]) : 0;
                        long now = android.os.SystemClock.uptimeMillis();
                        for (int act : new int[]{android.view.KeyEvent.ACTION_DOWN, android.view.KeyEvent.ACTION_UP}) {
                            android.view.KeyEvent ev = new android.view.KeyEvent(now, now, act, code, 0, meta,
                                    android.view.KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0, android.view.InputDevice.SOURCE_KEYBOARD);
                            inject(ev, id);
                        }
                        break;
                    }
                    case "s": {
                        // "s X Y V H": a mouse wheel at (X, Y), V / H in notches (Android: + is up / right)
                        float x = Float.parseFloat(a[1]);
                        float y = Float.parseFloat(a[2]);
                        float sv = Float.parseFloat(a[3]);
                        float sh = a.length > 4 ? Float.parseFloat(a[4]) : 0f;
                        long now = android.os.SystemClock.uptimeMillis();
                        android.view.MotionEvent.PointerProperties pp = new android.view.MotionEvent.PointerProperties();
                        pp.id = 0;
                        pp.toolType = android.view.MotionEvent.TOOL_TYPE_MOUSE;
                        android.view.MotionEvent.PointerCoords pc = new android.view.MotionEvent.PointerCoords();
                        pc.x = x;
                        pc.y = y;
                        pc.setAxisValue(android.view.MotionEvent.AXIS_VSCROLL, sv);
                        pc.setAxisValue(android.view.MotionEvent.AXIS_HSCROLL, sh);
                        android.view.MotionEvent ev = android.view.MotionEvent.obtain(now, now,
                                android.view.MotionEvent.ACTION_SCROLL, 1,
                                new android.view.MotionEvent.PointerProperties[]{pp},
                                new android.view.MotionEvent.PointerCoords[]{pc}, 0, 0, 1f, 1f, 0, 0,
                                android.view.InputDevice.SOURCE_MOUSE, 0);
                        inject(ev, id);
                        ev.recycle();
                        break;
                    }
                    case "r": {
                        // "r W H": the display's new size (its window on the desktop was resized)
                        vd.resize(Integer.parseInt(a[1]), Integer.parseInt(a[2]), dpi);
                        break;
                    }
                    case "v":
                        // Turning the display off lets Android stop its activities without
                        // removing the task or the SurfaceTexture's last frame.
                        if ("1".equals(a[1])) CameraRecovery.beforeShow(component.split("/")[0]);
                        vd.setSurface("1".equals(a[1]) ? surface : null);
                        break;
                    case "f": {
                        // our frame left the screen: give Android's focus back to the main display
                        Object atm = Class.forName("android.app.ActivityTaskManager").getMethod("getService").invoke(null);
                        atm.getClass().getMethod("focusTopTask", int.class).invoke(atm, 0);
                        break;
                    }
                    case "q":
                        vd.release();
                        System.exit(0);
                        break;
                    default:
                }
            } catch (Exception e) {
                System.out.println("cmd " + line + ": " + e);
                System.out.flush();
            }
        }
        // stdin closed: the compositor went away → the display (and the app's windows) go too
        vd.release();
        System.exit(0);
    }

    /** app_process … VdHelper serve <component> <w> <h> <dpi>  |  test <component> <out.png> */
    public static void main(String[] args) throws Exception {
        if (Looper.getMainLooper() == null) Looper.prepareMainLooper();
        String mode = args.length > 0 ? args[0] : "test";
        if ("serve".equals(mode)) {
            serve(args[1], Integer.parseInt(args[2]), Integer.parseInt(args[3]), Integer.parseInt(args[4]),
                    args.length > 5 ? Integer.parseInt(args[5]) : 0);
            return;
        }
        if (!"test".equals(mode)) {
            System.err.println("usage: serve <component> <w> <h> <dpi> | test <component> <out.png>");
            return;
        }
        String component = args.length > 1 ? args[1] : "com.android.calculator2/.Calculator";
        String out = args.length > 2 ? args[2] : "/data/local/tmp/vd_test.png";
        int w = 1080, h = 2000, dpi = 440;
        ImageReader reader = ImageReader.newInstance(w, h, PixelFormat.RGBA_8888, 3,
                HardwareBuffer.USAGE_GPU_SAMPLED_IMAGE | HardwareBuffer.USAGE_CPU_READ_OFTEN);
        VirtualDisplay vd = createDisplay("enzimos-android", w, h, dpi, reader.getSurface());
        int id = vd.getDisplay().getDisplayId();
        System.out.println("display " + id + " flags=" + vd.getDisplay().getFlags());
        Process p = Runtime.getRuntime().exec(new String[]{"am", "start", "--display", String.valueOf(id), "-n", component});
        p.waitFor();
        Image img = null;
        for (int i = 0; i < 40; i++) {
            Thread.sleep(100);
            Image n = reader.acquireLatestImage();
            if (n != null) {
                if (img != null) img.close();
                img = n;
            }
        }
        if (img == null) {
            System.out.println("no frame");
        } else {
            Image.Plane pl = img.getPlanes()[0];
            int rowPx = pl.getRowStride() / pl.getPixelStride();
            Bitmap bmp = Bitmap.createBitmap(rowPx, h, Bitmap.Config.ARGB_8888);
            bmp.copyPixelsFromBuffer(pl.getBuffer());
            try (FileOutputStream fo = new FileOutputStream(out)) {
                bmp.compress(Bitmap.CompressFormat.PNG, 100, fo);
            }
            System.out.println("saved " + out);
        }
        vd.release();
        System.exit(0);
    }
}
