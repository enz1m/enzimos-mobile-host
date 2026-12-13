package dev.enzim.mobile;

import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.os.Binder;
import android.os.IBinder;
import android.os.Parcel;
import android.os.RemoteException;
import java.util.ArrayDeque;

/** WindowManager binds before the compositor starts. Keep its initial callbacks until the
 * status bar helper can decode this release's private keyguard protocol. */
public final class ShellKeyguard extends Service {
    private static final Relay relay = new Relay();

    @Override public IBinder onBind(Intent intent) { return relay; }

    public static final class Attach extends BroadcastReceiver {
        @Override public void onReceive(Context context, Intent intent) {
            IBinder helper = intent.getExtras().getBinder("helper");
            if (helper != null) relay.connect(helper, intent.getIntExtra("add", -1), intent.getIntExtra("restore", -1));
        }
    }

    private static final class Relay extends Binder {
        private IBinder helper;
        private final ArrayDeque<Call> pending = new ArrayDeque<>();
        private int add = -1, restore = -1;
        private Call monitor;

        private static final class Call {
            final int code;
            final Parcel data = Parcel.obtain();

            Call(int code, Parcel source) {
                this.code = code;
                data.appendFrom(source, 0, source.dataSize());
            }
        }

        // Retain only the callback registration across a helper restart.
        synchronized void connect(IBinder binder, int add, int restore) {
            helper = binder;
            this.add = add;
            this.restore = restore;
            try {
                if (monitor != null) helper.transact(monitor.code, monitor.data, null, FLAG_ONEWAY);
                while (!pending.isEmpty()) {
                    Call call = pending.remove();
                    try { forward(call.code, call.data); }
                    finally { call.data.recycle(); }
                }
            } catch (RemoteException e) { helper = null; }
        }

        private boolean forward(int code, Parcel data) throws RemoteException {
            if (code == add || code == restore) {
                if (monitor != null) monitor.data.recycle();
                monitor = new Call(code, data);
            }
            return helper.transact(code, data, null, FLAG_ONEWAY);
        }

        @Override protected synchronized boolean onTransact(int code, Parcel data, Parcel reply, int flags)
                throws RemoteException {
            if (code == INTERFACE_TRANSACTION) {
                reply.writeString("com.android.internal.policy.IKeyguardService");
                return true;
            }
            if (Binder.getCallingUid() != android.os.Process.SYSTEM_UID) return false;
            if (helper != null && helper.isBinderAlive()) {
                return forward(code, data);
            }
            if (pending.size() < 64) pending.add(new Call(code, data));
            return true;
        }
    }
}
