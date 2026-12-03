package com.example.compositorapp;

import android.app.NotificationManager;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.database.ContentObserver;
import android.media.AudioManager;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.util.Log;

/**
 * Event-driven Android settings feed for the Linux shell (replaces periodic su/settings/dumpsys
 * polling): volumes, ringer mode, Do Not Disturb, mobile data and screen timeout are pushed to
 * the native bridge whenever Android reports a change.
 */
public final class AndroidSettingsMonitor {
    private static final String TAG = "AndroidSettingsMonitor";
    private static AndroidSettingsMonitor sInstance;

    private static native void onAndroidSettings(String json);

    private final Context mContext;
    private final Handler mHandler = new Handler(Looper.getMainLooper());
    private final Runnable mPush = this::pushNow;
    private boolean mStarted;

    private final ContentObserver mObserver = new ContentObserver(mHandler) {
        @Override
        public void onChange(boolean selfChange, Uri uri) {
            schedulePush();
        }
    };

    private final BroadcastReceiver mReceiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            schedulePush();
        }
    };

    private AndroidSettingsMonitor(Context ctx) {
        mContext = ctx.getApplicationContext();
    }

    public static synchronized AndroidSettingsMonitor getInstance(Context ctx) {
        if (sInstance == null) sInstance = new AndroidSettingsMonitor(ctx);
        return sInstance;
    }

    public void start() {
        if (mStarted) return;
        mStarted = true;
        try {
            mContext.getContentResolver().registerContentObserver(Settings.System.CONTENT_URI, true, mObserver);
            mContext.getContentResolver().registerContentObserver(Settings.Global.CONTENT_URI, true, mObserver);
            mContext.getContentResolver().registerContentObserver(
                    Settings.Secure.getUriFor("night_display_activated"), false, mObserver);
            mContext.getContentResolver().registerContentObserver(
                    Settings.Secure.getUriFor("night_display_color_temperature"), false, mObserver);
            IntentFilter f = new IntentFilter();
            f.addAction("android.media.VOLUME_CHANGED_ACTION");
            f.addAction(AudioManager.RINGER_MODE_CHANGED_ACTION);
            f.addAction(NotificationManager.ACTION_INTERRUPTION_FILTER_CHANGED);
            mContext.registerReceiver(mReceiver, f);
        } catch (Exception e) {
            Log.w(TAG, "register failed: " + e.getMessage());
        }
        schedulePush();
    }

    /** Called by the activity on configuration changes (dark theme, locale, …) */
    public void pushSoon() {
        schedulePush();
    }

    private void schedulePush() {
        // Coalesce bursts (a volume drag fires many events)
        mHandler.removeCallbacks(mPush);
        mHandler.postDelayed(mPush, 60);
    }

    /** Device night-display colour range (framework config), e.g. 2596..4082 K */
    private static int sysInt(String name, int def) {
        try {
            android.content.res.Resources r = android.content.res.Resources.getSystem();
            int id = r.getIdentifier(name, "integer", "android");
            return id != 0 ? r.getInteger(id) : def;
        } catch (Exception e) {
            return def;
        }
    }

    private static int pct(AudioManager am, int stream) {
        int max = Math.max(1, am.getStreamMaxVolume(stream));
        return Math.round(am.getStreamVolume(stream) * 100f / max);
    }

    private void pushNow() {
        try {
            AudioManager am = (AudioManager) mContext.getSystemService(Context.AUDIO_SERVICE);
            NotificationManager nm = (NotificationManager) mContext.getSystemService(Context.NOTIFICATION_SERVICE);
            int ringer = am.getRingerMode();
            String ringerStr = ringer == AudioManager.RINGER_MODE_SILENT ? "silent"
                    : ringer == AudioManager.RINGER_MODE_VIBRATE ? "vibrate" : "normal";
            boolean dnd = nm != null
                    && nm.getCurrentInterruptionFilter() != NotificationManager.INTERRUPTION_FILTER_ALL
                    && nm.getCurrentInterruptionFilter() != NotificationManager.INTERRUPTION_FILTER_UNKNOWN;
            int data = Settings.Global.getInt(mContext.getContentResolver(), "mobile_data", 1);
            int timeoutMs = Settings.System.getInt(mContext.getContentResolver(),
                    Settings.System.SCREEN_OFF_TIMEOUT, 60000);
            String json = "{\"media_volume\":" + pct(am, AudioManager.STREAM_MUSIC)
                    + ",\"ring_volume\":" + pct(am, AudioManager.STREAM_RING)
                    + ",\"alarm_volume\":" + pct(am, AudioManager.STREAM_ALARM)
                    + ",\"notification_volume\":" + pct(am, AudioManager.STREAM_NOTIFICATION)
                    + ",\"call_volume\":" + pct(am, AudioManager.STREAM_VOICE_CALL)
                    + ",\"ringer_mode\":\"" + ringerStr + "\""
                    + ",\"dnd_enabled\":" + dnd
                    + ",\"mobile_data_enabled\":" + (data != 0)
                    + ",\"screen_timeout_sec\":" + Math.max(15, timeoutMs / 1000)
                    + ",\"night_light\":" + (Settings.Secure.getInt(mContext.getContentResolver(),
                            "night_display_activated", 0) != 0)
                    + ",\"night_light_temp\":" + Settings.Secure.getInt(mContext.getContentResolver(),
                            "night_display_color_temperature", 2850)
                    + ",\"android_dark\":" + ((mContext.getResources().getConfiguration().uiMode
                            & android.content.res.Configuration.UI_MODE_NIGHT_MASK)
                            == android.content.res.Configuration.UI_MODE_NIGHT_YES)
                    + ",\"night_light_min\":" + sysInt("config_nightDisplayColorTemperatureMin", 2596)
                    + ",\"night_light_max\":" + sysInt("config_nightDisplayColorTemperatureMax", 4082)
                    + "}";
            onAndroidSettings(json);
        } catch (UnsatisfiedLinkError e) {
            // native lib not ready yet: retry shortly
            mHandler.postDelayed(mPush, 1000);
        } catch (Exception e) {
            Log.w(TAG, "push failed: " + e.getMessage());
        }
    }
}
