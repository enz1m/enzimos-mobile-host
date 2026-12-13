package dev.enzim.mobile;

import android.app.ActivityManager;
import android.os.Binder;
import android.os.IBinder;
import android.os.Parcel;
import java.lang.reflect.Field;
import java.util.List;
import java.util.concurrent.ScheduledThreadPoolExecutor;
import java.util.concurrent.TimeUnit;

/** A virtual display outlives its last activity. Don't leave a dead frame in the shell
 * after Back or a crash. Check only after a task removal, allowing for activity handoffs. */
final class DisplayTasks extends Binder {
    private static final String IFACE = "android.app.ITaskStackListener";
    private final ScheduledThreadPoolExecutor worker = new ScheduledThreadPoolExecutor(1);
    private final int display;
    private final String pkg;
    private final Object tasks;
    private final int removed;

    static void watch(int display, String component) {
        try {
            new DisplayTasks(display, component.split("/")[0]);
        } catch (Exception e) {
            System.err.println("Display task listener unavailable: " + e);
        }
    }

    private DisplayTasks(int display, String pkg) throws Exception {
        this.display = display;
        this.pkg = pkg;
        tasks = Class.forName("android.app.ActivityTaskManager").getMethod("getService").invoke(null);
        Class<?> stub = Class.forName(IFACE + "$Stub");
        Field f = stub.getDeclaredField("TRANSACTION_onTaskRemoved");
        f.setAccessible(true);
        removed = f.getInt(null);
        Object listener = stub.getMethod("asInterface", IBinder.class).invoke(null, this);
        tasks.getClass().getMethod("registerTaskStackListener", Class.forName(IFACE)).invoke(tasks, listener);
    }

    @Override protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) {
        if (code == INTERFACE_TRANSACTION) { reply.writeString(IFACE); return true; }
        if (code == removed) {
            data.enforceInterface(IFACE);
            worker.schedule(this::check, 650, TimeUnit.MILLISECONDS);
        }
        return true;
    }

    private void check() {
        try {
            List<?> roots = (List<?>) tasks.getClass().getMethod("getAllRootTaskInfosOnDisplay", int.class)
                    .invoke(tasks, display);
            if (!roots.isEmpty()) return;
            // System-server error dialogs can still be active after the task is removed.
            Object am = ActivityManager.class.getMethod("getService").invoke(null);
            List<?> errors = (List<?>) am.getClass().getMethod("getProcessesInErrorState").invoke(am);
            if (errors != null) for (Object item : errors) {
                String name = ((ActivityManager.ProcessErrorStateInfo) item).processName;
                if (pkg.equals(name) || name.startsWith(pkg + ":")) {
                    worker.schedule(this::check, 1, TimeUnit.SECONDS);
                    return;
                }
            }
            System.out.println("empty " + display);
            System.out.flush();
        } catch (Exception e) { System.err.println("Display task check failed: " + e); }
    }
}
