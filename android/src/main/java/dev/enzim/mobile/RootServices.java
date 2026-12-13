package dev.enzim.mobile;

import android.os.Handler;
import android.os.HandlerThread;
import android.os.Looper;
import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.util.function.Consumer;

/** One ART runtime for the compositor's lifetime. Only the pipe owns process exit.
 * Status events keep their original format. Privacy and fingerprint events have
 * distinct prefixes, and commands are routed before any subsystem parses them. */
public final class RootServices {
    private static Consumer<String> bar;

    private static void register(Handler main) {
        try {
            bar = EnzStatusBarRoot.register();
        } catch (Throwable t) {
            System.err.println("statusbar registration: " + t);
            main.postDelayed(() -> register(main), 10_000);
        }
    }

    private static void watch(Handler worker) {
        try {
            PrivacyWatcher.watch();
        } catch (Throwable t) {
            System.err.println("privacy registration: " + t);
            worker.postDelayed(() -> watch(worker), 10_000);
        }
    }

    public static void main(String[] args) {
        Looper.prepareMainLooper();
        Handler main = new Handler(Looper.getMainLooper());
        HandlerThread worker = new HandlerThread("fingerprint");
        worker.start();
        Handler finger = new Handler(worker.getLooper());
        HandlerThread ops = new HandlerThread("privacy");
        ops.start();
        Handler privacy = new Handler(ops.getLooper());
        privacy.post(() -> watch(privacy));
        main.post(() -> register(main));
        new Thread(() -> {
            try (BufferedReader in = new BufferedReader(new InputStreamReader(System.in))) {
                String line;
                while ((line = in.readLine()) != null) {
                    final String command = line;
                    if (line.startsWith("fp ")) {
                        finger.post(() -> {
                            try {
                                EnzFingerprintRoot.command(command.substring(3));
                            } catch (Throwable t) {
                                System.out.println("fp unavailable " + t.getClass().getSimpleName());
                            }
                        });
                    } else if (line.startsWith("bar ")) {
                        main.post(() -> {
                            if (bar != null) bar.accept(command.substring(4));
                        });
                    }
                }
            } catch (Exception e) {
                System.err.println("root pipe: " + e);
            } finally {
                System.exit(0);
            }
        }, "commands").start();
        Looper.loop();
    }
}
