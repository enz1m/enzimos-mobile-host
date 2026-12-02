package com.example.compositorapp;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.hardware.Sensor;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;
import android.hardware.SensorManager;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.HashMap;
import java.util.Map;

/**
 * Motion and environment sensors for the phone services (org.enzim.Phone1.Sensors). A sensor
 * only runs while enzim-phoned has it started for some app, at no more than the asked rate
 * (readings are dropped in between, here, so the bridge never carries more than needed).
 * Everything pauses while the screen is off and resumes when it comes back.
 *
 *   sensors.list                       [{kind, name, vendor}] of what this phone has
 *   sensors.start {kind, interval_ms}  readings as "sensor" events
 *   sensors.stop {kind}
 *
 * Kinds: accelerometer, gyroscope, magnetometer, gravity, linear_acceleration, orientation
 * (azimuth / pitch / roll in degrees, from the rotation vector), light (lux), proximity (cm),
 * pressure (hPa), steps (since boot).
 */
final class EnzSensors {
    private static final String TAG = "EnzSensors";

    private static final class Run {
        final String kind;
        final Sensor sensor;
        final long intervalMs;
        long lastEmit;
        SensorEventListener listener;

        Run(String kind, Sensor sensor, long intervalMs) {
            this.kind = kind;
            this.sensor = sensor;
            this.intervalMs = intervalMs;
        }
    }

    private static final Map<String, Run> sRunning = new HashMap<>();
    private static BroadcastReceiver sScreen;
    private static boolean sScreenOff;

    private EnzSensors() {}

    private static final String[] KINDS = {
        "accelerometer", "gyroscope", "magnetometer", "gravity", "linear_acceleration",
        "orientation", "light", "proximity", "pressure", "steps",
    };

    private static int type(String kind) {
        switch (kind) {
            case "accelerometer": return Sensor.TYPE_ACCELEROMETER;
            case "gyroscope": return Sensor.TYPE_GYROSCOPE;
            case "magnetometer": return Sensor.TYPE_MAGNETIC_FIELD;
            case "gravity": return Sensor.TYPE_GRAVITY;
            case "linear_acceleration": return Sensor.TYPE_LINEAR_ACCELERATION;
            case "orientation": return Sensor.TYPE_ROTATION_VECTOR;
            case "light": return Sensor.TYPE_LIGHT;
            case "proximity": return Sensor.TYPE_PROXIMITY;
            case "pressure": return Sensor.TYPE_PRESSURE;
            case "steps": return Sensor.TYPE_STEP_COUNTER;
            default: return -1;
        }
    }

    static synchronized JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        SensorManager sm = c.getSystemService(SensorManager.class);
        if (sm == null) return EnzServices.fail("no sensor service");
        switch (what) {
            case "list": {
                JSONArray a = new JSONArray();
                for (String k : KINDS) {
                    Sensor s = sm.getDefaultSensor(type(k));
                    if (s == null) continue;
                    JSONObject o = new JSONObject();
                    o.put("kind", k);
                    o.put("name", s.getName());
                    o.put("vendor", s.getVendor());
                    a.put(o);
                }
                JSONObject o = EnzServices.ok();
                o.put("sensors", a);
                return o;
            }
            case "start": {
                String kind = r.optString("kind");
                int t = type(kind);
                if (t < 0) return EnzServices.fail("unknown sensor " + kind);
                Sensor s = sm.getDefaultSensor(t);
                if (s == null) return EnzServices.fail("this phone has no " + kind + " sensor");
                long interval = Math.max(20L, r.optLong("interval_ms", 200L));
                stopOne(sm, kind);
                Run run = new Run(kind, s, interval);
                sRunning.put(kind, run);
                watchScreen(c);
                if (!sScreenOff) register(sm, run);
                Log.i(TAG, kind + " every " + interval + " ms");
                return EnzServices.ok();
            }
            case "stop": {
                stopOne(sm, r.optString("kind"));
                if (sRunning.isEmpty()) unwatchScreen(c);
                return EnzServices.ok();
            }
            default:
                return EnzServices.fail("unknown sensors op " + what);
        }
    }

    private static void register(SensorManager sm, Run run) {
        final float[] rot = new float[9];
        final float[] ori = new float[3];
        run.listener = new SensorEventListener() {
            @Override
            public void onSensorChanged(SensorEvent e) {
                long now = System.currentTimeMillis();
                // proximity / steps change rarely: always pass; the rest at the asked rate
                boolean onChange = run.sensor.getReportingMode() == Sensor.REPORTING_MODE_ON_CHANGE;
                if (!onChange && now - run.lastEmit < run.intervalMs) return;
                run.lastEmit = now;
                try {
                    JSONArray v = new JSONArray();
                    if (run.kind.equals("orientation")) {
                        SensorManager.getRotationMatrixFromVector(rot, e.values);
                        SensorManager.getOrientation(rot, ori);
                        for (int i = 0; i < 3; i++) {
                            double deg = Math.toDegrees(ori[i]);
                            if (i == 0 && deg < 0) deg += 360.0;
                            v.put(deg);
                        }
                    } else {
                        int n = Math.min(e.values.length, 3);
                        for (int i = 0; i < n; i++) v.put((double) e.values[i]);
                    }
                    JSONObject ev = new JSONObject();
                    ev.put("kind", "sensor");
                    ev.put("sensor", run.kind);
                    ev.put("values", v);
                    ev.put("time_ms", now);
                    EnzServices.emit(ev);
                } catch (Exception ignored) {
                }
            }

            @Override
            public void onAccuracyChanged(Sensor s, int a) {}
        };
        // The hardware may batch up to the interval: fewer wakeups for slow readers
        int periodUs = (int) Math.min(Integer.MAX_VALUE, run.intervalMs * 1000L);
        sm.registerListener(run.listener, run.sensor, periodUs, periodUs, EnzServices.handler());
    }

    private static void unregister(SensorManager sm, Run run) {
        if (run.listener != null) {
            sm.unregisterListener(run.listener);
            run.listener = null;
        }
    }

    private static void stopOne(SensorManager sm, String kind) {
        Run run = sRunning.remove(kind);
        if (run != null) {
            unregister(sm, run);
            Log.i(TAG, kind + " stopped");
        }
    }

    /** Screen off: everything pauses (a pocket is no place for a compass); on: resumes */
    private static void watchScreen(Context c) {
        if (sScreen != null) return;
        sScreen = new BroadcastReceiver() {
            @Override
            public void onReceive(Context ctx, Intent i) {
                synchronized (EnzSensors.class) {
                    SensorManager sm = ctx.getSystemService(SensorManager.class);
                    if (sm == null) return;
                    sScreenOff = Intent.ACTION_SCREEN_OFF.equals(i.getAction());
                    for (Run run : sRunning.values()) {
                        if (sScreenOff) unregister(sm, run);
                        else if (run.listener == null) register(sm, run);
                    }
                }
            }
        };
        IntentFilter f = new IntentFilter(Intent.ACTION_SCREEN_OFF);
        f.addAction(Intent.ACTION_SCREEN_ON);
        c.registerReceiver(sScreen, f, null, EnzServices.handler());
    }

    private static void unwatchScreen(Context c) {
        if (sScreen != null) {
            try {
                c.unregisterReceiver(sScreen);
            } catch (Exception ignored) {
            }
            sScreen = null;
            sScreenOff = false;
        }
    }
}
