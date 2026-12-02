package com.example.compositorapp;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;
import android.util.Log;

import java.util.HashSet;
import java.util.Set;

/**
 * While Linux apps use the camera or microphone (EnzMic, the camera stream, video recording),
 * this foreground service keeps that access alive with the screen off (Android cuts capture
 * for apps that aren't in front unless such a service runs). It shows an ongoing "in use"
 * notification, and stops as soon as nothing captures any more.
 */
public final class EnzCaptureService extends Service {
    private static final String TAG = "EnzCapture";
    private static final String CHANNEL = "capture";
    private static final Set<String> sUses = new HashSet<>();

    /** `what` ("mic", "camera", "recording") starts / stops being in use */
    static synchronized void use(Context c, String what, boolean on) {
        boolean before = !sUses.isEmpty();
        if (on) sUses.add(what); else sUses.remove(what);
        boolean after = !sUses.isEmpty();
        try {
            Intent i = new Intent(c, EnzCaptureService.class);
            if (after) {
                // (re)start: updates the notification text / types too
                c.startForegroundService(i);
            } else if (before) {
                c.stopService(i);
            }
        } catch (Exception e) {
            // e.g. not allowed right now (started with the screen off): capture still works
            // while the phone is in use
            Log.w(TAG, "capture service: " + e);
        }
    }

    private static synchronized Set<String> uses() {
        return new HashSet<>(sUses);
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        Set<String> u = uses();
        boolean mic = u.contains("mic") || u.contains("recording");
        boolean cam = u.contains("camera") || u.contains("recording");
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null && nm.getNotificationChannel(CHANNEL) == null) {
            NotificationChannel ch = new NotificationChannel(CHANNEL, "Camera and microphone in use", NotificationManager.IMPORTANCE_LOW);
            ch.setShowBadge(false);
            nm.createNotificationChannel(ch);
        }
        String what = cam && mic ? "Camera and microphone" : cam ? "Camera" : "Microphone";
        Notification n = new Notification.Builder(this, CHANNEL)
                .setSmallIcon(android.R.drawable.ic_btn_speak_now)
                .setContentTitle(what + " in use")
                .setContentText("A Linux app is using the " + (cam && mic ? "camera and microphone" : cam ? "camera" : "microphone"))
                .setOngoing(true)
                .build();
        int types = 0;
        if (Build.VERSION.SDK_INT >= 30) {
            if (mic) types |= ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE;
            if (cam) types |= ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA;
        }
        try {
            if (Build.VERSION.SDK_INT >= 29) startForeground(0x4341, n, types);
            else startForeground(0x4341, n);
        } catch (Exception e) {
            Log.w(TAG, "startForeground: " + e);
            stopSelf();
        }
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
