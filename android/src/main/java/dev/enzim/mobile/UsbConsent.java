package dev.enzim.mobile;

import android.app.AlertDialog;
import android.app.PendingIntent;
import android.content.ComponentName;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.content.pm.ResolveInfo;
import android.hardware.usb.UsbAccessory;
import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbManager;
import android.os.Bundle;
import android.os.Looper;
import java.util.ArrayList;
import org.json.JSONObject;

public final class UsbConsent extends SystemConsent {
    private PendingIntent reply;
    private UsbDevice device;
    private UsbAccessory accessory;
    private ComponentName target;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        Intent i = getIntent();
        Object extra = i.getExtras() == null ? null : i.getExtras().get(Intent.EXTRA_INTENT);
        if (extra instanceof PendingIntent) reply = (PendingIntent) extra;
        Intent attach = extra instanceof Intent ? (Intent) extra : i;
        device = attach.getParcelableExtra(UsbManager.EXTRA_DEVICE);
        accessory = attach.getParcelableExtra(UsbManager.EXTRA_ACCESSORY);
        if (getSystemService(android.app.KeyguardManager.class).isKeyguardLocked()) { answer(null); return; }
        if ((device == null) == (accessory == null)) { answer(null); return; }
        if (reply != null) {
            String pkg = i.getStringExtra("android.hardware.usb.extra.PACKAGE");
            if (pkg == null) pkg = i.getStringExtra("package");
            ask(pkg, i.getIntExtra("android.intent.extra.UID", -1));
            return;
        }
        ResolveInfo single = i.getParcelableExtra("rinfo");
        if (single != null) { choose(single.activityInfo); return; }
        ArrayList<ResolveInfo> list = i.getParcelableArrayListExtra("rlist");
        if (list == null || list.isEmpty()) { finish(); return; }
        String[] names = new String[list.size()];
        for (int n = 0; n < names.length; n++) names[n] = list.get(n).activityInfo.packageName;
        new AlertDialog.Builder(this).setTitle("Open USB device with")
                .setItems(names, (d, n) -> choose(list.get(n).activityInfo))
                .setOnCancelListener(d -> answer(null)).show();
    }

    private void choose(ActivityInfo info) {
        target = new ComponentName(info.packageName, info.name);
        ask(info.packageName, info.applicationInfo.uid);
    }

    private void ask(String pkg, int uid) {
        if (pkg == null || uid < 0 || uid >= 100000) { answer(null); return; }
        try {
            JSONObject request = new JSONObject().put("usb", true).put("pkg", pkg).put("uid", uid);
            String name;
            if (device != null) {
                name = device.getProductName();
                request.put("device", device.getDeviceName()).put("vendor", device.getVendorId())
                        .put("product", device.getProductId());
            } else {
                name = accessory.getModel();
                request.put("model", name).put("manufacturer", accessory.getManufacturer());
            }
            confirm("Allow USB access?", pkg + " will have access until you disconnect the device. "
                    + "This may include audio or video capture.\n\n" + (name == null ? "USB device" : name), request);
        } catch (Exception e) { answer(null); }
    }

    @Override void complete(boolean granted) {
        Intent data = new Intent();
        if (device != null) data.setAction(UsbManager.ACTION_USB_DEVICE_ATTACHED).putExtra(UsbManager.EXTRA_DEVICE, device);
        else data.setAction(UsbManager.ACTION_USB_ACCESSORY_ATTACHED).putExtra(UsbManager.EXTRA_ACCESSORY, accessory);
        try {
            if (reply != null) reply.send(this, 0, data.setAction(null).putExtra(UsbManager.EXTRA_PERMISSION_GRANTED, granted));
            else if (granted && target != null) startActivity(data.setComponent(target).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        } catch (Exception ignored) {}
    }

    static void grant(JSONObject r) throws Exception {
        Looper.prepareMainLooper();
        Class<?> thread = Class.forName("android.app.ActivityThread");
        android.content.Context context = (android.content.Context) thread.getMethod("getSystemContext")
                .invoke(thread.getMethod("systemMain").invoke(null));
        String pkg = r.getString("pkg");
        int uid = r.getInt("uid");
        if (context.getPackageManager().getApplicationInfo(pkg, 0).uid != uid) throw new SecurityException();
        Object usb = service("usb", "android.hardware.usb.IUsbManager");
        Class<?> c = usb.getClass();
        if (r.has("device")) {
            Bundle devices = new Bundle();
            c.getMethod("getDeviceList", Bundle.class).invoke(usb, devices);
            UsbDevice dev = devices.getParcelable(r.getString("device"));
            if (dev == null || dev.getVendorId() != r.getInt("vendor")
                    || dev.getProductId() != r.getInt("product")) throw new SecurityException();
            try {
                c.getMethod("grantDevicePermission", UsbDevice.class, String.class, int.class, boolean.class)
                        .invoke(usb, dev, pkg, uid, false);
            } catch (NoSuchMethodException older) {
                c.getMethod("grantDevicePermission", UsbDevice.class, int.class).invoke(usb, dev, uid);
            }
        } else {
            UsbAccessory acc = (UsbAccessory) c.getMethod("getCurrentAccessory").invoke(usb);
            if (acc == null || !r.getString("model").equals(acc.getModel())
                    || !r.getString("manufacturer").equals(acc.getManufacturer())) throw new SecurityException();
            try {
                c.getMethod("grantAccessoryPermission", UsbAccessory.class, String.class, int.class).invoke(usb, acc, pkg, uid);
            } catch (NoSuchMethodException older) {
                c.getMethod("grantAccessoryPermission", UsbAccessory.class, int.class).invoke(usb, acc, uid);
            }
        }
    }
}
