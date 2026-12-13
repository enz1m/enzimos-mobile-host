package dev.enzim.mobile;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.os.Bundle;
import android.os.IBinder;
import android.os.Looper;
import android.view.WindowManager;
import android.widget.Button;
import java.util.UUID;

/** The requesting activity gets a fresh token for a single capture, never a permanent grant. */
public final class ProjectionConsent extends Activity {
    private static final String EXTRA = "android.media.projection.extra.EXTRA_MEDIA_PROJECTION";
    private BroadcastReceiver receiver;

    private boolean locked() {
        return getSystemService(android.app.KeyguardManager.class).isKeyguardLocked();
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        setResult(RESULT_CANCELED);
        String pkg = getCallingPackage();
        if (locked() || pkg == null || !pkg.matches("[a-zA-Z0-9_.]+")) { finish(); return; }
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        AlertDialog dialog = new AlertDialog.Builder(this)
                .setTitle("Share your entire screen?")
                .setMessage(pkg + " will be able to see everything on this screen, including passwords, messages and notifications.")
                .setNegativeButton("Cancel", (d, w) -> finish())
                .setPositiveButton("Share screen", (d, w) -> grant(pkg))
                .setOnCancelListener(d -> finish()).create();
        dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        dialog.show();
        Button allow = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
        allow.setFilterTouchesWhenObscured(true);
        allow.setEnabled(false);
        allow.postDelayed(() -> allow.setEnabled(true), 800);
    }

    private void grant(String pkg) {
        String apk = getPackageCodePath();
        if (locked() || !apk.matches("[a-zA-Z0-9_./=~+-]+") || !pkg.equals(getCallingPackage())) { finish(); return; }
        int uid;
        try { uid = getPackageManager().getApplicationInfo(pkg, 0).uid; }
        catch (Exception e) { finish(); return; }
        String action = getPackageName() + ".projection." + UUID.randomUUID();
        receiver = new BroadcastReceiver() {
            @Override public void onReceive(Context context, Intent data) {
                Bundle extras = data.getExtras();
                IBinder token = extras == null ? null : extras.getBinder(EXTRA);
                if (token != null && !isFinishing() && !locked()) {
                    Bundle result = new Bundle();
                    result.putBinder(EXTRA, token);
                    ProjectionConsent.this.setResult(RESULT_OK, new Intent().putExtras(result));
                }
                finish();
            }
        };
        registerReceiver(receiver, new IntentFilter(action), Context.RECEIVER_NOT_EXPORTED);
        getWindow().getDecorView().postDelayed(this::finish, 10000);
        int display = getWindow().getDecorView().getDisplay().getDisplayId();
        new Thread(() -> EnzApps.root("CLASSPATH=" + apk + " exec app_process /system/bin "
                + "dev.enzim.mobile.ProjectionConsent " + uid + " " + pkg + " " + display + " " + action, 8)).start();
    }

    @Override protected void onDestroy() {
        if (receiver != null) unregisterReceiver(receiver);
        super.onDestroy();
    }

    // MANAGE_MEDIA_PROJECTION is signature-only. A Binder handle must stay on Binder IPC.
    public static void main(String[] args) throws Exception {
        Looper.prepareMainLooper();
        Class<?> thread = Class.forName("android.app.ActivityThread");
        Context context = (Context) thread.getMethod("getSystemContext").invoke(thread.getMethod("systemMain").invoke(null));
        int uid = Integer.parseInt(args[0]);
        if (context.getPackageManager().getApplicationInfo(args[1], 0).uid != uid) return;
        Object binder = Class.forName("android.os.ServiceManager").getMethod("getService", String.class)
                .invoke(null, "media_projection");
        Object manager = Class.forName("android.media.projection.IMediaProjectionManager$Stub")
                .getMethod("asInterface", IBinder.class).invoke(null, binder);
        int display = Integer.parseInt(args[2]);
        Object projection;
        try {
            // Lineage 22.2 backported the display argument to API 35.
            projection = manager.getClass().getMethod("createProjection", int.class, String.class, int.class,
                    boolean.class, int.class).invoke(manager, uid, args[1], 0, false, display);
        } catch (NoSuchMethodException older) {
            // Never substitute the main display for a different consent target.
            if (android.os.Build.VERSION.SDK_INT != 35 || display != android.view.Display.DEFAULT_DISPLAY) return;
            projection = manager.getClass().getMethod("createProjection", int.class, String.class, int.class,
                    boolean.class).invoke(manager, uid, args[1], 0, false);
        }
        Bundle extras = new Bundle();
        extras.putBinder(EXTRA, ((android.os.IInterface) projection).asBinder());
        context.sendBroadcast(new Intent(args[3]).setPackage("dev.enzim.mobile").putExtras(extras));
        System.exit(0);
    }
}
