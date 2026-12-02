package com.example.compositorapp;

import android.content.Context;

import java.io.File;

/**
 * The folder the app shares with the Linux side (bind-mounted there as /androidcache): the
 * compositor's and bridge's sockets, audio / camera / mic pipes, the desktop frame, Android app
 * icons, MMS parts …
 *
 * In device-protected storage: the compositor and the shell run before the first unlock after a
 * reboot (the shell's lock screen stands in for Android's), when credential storage is still locked.
 *
 * Not the app's cache dir: Android empties cache dirs whenever storage runs low (installd
 * "Purging …"), and with the sockets gone no shell could connect to the compositor any more.
 */
public final class EnzShared {
    public static final String PATH = "/data/user_de/0/com.example.compositorapp/files/shared";

    private EnzShared() {}

    public static File dir(Context c) {
        File d = new File(c.createDeviceProtectedStorageContext().getFilesDir(), "shared");
        if (!d.isDirectory()) {
            // (made by the app, so it carries the app's SELinux label)
            d.mkdirs();
        }
        return d;
    }
}
