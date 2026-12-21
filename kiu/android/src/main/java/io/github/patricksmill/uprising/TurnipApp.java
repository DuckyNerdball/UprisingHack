package io.github.patricksmill.uprising;

import android.app.Application;
import android.util.Log;

/** Loads the bundled Mesa Turnip driver for Adreno GPUs before any Vulkan use, falling back to the stock driver. */
public final class TurnipApp extends Application {
    private static native long open(String nativeLibraryDir);
    private static native boolean install(long address);

    /** What happened to the bundled driver this launch, shown on the main screen. */
    static volatile String status = "Bundled Turnip driver not included in this build";

    @Override public void onCreate() {
        super.onCreate();
        // Activity.getPreferences names its file after the class. The choice applies at the next app start.
        if (!getSharedPreferences(MainActivity.class.getName(), MODE_PRIVATE).getBoolean("turnip", true)) {
            status = "Bundled Turnip driver off · using stock Vulkan";
            return;
        }
        if (android.os.Build.VERSION.SDK_INT < 30) {
            status = "Bundled Turnip driver needs Android 11 · using stock Vulkan";
            return;
        }
        try {
            System.loadLibrary("kiu_turnip");
        } catch (LinkageError e) {
            return; // build without the driver
        }
        try {
            long address = open(getApplicationInfo().nativeLibraryDir);
            System.loadLibrary("uprising_android");
            status = install(address) ? "Bundled Turnip driver active"
                    : "Turnip has no usable GPU here · using stock Vulkan";
        } catch (LinkageError | RuntimeException e) {
            status = "Turnip failed to load · using stock Vulkan";
            Log.w("ZakuroPreview", "Turnip initialization failed, using stock Vulkan", e);
        }
    }
}
