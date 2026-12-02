package com.example.compositorapp;

import android.Manifest;
import android.content.Context;
import android.content.pm.PackageManager;
import android.location.Location;
import android.location.LocationListener;
import android.location.LocationManager;
import android.os.Build;
import android.os.Bundle;
import android.util.Log;

import org.json.JSONObject;

/**
 * Location for the phone services (org.enzim.Phone1.Location). Android only tracks while
 * enzim-phoned has asked (an app is listening); `stop` (or no listeners) turns it off, so the
 * GPS costs nothing otherwise.
 *
 *   location.start {interval_ms, precise}   updates as "location" events
 *   location.stop
 *   location.last                           the newest known fix (no tracking needed)
 *   location.status                         {enabled, permitted}
 */
final class EnzLocation {
    private static final String TAG = "EnzLocation";
    private static LocationListener sListener;

    private EnzLocation() {}

    static JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        LocationManager lm = c.getSystemService(LocationManager.class);
        if (lm == null) return EnzServices.fail("no location service");
        boolean permitted = c.checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION)
                == PackageManager.PERMISSION_GRANTED
                || c.checkSelfPermission(Manifest.permission.ACCESS_COARSE_LOCATION)
                == PackageManager.PERMISSION_GRANTED;
        boolean enabled = Build.VERSION.SDK_INT >= 28 ? lm.isLocationEnabled()
                : lm.isProviderEnabled(LocationManager.GPS_PROVIDER);
        switch (what) {
            case "status": {
                JSONObject o = EnzServices.ok();
                o.put("enabled", enabled);
                o.put("permitted", permitted);
                return o;
            }
            case "last": {
                if (!permitted) return EnzServices.fail("location permission not granted");
                Location best = null;
                for (String p : lm.getProviders(true)) {
                    @SuppressWarnings("MissingPermission")
                    Location l = lm.getLastKnownLocation(p);
                    if (l != null && (best == null || l.getTime() > best.getTime())) best = l;
                }
                JSONObject o = EnzServices.ok();
                if (best != null) o.put("fix", toJson(best));
                return o;
            }
            case "start": {
                if (!permitted) return EnzServices.fail("location permission not granted");
                if (!enabled) return EnzServices.fail("location is turned off in Android settings");
                long interval = Math.max(500L, r.optLong("interval_ms", 5000L));
                boolean precise = r.optBoolean("precise", true);
                String provider = pickProvider(lm, precise);
                if (provider == null) return EnzServices.fail("no location provider available");
                stop(lm);
                sListener = new LocationListener() {
                    @Override
                    public void onLocationChanged(Location l) {
                        try {
                            JSONObject ev = toJson(l);
                            ev.put("kind", "location");
                            EnzServices.emit(ev);
                        } catch (Exception ignored) {
                        }
                    }

                    @Override
                    public void onStatusChanged(String p, int s, Bundle b) {}

                    @Override
                    public void onProviderEnabled(String p) {}

                    @Override
                    public void onProviderDisabled(String p) {}
                };
                if (Build.VERSION.SDK_INT >= 31 && provider.equals(LocationManager.FUSED_PROVIDER)) {
                    // fused with a power level: "approximate" stays cheap, "precise" may use GPS
                    android.location.LocationRequest lr = new android.location.LocationRequest.Builder(interval)
                            .setQuality(precise ? android.location.LocationRequest.QUALITY_HIGH_ACCURACY
                                    : android.location.LocationRequest.QUALITY_BALANCED_POWER_ACCURACY)
                            .setMinUpdateIntervalMillis(interval / 2)
                            .build();
                    @SuppressWarnings("MissingPermission")
                    Runnable req = () -> lm.requestLocationUpdates(provider, lr,
                            r2 -> EnzServices.handler().post(r2), sListener);
                    req.run();
                } else {
                    @SuppressWarnings("MissingPermission")
                    Runnable req = () -> lm.requestLocationUpdates(provider, interval, 0f, sListener,
                            EnzServices.handler().getLooper());
                    req.run();
                }
                Log.i(TAG, "tracking via " + provider + " every " + interval + " ms");
                JSONObject o = EnzServices.ok();
                o.put("provider", provider);
                return o;
            }
            case "stop":
                stop(lm);
                return EnzServices.ok();
            default:
                return EnzServices.fail("unknown location op " + what);
        }
    }

    private static void stop(LocationManager lm) {
        if (sListener != null) {
            lm.removeUpdates(sListener);
            sListener = null;
            Log.i(TAG, "tracking stopped");
        }
    }

    /** Fused when there is one (Android 12+: it picks GPS / network itself, and a ROM without
     *  a network-location provider still works); else GPS for precise, network for coarse */
    private static String pickProvider(LocationManager lm, boolean precise) {
        java.util.List<String> on = lm.getProviders(true);
        if (Build.VERSION.SDK_INT >= 31 && on.contains(LocationManager.FUSED_PROVIDER)) return LocationManager.FUSED_PROVIDER;
        if (precise) {
            if (Build.VERSION.SDK_INT >= 31 && on.contains(LocationManager.FUSED_PROVIDER)) return LocationManager.FUSED_PROVIDER;
            if (on.contains(LocationManager.GPS_PROVIDER)) return LocationManager.GPS_PROVIDER;
        }
        if (on.contains(LocationManager.NETWORK_PROVIDER)) return LocationManager.NETWORK_PROVIDER;
        if (Build.VERSION.SDK_INT >= 31 && on.contains(LocationManager.FUSED_PROVIDER)) return LocationManager.FUSED_PROVIDER;
        if (on.contains(LocationManager.GPS_PROVIDER)) return LocationManager.GPS_PROVIDER;
        return on.isEmpty() ? null : on.get(0);
    }

    static JSONObject toJson(Location l) throws Exception {
        JSONObject o = new JSONObject();
        o.put("lat", l.getLatitude());
        o.put("lon", l.getLongitude());
        if (l.hasAltitude()) o.put("alt", l.getAltitude());
        o.put("accuracy", l.hasAccuracy() ? l.getAccuracy() : -1);
        o.put("speed", l.hasSpeed() ? l.getSpeed() : -1);
        o.put("bearing", l.hasBearing() ? l.getBearing() : -1);
        o.put("time_ms", l.getTime());
        o.put("provider", l.getProvider() == null ? "" : l.getProvider());
        return o;
    }
}
