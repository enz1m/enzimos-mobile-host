package com.example.compositorapp;

import android.annotation.SuppressLint;
import android.os.IBinder;

import java.lang.reflect.Method;

/**
 * One privileged SIM setting change, run as root through `app_process` (like VdHelper): our app
 * is not a privileged system app, so it lacks MODIFY_PHONE_STATE; root (uid 0) passes Android's
 * permission checks. Talks to the telephony services' binder interfaces directly.
 *
 *   EnzPhoneRoot default_data|default_voice|default_sms <subId>
 *   EnzPhoneRoot roaming|enabled|volte|wfc <subId> <0|1>
 *   EnzPhoneRoot name <subId> <hex-encoded UTF-8 name>
 *   EnzPhoneRoot ims_state <subId>        → "volte=0|1 wfc=0|1" before "ok"
 *
 * Prints "ok" or "err <message>".
 */
@SuppressLint({"PrivateApi", "DiscouragedPrivateApi"})
public final class EnzPhoneRoot {
    public static void main(String[] args) {
        try {
            if (args.length < 2) throw new IllegalArgumentException("usage");
            String op = args[0];
            int sub = Integer.parseInt(args[1]);
            boolean on = args.length > 2 && "1".equals(args[2]);
            Object isub = service("isub", "com.android.internal.telephony.ISub");
            switch (op) {
                case "default_data": invoke(isub, "setDefaultDataSubId", sub); break;
                case "default_voice": invoke(isub, "setDefaultVoiceSubId", sub); break;
                case "default_sms": invoke(isub, "setDefaultSmsSubId", sub); break;
                case "roaming":
                    // the telephony setting itself (ISub.setDataRoaming only updates the SIM record)
                    invoke(service("phone", "com.android.internal.telephony.ITelephony"),
                            "setDataRoamingEnabled", sub, on);
                    break;
                case "enabled": invoke(isub, "setUiccApplicationsEnabled", on, sub); break;
                case "name": {
                    String name = new String(hex(args[2]), "UTF-8");
                    // nameSource 3 = NAME_SOURCE_USER_INPUT
                    invoke(isub, "setDisplayNameUsingSrc", name, sub, 3);
                    break;
                }
                case "volte":
                    invoke(service("phone", "com.android.internal.telephony.ITelephony"),
                            "setAdvancedCallingSettingEnabled", sub, on);
                    break;
                case "ims_state": {
                    Object tel = service("phone", "com.android.internal.telephony.ITelephony");
                    boolean v = Boolean.TRUE.equals(invoke(tel, "isAdvancedCallingSettingEnabled", sub));
                    boolean w = Boolean.TRUE.equals(invoke(tel, "isVoWiFiSettingEnabled", sub));
                    System.out.println("volte=" + (v ? 1 : 0) + " wfc=" + (w ? 1 : 0));
                    break;
                }
                case "wfc":
                    invoke(service("phone", "com.android.internal.telephony.ITelephony"),
                            "setVoWiFiSettingEnabled", sub, on);
                    break;
                default: throw new IllegalArgumentException("unknown op " + op);
            }
            System.out.println("ok");
        } catch (Throwable t) {
            Throwable c = t.getCause() != null ? t.getCause() : t;
            System.out.println("err " + c);
        }
        System.out.flush();
        System.exit(0);
    }

    private static Object service(String name, String iface) throws Exception {
        IBinder b = (IBinder) Class.forName("android.os.ServiceManager")
                .getMethod("getService", String.class).invoke(null, name);
        if (b == null) throw new IllegalStateException("no service " + name);
        return Class.forName(iface + "$Stub").getMethod("asInterface", IBinder.class).invoke(null, b);
    }

    /** Call `name` with these arguments (matched by count and primitive kinds) */
    private static Object invoke(Object target, String name, Object... args) throws Exception {
        for (Method m : target.getClass().getMethods()) {
            if (!m.getName().equals(name) || m.getParameterCount() != args.length) continue;
            Class<?>[] p = m.getParameterTypes();
            boolean fits = true;
            for (int i = 0; i < p.length && fits; i++) {
                Object a = args[i];
                fits = (p[i] == int.class && a instanceof Integer)
                        || (p[i] == boolean.class && a instanceof Boolean)
                        || (p[i] == String.class && a instanceof String);
            }
            if (fits) return m.invoke(target, args);
        }
        throw new NoSuchMethodException(name + "/" + args.length);
    }

    private static byte[] hex(String s) {
        byte[] out = new byte[s.length() / 2];
        for (int i = 0; i < out.length; i++) {
            out[i] = (byte) Integer.parseInt(s.substring(i * 2, i * 2 + 2), 16);
        }
        return out;
    }
}
