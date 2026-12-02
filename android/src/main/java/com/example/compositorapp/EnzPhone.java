package com.example.compositorapp;

import android.app.usage.NetworkStats;
import android.app.usage.NetworkStatsManager;
import android.content.Context;
import android.net.ConnectivityManager;
import android.net.Uri;
import android.os.Bundle;
import android.os.PersistableBundle;
import android.telecom.PhoneAccountHandle;
import android.telecom.TelecomManager;
import android.telephony.CarrierConfigManager;
import android.telephony.SignalStrength;
import android.telephony.SubscriptionInfo;
import android.telephony.SubscriptionManager;
import android.telephony.TelephonyManager;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.lang.reflect.Method;
import java.util.Calendar;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

/**
 * SIMs, calls, texts and mobile data for the shell's Settings (SIMs & mobile network) and its
 * Phone app: what our app may read. Changes need privileges our app doesn't have: they run as
 * root through {@link EnzPhoneRoot} (see the bridge's set_sim_setting).
 */
public final class EnzPhone {
    private static final String TAG = "EnzPhone";

    private EnzPhone() {}

    // Network type families (TelephonyManager.NETWORK_TYPE_BITMASK_*)
    private static final long NR = 1L << 19;
    private static final long LTE = (1L << 12) | (1L << 18);
    private static final long G3 = (1L << 2) | (1L << 7) | (1L << 8) | (1L << 9) | (1L << 14)
            | (1L << 16) | (1L << 3) | (1L << 4) | (1L << 5) | (1L << 6) | (1L << 11) | (1L << 13);
    private static final long G2 = (1L << 15) | (1L << 0) | (1L << 1) | (1L << 10);
    private static final long ALL = NR | LTE | G3 | G2;

    /** Everything Settings shows, as JSON (see bridge MobileInfo) */
    static String infoJson(Context ctx) {
        JSONObject root = new JSONObject();
        try {
            SubscriptionManager sm = ctx.getSystemService(SubscriptionManager.class);
            TelephonyManager tm = ctx.getSystemService(TelephonyManager.class);
            List<SubscriptionInfo> active = sm.getActiveSubscriptionInfoList();
            Set<Integer> activeIds = new HashSet<>();
            if (active != null) for (SubscriptionInfo si : active) activeIds.add(si.getSubscriptionId());
            // Disabled SIMs too (to turn them back on)
            List<SubscriptionInfo> all = null;
            try {
                @SuppressWarnings("unchecked")
                List<SubscriptionInfo> l = (List<SubscriptionInfo>) call(sm, "getAvailableSubscriptionInfoList", new Class[]{});
                all = l;
            } catch (Exception ignored) {}
            if (all == null) all = active;

            JSONArray sims = new JSONArray();
            if (all != null) {
                for (SubscriptionInfo si : all) {
                    if (si.isEmbedded() && !activeIds.contains(si.getSubscriptionId())) continue;
                    sims.put(simJson(ctx, sm, tm, si, activeIds.contains(si.getSubscriptionId())));
                }
            }
            root.put("sims", sims);
            root.put("default_data", SubscriptionManager.getDefaultDataSubscriptionId());
            root.put("default_voice", SubscriptionManager.getDefaultVoiceSubscriptionId());
            root.put("default_sms", SubscriptionManager.getDefaultSmsSubscriptionId());
            boolean dataOn = false;
            try {
                dataOn = tm.createForSubscriptionId(SubscriptionManager.getDefaultDataSubscriptionId()).isDataEnabled();
            } catch (Exception ignored) {}
            root.put("data_enabled", dataOn);
            root.put("sms_app", EnzSms.isDefaultSmsApp(ctx));
        } catch (Exception e) {
            Log.w(TAG, "infoJson: " + e);
        }
        return root.toString();
    }

    private static JSONObject simJson(Context ctx, SubscriptionManager sm, TelephonyManager tm,
                                      SubscriptionInfo si, boolean enabled) throws Exception {
        int id = si.getSubscriptionId();
        TelephonyManager t = tm.createForSubscriptionId(id);
        JSONObject o = new JSONObject();
        o.put("sub_id", id);
        o.put("slot", si.getSimSlotIndex());
        o.put("name", String.valueOf(si.getDisplayName()));
        o.put("enabled", enabled);
        String carrier = "";
        try {
            carrier = t.getNetworkOperatorName();
        } catch (Exception ignored) {}
        if (carrier == null || carrier.isEmpty()) carrier = String.valueOf(si.getCarrierName());
        o.put("carrier", carrier);
        String number = "";
        try {
            number = sm.getPhoneNumber(id);
        } catch (Exception ignored) {}
        o.put("number", number == null ? "" : number);
        if (!enabled) return o;

        try { o.put("roaming_allowed", t.isDataRoamingEnabled()); } catch (Exception ignored) {}
        try { o.put("roaming_now", t.isNetworkRoaming()); } catch (Exception ignored) {}
        try {
            SignalStrength ss = t.getSignalStrength();
            o.put("signal", ss == null ? -1 : ss.getLevel());
        } catch (Exception ignored) {}
        try { o.put("network", networkLabel(t.getDataNetworkType())); } catch (Exception ignored) {}

        // Preferred network type
        long supported = ALL;
        try {
            Object r = TelephonyManager.class.getMethod("getSupportedRadioAccessFamily").invoke(t);
            if (r instanceof Long && (Long) r != 0) supported = (Long) r;
        } catch (Exception ignored) {}
        o.put("has_5g", (supported & NR) != 0);
        // pref_network: read as root by the bridge (needs a privileged permission)

        // 4G calling / Wi-Fi calling (only where the carrier offers them)
        PersistableBundle cc = null;
        try {
            cc = ctx.getSystemService(CarrierConfigManager.class).getConfigForSubId(id);
        } catch (Exception ignored) {}
        boolean volteAvail = cc != null && cc.getBoolean(CarrierConfigManager.KEY_CARRIER_VOLTE_AVAILABLE_BOOL)
                && cc.getBoolean(CarrierConfigManager.KEY_EDITABLE_ENHANCED_4G_LTE_BOOL, true);
        boolean wfcAvail = cc != null && cc.getBoolean(CarrierConfigManager.KEY_CARRIER_WFC_IMS_AVAILABLE_BOOL);
        o.put("volte_available", volteAvail);
        o.put("wfc_available", wfcAvail);
        // volte / wfc state: read as root by the bridge (needs a privileged permission)

        // Mobile data used this month
        try {
            Calendar c = Calendar.getInstance();
            c.set(Calendar.DAY_OF_MONTH, 1);
            c.set(Calendar.HOUR_OF_DAY, 0);
            c.set(Calendar.MINUTE, 0);
            c.set(Calendar.SECOND, 0);
            c.set(Calendar.MILLISECOND, 0);
            NetworkStatsManager ns = ctx.getSystemService(NetworkStatsManager.class);
            NetworkStats.Bucket b = ns.querySummaryForDevice(ConnectivityManager.TYPE_MOBILE,
                    t.getSubscriberId(), c.getTimeInMillis(), System.currentTimeMillis());
            if (b != null) o.put("data_used", b.getRxBytes() + b.getTxBytes());
        } catch (Exception e) {
            Log.w(TAG, "data usage: " + e);
        }
        return o;
    }

    private static String networkLabel(int type) {
        switch (type) {
            case TelephonyManager.NETWORK_TYPE_NR: return "5G";
            case TelephonyManager.NETWORK_TYPE_LTE: return "4G";
            case TelephonyManager.NETWORK_TYPE_HSPAP:
            case TelephonyManager.NETWORK_TYPE_HSPA:
            case TelephonyManager.NETWORK_TYPE_HSDPA:
            case TelephonyManager.NETWORK_TYPE_HSUPA:
            case TelephonyManager.NETWORK_TYPE_UMTS:
            case TelephonyManager.NETWORK_TYPE_TD_SCDMA: return "3G";
            case TelephonyManager.NETWORK_TYPE_EDGE:
            case TelephonyManager.NETWORK_TYPE_GPRS:
            case TelephonyManager.NETWORK_TYPE_GSM: return "2G";
            case TelephonyManager.NETWORK_TYPE_UNKNOWN: return "";
            default: return "";
        }
    }

    private static Object call(Object target, String name, Class<?>[] types, Object... args) throws Exception {
        Method m = target.getClass().getMethod(name, types);
        return m.invoke(target, args);
    }

    /**
     * Place a call from SIM `subId` through Telecom (our InCallService / call screen shows it).
     * "" when placed, else the error (the caller falls back to the plain CALL intent).
     */
    static String placeCall(Context ctx, int subId, String number) {
        try {
            TelecomManager tc = ctx.getSystemService(TelecomManager.class);
            TelephonyManager tm = ctx.getSystemService(TelephonyManager.class);
            Bundle extras = new Bundle();
            if (subId >= 0) {
                for (PhoneAccountHandle h : tc.getCallCapablePhoneAccounts()) {
                    if (tm.getSubscriptionId(h) == subId) {
                        extras.putParcelable(TelecomManager.EXTRA_PHONE_ACCOUNT_HANDLE, h);
                        break;
                    }
                }
            }
            tc.placeCall(Uri.fromParts("tel", number, null), extras);
            Log.i(TAG, "call placed from sub " + subId);
            return "";
        } catch (Exception e) {
            Log.w(TAG, "placeCall: " + e);
            return String.valueOf(e.getMessage());
        }
    }
}
