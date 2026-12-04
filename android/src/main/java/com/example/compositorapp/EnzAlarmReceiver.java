package com.example.compositorapp;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/** An enzUI alarm going off, or a moment to schedule them all again (boot, time / zone change). */
public final class EnzAlarmReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context c, Intent i) {
        String a = i.getAction() == null ? "" : i.getAction();
        if (i.hasExtra("sms_later_id")) {
            EnzSmsLater.fire(c, i.getIntExtra("sms_later_id", -1));
            return;
        }
        if (i.hasExtra("reminder_id")) {
            EnzReminders.fire(c, i.getIntExtra("reminder_id", -1), i.getStringExtra("reminder_title"));
            return;
        }
        if (i.hasExtra(EnzAlarms.EXTRA_ID)) {
            EnzAlarms.fire(c, i.getIntExtra(EnzAlarms.EXTRA_ID, -1));
            return;
        }
        switch (a) {
            case Intent.ACTION_BOOT_COMPLETED:
            case Intent.ACTION_LOCKED_BOOT_COMPLETED:
            case Intent.ACTION_TIME_CHANGED:
            case Intent.ACTION_TIMEZONE_CHANGED:
            case Intent.ACTION_MY_PACKAGE_REPLACED:
                EnzAlarms.scheduleAll(c);
                EnzReminders.scheduleAll(c);
                EnzSmsLater.scheduleAll(c);
                break;
            default:
        }
    }
}
