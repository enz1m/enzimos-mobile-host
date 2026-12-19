package dev.enzim.mobile;

import android.content.ContentValues;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.net.Uri;
import android.provider.CallLog;
import android.provider.ContactsContract;
import android.telephony.PhoneNumberUtils;
import android.util.Log;
import org.json.JSONObject;

/**
 * Android apps' calls in the phone's call history (as on an iPhone: "WhatsApp audio" in Recents),
 * and calling back through the app.
 *
 * Telecom logs an app's own (self-managed) calls only when the app asks for it
 * (PhoneAccount.EXTRA_LOG_SELF_MANAGED_CALLS); most don't. enzimOS, the default phone app (which may
 * write the call log), logs the rest: the app's account is on the entry (its component), so the
 * Phone app shows which app the call was in. Calls known from a notification only have no number:
 * the caller's name stands in.
 *
 *   calls.app_callback {package, number, name}   the app and how to call back in it:
 *       {component, uri} — uri the app's own "call" entry of that contact (as the Contacts app
 *       offers "WhatsApp voice call"), "" when there is none (the app then just opens)
 */
final class EnzCallLog {
    private static final String TAG = "EnzCallLog";
    /** The account name on entries enzimOS logs from a call notification (no Telecom account) */
    static final String NOTIFICATION_ACCOUNT = ".EnzNotificationCall";

    private EnzCallLog() {}

    /** Adds an app's call: type CallLog.Calls.*_TYPE, `component` its Telecom account (or app/.EnzNotificationCall) */
    static void add(Context c, String component, String accountId, String number, String name,
                    int type, long date, long durationSec) {
        if (c.checkSelfPermission(android.Manifest.permission.WRITE_CALL_LOG) != PackageManager.PERMISSION_GRANTED) {
            Log.w(TAG, "no WRITE_CALL_LOG: not logged");
            return;
        }
        try {
            ContentValues v = new ContentValues();
            v.put(CallLog.Calls.NUMBER, number == null ? "" : number);
            v.put(CallLog.Calls.CACHED_NAME, name == null ? "" : name);
            v.put(CallLog.Calls.TYPE, type);
            v.put(CallLog.Calls.DATE, date);
            v.put(CallLog.Calls.DURATION, Math.max(0, durationSec));
            // (the app tells of its own missed calls: no second missed-call notification)
            v.put(CallLog.Calls.NEW, 0);
            v.put(CallLog.Calls.IS_READ, 1);
            v.put(CallLog.Calls.NUMBER_PRESENTATION, CallLog.Calls.PRESENTATION_ALLOWED);
            v.put(CallLog.Calls.PHONE_ACCOUNT_COMPONENT_NAME, component);
            v.put(CallLog.Calls.PHONE_ACCOUNT_ID, accountId == null ? "" : accountId);
            c.getContentResolver().insert(CallLog.Calls.CONTENT_URI, v);
            Log.i(TAG, "logged an app call (" + type + ")");
        } catch (Exception e) {
            Log.w(TAG, "log: " + e);
        }
    }

    /** The app behind a call log entry's account: its package, or null for the phone's own calls */
    static String appOfAccount(Context c, String component) {
        if (component == null || component.isEmpty()) return null;
        android.content.ComponentName cn = android.content.ComponentName.unflattenFromString(component);
        String pkg = cn != null ? cn.getPackageName() : component.split("/")[0];
        // the phone's own calls (SIM, IMS) and enzimOS's
        if (pkg.equals("com.android.phone") || pkg.equals(c.getPackageName()) || pkg.startsWith("com.android.server.telecom")) {
            return null;
        }
        return pkg;
    }

    static String label(Context c, String pkg) {
        try {
            PackageManager pm = c.getPackageManager();
            return pm.getApplicationLabel(pm.getApplicationInfo(pkg, 0)).toString();
        } catch (Exception e) {
            return pkg;
        }
    }

    static JSONObject callback(Context c, String pkg, String number, String name) throws Exception {
        if (!EnzApps.validPackage(pkg)) return EnzServices.fail("not an app");
        PackageManager pm = c.getPackageManager();
        Intent launch = pm.getLaunchIntentForPackage(pkg);
        if (launch == null || launch.getComponent() == null) return EnzServices.fail("the app isn't installed");
        JSONObject o = EnzServices.ok();
        o.put("component", launch.getComponent().flattenToShortString());
        long id = callEntry(c, pkg, number, name);
        o.put("uri", id > 0 ? "enzimos-contact-call:" + id : "");
        return o;
    }

    /**
     * The contact's "call" entry the app keeps (a ContactsContract.Data row of the app's own type:
     * vnd.android.cursor.item/vnd.com.whatsapp.voip.call, …), found by number, else by name; -1 none
     */
    private static long callEntry(Context c, String pkg, String number, String name) {
        if (c.checkSelfPermission(android.Manifest.permission.READ_CONTACTS) != PackageManager.PERMISSION_GRANTED) return -1;
        String like = "vnd.android.cursor.item/vnd." + pkg + "%";
        String[] proj = {ContactsContract.Data._ID, ContactsContract.Data.MIMETYPE, ContactsContract.Data.CONTACT_ID,
                ContactsContract.Data.DATA1, ContactsContract.Data.DISPLAY_NAME};
        try (Cursor cur = c.getContentResolver().query(ContactsContract.Data.CONTENT_URI, proj,
                ContactsContract.Data.MIMETYPE + " LIKE ?", new String[] {like}, null)) {
            if (cur == null) return -1;
            long byName = -1;
            while (cur.moveToNext()) {
                String mime = cur.getString(1);
                // its voice-call entry (not a video call or a message entry)
                String m = mime.toLowerCase(java.util.Locale.ROOT);
                if (!m.contains("call") || m.contains("video")) continue;
                String data = cur.getString(3);
                String shown = cur.getString(4);
                if (number != null && !number.isEmpty() && data != null
                        && PhoneNumberUtils.compare(digits(data), number)) {
                    return cur.getLong(0);
                }
                if (byName < 0 && name != null && !name.isEmpty() && name.equals(shown)) byName = cur.getLong(0);
            }
            return byName;
        } catch (Exception e) {
            Log.w(TAG, "call entry: " + e);
            return -1;
        }
    }

    /** "Voice call +353 1 234" / "+3531234@s.whatsapp.net" → its digits */
    private static String digits(String s) {
        StringBuilder b = new StringBuilder();
        for (char ch : s.toCharArray()) {
            if (ch == '@') break;
            if (Character.isDigit(ch) || (ch == '+' && b.length() == 0)) b.append(ch);
        }
        return b.toString();
    }

    /** The VIEW intent for a contact's call entry (EnzLinks: "enzimos-contact-call:<id>"), or null */
    static Intent entryIntent(Context c, long id) {
        Uri uri = android.content.ContentUris.withAppendedId(ContactsContract.Data.CONTENT_URI, id);
        try (Cursor cur = c.getContentResolver().query(uri, new String[] {ContactsContract.Data.MIMETYPE}, null, null, null)) {
            if (cur == null || !cur.moveToFirst()) return null;
            return new Intent(Intent.ACTION_VIEW).setDataAndType(uri, cur.getString(0));
        } catch (Exception e) {
            return null;
        }
    }
}
