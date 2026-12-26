package dev.enzim.mobile;

import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.os.BatteryManager;

import org.json.JSONObject;

import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * Battery care for Settings → Battery: the battery's health (its full charge now against its
 * design) and LineageOS's charging control (adaptive: full by the morning; or a fixed limit), where
 * the phone has it (the `lineagehealth` service and its charging-control HAL).
 *
 *   battery.care                               {supported, enabled, mode, limit, health_pct, cycles}
 *   battery.care_set {enabled, mode, limit}    mode 1 adaptive, 3 limit; limit 70-100
 */
final class EnzBattery {
    private EnzBattery() {}

    /** The battery as Android has it: its level in percent, + 256 while it charges or is full; -1 unknown */
    static int state(Context c) {
        if (c == null) return -1;
        Intent b = c.registerReceiver(null, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
        if (b == null) return -1;
        int level = b.getIntExtra(BatteryManager.EXTRA_LEVEL, -1), scale = b.getIntExtra(BatteryManager.EXTRA_SCALE, 100);
        if (level < 0 || scale <= 0) return -1;
        int status = b.getIntExtra(BatteryManager.EXTRA_STATUS, 0);
        boolean charging = status == BatteryManager.BATTERY_STATUS_CHARGING || status == BatteryManager.BATTERY_STATUS_FULL;
        return Math.min(100, Math.round(level * 100f / scale)) + (charging ? 256 : 0);
    }

    private static int num(String text, String key, int fallback) {
        Matcher m = Pattern.compile(Pattern.quote(key) + "\\s*:?\\s*(-?\\d+)").matcher(text);
        return m.find() ? Integer.parseInt(m.group(1)) : fallback;
    }

    static JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        switch (what) {
            case "care": {
                String health = EnzApps.root("dumpsys lineagehealth", 8)[0];
                String battery = EnzApps.root("dumpsys battery", 8)[0];
                String cycles = EnzApps.root("cat /sys/class/power_supply/battery/cycle_count", 4)[0].trim();
                JSONObject o = EnzServices.ok();
                boolean supported = health.contains("ChargingControlController");
                o.put("supported", supported);
                o.put("enabled", health.matches("(?s).*Enabled:\\s*true.*"));
                o.put("mode", num(health, "Mode", 1));
                o.put("limit", num(health, "Limit", 80));
                int max = num(battery, "Maximum capacity", 0), design = num(battery, "Design capacity", 0);
                if (max > 0 && design > 0) o.put("health_pct", Math.min(100, Math.round(max * 100f / design)));
                if (cycles.matches("\\d+") && !cycles.equals("0")) o.put("cycles", Integer.parseInt(cycles));
                return o;
            }
            case "care_set": {
                int mode = r.optInt("mode", 1);
                int limit = Math.max(70, Math.min(100, r.optInt("limit", 80)));
                if (mode != 1 && mode != 3) return EnzServices.fail("unknown mode");
                String put = "content insert --uri content://lineagesettings/system --bind name:s:%s --bind value:s:%s";
                String cmd = String.format(put, "charging_control_enabled", r.optBoolean("enabled") ? "1" : "0")
                        + " && " + String.format(put, "charging_control_mode", String.valueOf(mode))
                        + " && " + String.format(put, "charging_control_charging_limit", String.valueOf(limit));
                String[] res = EnzApps.root(cmd, 10);
                if (!res[1].trim().isEmpty() && !res[1].contains("WARNING")) return EnzServices.fail(res[1].trim());
                return handle(c, "care", r);
            }
            default:
                return EnzServices.fail("unknown battery op " + what);
        }
    }
}
