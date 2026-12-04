package com.example.compositorapp;

import android.bluetooth.BluetoothAdapter;
import android.bluetooth.BluetoothManager;
import android.bluetooth.le.AdvertiseCallback;
import android.bluetooth.le.AdvertiseData;
import android.bluetooth.le.AdvertiseSettings;
import android.bluetooth.le.BluetoothLeAdvertiser;
import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelUuid;
import android.util.Log;

import org.json.JSONObject;

/**
 * Quick Share's wake-up signal (the shell's share sheet, quickshare.rs): Android phones nearby
 * show themselves on the network only after this Bluetooth LE advertisement, so it runs while
 * the sheet looks for them (two minutes at most). Bluetooth off: nothing is sent, nothing changes.
 *
 *   nearby.wake {on}    start / stop the advertisement
 */
final class EnzNearby {
    private static final String TAG = "EnzNearby";
    private static final ParcelUuid SERVICE = ParcelUuid.fromString("0000fe2c-0000-1000-8000-00805f9b34fb");
    /** The service data Quick Share listens for (as rquickshare sends it) */
    private static final byte[] DATA = {
        (byte) 252, 18, (byte) 142, 1, 66, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        (byte) 191, 45, 91, (byte) 160, (byte) 225, (byte) 216, 117, 36, (byte) 202, 0,
    };
    private static final long MAX_MS = 120_000;

    private static BluetoothLeAdvertiser advertiser;
    private static AdvertiseCallback callback;
    private static final Handler main = new Handler(Looper.getMainLooper());
    private static final Runnable timeout = EnzNearby::stop;

    private EnzNearby() {}

    static JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        if (!what.equals("wake")) return EnzServices.fail("unknown nearby op " + what);
        if (!r.optBoolean("on")) {
            stop();
            return EnzServices.ok();
        }
        BluetoothManager bm = c.getSystemService(BluetoothManager.class);
        BluetoothAdapter ad = bm == null ? null : bm.getAdapter();
        if (ad == null || !ad.isEnabled()) return EnzServices.fail("Bluetooth is off");
        BluetoothLeAdvertiser adv = ad.getBluetoothLeAdvertiser();
        if (adv == null) return EnzServices.fail("no Bluetooth LE advertising");
        synchronized (EnzNearby.class) {
            main.removeCallbacks(timeout);
            main.postDelayed(timeout, MAX_MS);
            if (callback != null) return EnzServices.ok();
            AdvertiseSettings settings = new AdvertiseSettings.Builder()
                    .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_LOW_LATENCY)
                    .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_MEDIUM)
                    .setConnectable(false)
                    .build();
            AdvertiseData data = new AdvertiseData.Builder()
                    .addServiceData(SERVICE, DATA)
                    .setIncludeDeviceName(false)
                    .build();
            callback = new AdvertiseCallback() {
                @Override
                public void onStartFailure(int code) {
                    Log.w(TAG, "advertising didn't start: " + code);
                    synchronized (EnzNearby.class) {
                        callback = null;
                        advertiser = null;
                    }
                }
            };
            advertiser = adv;
            adv.startAdvertising(settings, data, callback);
        }
        return EnzServices.ok();
    }

    private static synchronized void stop() {
        main.removeCallbacks(timeout);
        if (advertiser != null && callback != null) {
            try {
                advertiser.stopAdvertising(callback);
            } catch (Throwable t) {
                Log.w(TAG, "stop: " + t);
            }
        }
        advertiser = null;
        callback = null;
    }
}
