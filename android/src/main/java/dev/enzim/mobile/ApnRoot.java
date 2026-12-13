package dev.enzim.mobile;

import android.content.ContentResolver;
import android.content.AttributionSource;
import android.os.Bundle;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.os.Looper;
import android.os.PersistableBundle;
import android.telephony.CarrierConfigManager;
import android.telephony.SubscriptionManager;
import android.telephony.TelephonyManager;

import org.json.JSONArray;
import org.json.JSONObject;
import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.util.Arrays;
import java.util.Locale;

import static android.telephony.CarrierConfigManager.*;

/** One Settings request through app_process. Only accept rows returned for this active SIM. */
public final class ApnRoot {
    private static final String BASE = "content://telephony/carriers";
    private static final String[] FIELDS = {"name", "apn", "proxy", "port", "mmsc", "mmsproxy",
            "mmsport", "mcc", "mnc", "authtype", "type", "protocol", "roaming_protocol"};
    private final Provider resolver;
    private final String numeric;
    private final PersistableBundle config;
    private final Uri list, preferred, restore;
    private String mvnoType, mvnoData;

    public static void main(String[] args) {
        try {
            JSONObject request = new JSONObject(new BufferedReader(new InputStreamReader(System.in)).readLine());
            Looper.prepareMainLooper();
            // app_process starts outside Zygote, without the telephony service registry.
            Class<?> manager = Class.forName("android.os.TelephonyServiceManager");
            Class.forName("android.telephony.TelephonyFrameworkInitializer")
                    .getMethod("setTelephonyServiceManager", manager).invoke(null, manager.getConstructor().newInstance());
            Class<?> thread = Class.forName("android.app.ActivityThread");
            Context context = (Context) thread.getMethod("getSystemContext")
                    .invoke(thread.getMethod("systemMain").invoke(null));
            try (Provider resolver = new Provider()) {
                System.out.println(new ApnRoot(context, request.getInt("sub"), resolver).run(request));
            }
        } catch (Throwable ignored) {
            // Provider exceptions may contain the entire ContentValues.
            System.out.println("{\"error\":\"Could not access APNs. Check the SIM and try again.\"}");
        }
        System.exit(0);
    }

    private ApnRoot(Context context, int sub, Provider resolver) {
        if (sub < 0 || !context.getSystemService(SubscriptionManager.class).isActiveSubscriptionId(sub))
            throw new IllegalArgumentException();
        numeric = context.getSystemService(TelephonyManager.class).createForSubscriptionId(sub).getSimOperator();
        if (!numeric.matches("[0-9]{5,6}")) throw new IllegalArgumentException();
        config = context.getSystemService(CarrierConfigManager.class).getConfigForSubId(sub);
        this.resolver = resolver;
        // TelephonyProvider matches SPN, IMSI, GID and ICCID and handles the MNO fallback.
        list = Uri.parse(BASE + "/sim_apn_list/filtered/subId/" + sub);
        preferred = Uri.parse(BASE + "/preferapn/subId/" + sub);
        restore = Uri.parse(BASE + "/restore/subId/" + sub);
    }

    private static String value(Cursor c, String key) {
        String s = c.getString(c.getColumnIndexOrThrow(key));
        return s == null ? "" : s;
    }

    private boolean locked(String types) {
        String[] fields = config.getStringArray(KEY_READ_ONLY_APN_FIELDS_STRING_ARRAY);
        if (fields != null) {
            for (String field : fields) if (!field.isEmpty()) return true;
        }
        String[] blocked = config.getStringArray(KEY_READ_ONLY_APN_TYPES_STRING_ARRAY);
        if (blocked == null) return false;
        for (String t : blocked)
            if (!t.isEmpty() && ("*".equals(t) || types.isEmpty() || has(types, "*") || has(types, t))) return true;
        return false;
    }

    private static boolean has(String types, String type) {
        return Arrays.asList(types.replace(" ", "").toLowerCase(Locale.ROOT).split(",")).contains(type.toLowerCase(Locale.ROOT));
    }

    private long preferredId() throws Exception {
        try (Cursor c = resolver.query(preferred, new String[]{"_id"}, null, null, null)) {
            return c.moveToFirst() ? c.getLong(0) : -1;
        }
    }

    private JSONArray rows() throws Exception {
        JSONArray result = new JSONArray();
        try (Cursor c = resolver.query(list, null, "numeric=?",
                new String[]{numeric}, "name ASC")) {
            while (c.moveToNext()) {
                // A hidden IMS profile may be the only source of the matching MVNO rule.
                if (mvnoType == null && !value(c, "mvno_type").isEmpty()) {
                    mvnoType = value(c, "mvno_type");
                    mvnoData = value(c, "mvno_match_data");
                }
                if (!"1".equals(value(c, "user_visible"))) continue;
                String type = value(c, "type");
                if ("ims".equalsIgnoreCase(type) && config.getBoolean(KEY_HIDE_IMS_APN_BOOL)) continue;
                JSONObject row = new JSONObject();
                for (String key : FIELDS) row.put(key, value(c, key));
                boolean enabled = "1".equals(value(c, "carrier_enabled"));
                boolean editable = "1".equals(value(c, "user_editable"))
                        && "1".equals(value(c, "owned_by")) && !locked(type)
                        && !(config.getBoolean(KEY_HIDE_PRESET_APN_DETAILS_BOOL) && "0".equals(value(c, "edited")));
                row.put("id", c.getLong(c.getColumnIndexOrThrow("_id"))).put("enabled", enabled)
                        .put("editable", editable).put("selectable", enabled &&
                                (type.isEmpty() || has(type, "default") || has(type, "*")));
                // Keep stored credentials in Android. Empty inputs preserve them on updates.
                row.put("credentials", !value(c, "user").isEmpty() || !value(c, "password").isEmpty());
                result.put(row);
            }
        }
        return result;
    }

    private static JSONObject error(String message) throws Exception {
        return new JSONObject().put("error", message);
    }

    private JSONObject run(JSONObject q) throws Exception {
        String action = q.getString("action");
        long id = q.optLong("id", -1);
        JSONArray rows = rows();
        JSONObject target = null;
        for (int i = 0; i < rows.length(); i++) {
            JSONObject row = rows.getJSONObject(i);
            if (row.getLong("id") == id) target = row;
        }
        boolean add = config.getBoolean(KEY_ALLOW_ADDING_APNS_BOOL, true) && !locked("default");
        if (!"list".equals(action)) {
            if ("reset".equals(action)) {
                if (resolver.delete(restore) != 1) return error("Could not restore carrier defaults.");
            } else if ("select".equals(action)) {
                if (target == null || !target.getBoolean("selectable")) return error("Choose an enabled data APN.");
                ContentValues choice = new ContentValues();
                choice.put("apn_id", id);
                resolver.write("update", preferred, choice);
                if (preferredId() != id) return error("Could not select this APN.");
            } else {
                if (id == -1 ? !add : target == null || !target.getBoolean("editable"))
                    return error("This APN cannot be changed.");
                Uri item = Uri.parse(BASE + "/" + id);
                if ("delete".equals(action) && target != null) {
                    if (resolver.delete(item) != 1) return error("Could not delete this APN.");
                } else if ("save".equals(action)) {
                    JSONObject data = q.getJSONObject("fields");
                    String problem = save(data, target, item);
                    if (problem != null) return error(problem);
                } else return error("Unknown APN action.");
            }
            rows = rows();
        }
        return new JSONObject().put("rows", rows).put("preferred", preferredId()).put("add", add)
                .put("mcc", numeric.substring(0, 3)).put("mnc", numeric.substring(3));
    }

    private String save(JSONObject data, JSONObject target, Uri item) throws Exception {
        ContentValues v = new ContentValues();
        for (String key : FIELDS) {
            String s = data.optString(key).trim();
            if (s.length() > 255 || s.matches("(?s).*\\p{Cntrl}.*")) return "Check the length and characters in each field.";
            v.put(key, s);
        }
        if (v.getAsString("name").isEmpty() || !v.getAsString("apn").matches("[a-zA-Z0-9_.-]+"))
            return "Enter a name and a valid APN.";
        if (!numeric.equals(v.getAsString("mcc") + v.getAsString("mnc")) || v.getAsString("mcc").length() != 3)
            return "MCC and MNC must match this SIM.";
        v.put("numeric", numeric);
        for (String key : new String[]{"port", "mmsport"}) {
            String s = v.getAsString(key);
            if (!s.isEmpty() && (!s.matches("[0-9]{1,5}") || Integer.parseInt(s) < 1 || Integer.parseInt(s) > 65535))
                return "Ports must be between 1 and 65535.";
        }
        String mmsc = v.getAsString("mmsc");
        if (!mmsc.isEmpty() && (!mmsc.matches("https?://\\S+") || Uri.parse(mmsc).getHost() == null))
            return "Enter a valid HTTP or HTTPS MMSC address.";
        String types = v.getAsString("type").replace(" ", "").toLowerCase(Locale.ROOT);
        if (!types.matches("(\\*|[a-z0-9_]+(,[a-z0-9_]+)*)?") || locked(types))
            return "Check the APN types allowed by your carrier.";
        v.put("type", types);
        if (!v.getAsString("authtype").matches("-1|[0-3]")) return "Choose an authentication type.";
        for (String key : new String[]{"protocol", "roaming_protocol"})
            if (!v.getAsString(key).matches("IP|IPV6|IPV4V6|PPP|NON-IP|UNSTRUCTURED")) return "Choose a protocol.";
        for (String key : new String[]{"user", "password"}) {
            String s = data.optString(key);
            if (s.length() > 255) return "Credentials are too long.";
            if (target == null || !s.isEmpty() || data.optBoolean("clear")) v.put(key, s);
        }
        v.put("carrier_enabled", data.getBoolean("enabled") ? 1 : 0);
        v.put("edited", 1); // Telephony.Carriers.USER_EDITED
        // Android merges conflicts, even when the conflicting row is read-only.
        // Check the endpoint before writing so an edit cannot replace another profile.
        String[] endpoint = {"apn", "proxy", "port", "mmsproxy", "mmsport", "mmsc", "protocol", "roaming_protocol"};
        try (Cursor c = resolver.query(Uri.parse(BASE), null, "numeric=? AND apn=?",
                new String[]{numeric, v.getAsString("apn")}, null)) {
            while (c.moveToNext()) {
                if (target != null && target.getLong("id") == c.getLong(c.getColumnIndexOrThrow("_id"))) continue;
                boolean same = value(c, "carrier_enabled").equals(v.getAsString("carrier_enabled"));
                for (String key : endpoint) same &= value(c, key).equals(v.getAsString(key));
                if (same) return "An APN with these settings already exists.";
            }
        }
        if (target == null) {
            if (mvnoType != null) {
                v.put("mvno_type", mvnoType);
                v.put("mvno_match_data", mvnoData);
            }
            if (resolver.write("insert", Uri.parse(BASE), v) == null) return "Could not add this APN.";
        } else if ((int) resolver.write("update", item, v) != 1) return "Could not update this APN.";
        return null;
    }

    // app_process isn't a registered application. Acquire an external provider as VdHelper does.
    private static final class Provider implements AutoCloseable {
        private final android.os.IBinder token = new android.os.Binder();
        private final AttributionSource source = new AttributionSource.Builder(0).setPackageName("root").build();
        private final Object am, provider;
        private final Class<?> api = Class.forName("android.content.IContentProvider");

        Provider() throws Exception {
            am = Class.forName("android.app.ActivityManager").getMethod("getService").invoke(null);
            Object holder = am.getClass().getMethod("getContentProviderExternal", String.class,
                    int.class, android.os.IBinder.class, String.class).invoke(am, "telephony", 0, token, "APNs");
            provider = holder.getClass().getField("provider").get(holder);
        }

        Cursor query(Uri uri, String[] projection, String where, String[] args, String order) throws Exception {
            Bundle options = new Bundle();
            if (where != null) {
                options.putString(ContentResolver.QUERY_ARG_SQL_SELECTION, where);
                options.putStringArray(ContentResolver.QUERY_ARG_SQL_SELECTION_ARGS, args);
            }
            if (order != null) options.putString(ContentResolver.QUERY_ARG_SQL_SORT_ORDER, order);
            return (Cursor) api.getMethod("query", AttributionSource.class, Uri.class, String[].class,
                    Bundle.class, Class.forName("android.os.ICancellationSignal"))
                    .invoke(provider, source, uri, projection, options, null);
        }

        Object write(String method, Uri uri, ContentValues values) throws Exception {
            return api.getMethod(method, AttributionSource.class, Uri.class, ContentValues.class, Bundle.class)
                    .invoke(provider, source, uri, values, null);
        }

        int delete(Uri uri) throws Exception {
            return (int) api.getMethod("delete", AttributionSource.class, Uri.class, Bundle.class)
                    .invoke(provider, source, uri, null);
        }

        public void close() throws Exception {
            am.getClass().getMethod("removeContentProviderExternalAsUser", String.class,
                    android.os.IBinder.class, int.class).invoke(am, "telephony", token, 0);
        }
    }
}
