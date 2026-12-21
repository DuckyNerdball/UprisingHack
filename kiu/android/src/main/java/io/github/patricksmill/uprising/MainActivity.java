package io.github.patricksmill.uprising;

import android.app.Activity;
import android.content.Intent;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.widget.Button;
import android.widget.LinearLayout;
import java.io.*;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import android.os.Bundle;
import android.view.Gravity;
import android.widget.TextView;

public final class MainActivity extends Activity {
    private static native long probeCore();
    private static native int checkDump(int fd);
    private static native int checkCode(int romFd, int codeFd);
    private static native int runSample();
    private TextView status;
    private Button choose;
    private Button chooseCode;
    private Button preview;
    private File game;
    private File codeLib;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        game = new File(getFilesDir(), "game.rom");
        codeLib = new File(getFilesDir(), "code.so");
        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        layout.setGravity(Gravity.CENTER);
        android.widget.ImageView logo = new android.widget.ImageView(this);
        logo.setImageResource(R.drawable.logo);
        int size = (int) (128 * getResources().getDisplayMetrics().density);
        layout.addView(logo, new LinearLayout.LayoutParams(size, size));
        TextView name = new TextView(this);
        name.setText("UprisingHack");
        name.setTextSize(24);
        name.setTypeface(android.graphics.Typeface.DEFAULT_BOLD);
        name.setGravity(Gravity.CENTER);
        layout.addView(name);
        status = new TextView(this);
        status.setGravity(Gravity.CENTER);
        status.setText("Starting Zakuro…");
        layout.addView(status);
        choose = new Button(this);
        choose.setEnabled(false);
        choose.setOnClickListener(v -> startActivityForResult(
                new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE)
                        .setType("*/*"), 1));
        layout.addView(choose);
        chooseCode = new Button(this);
        chooseCode.setEnabled(false);
        chooseCode.setOnClickListener(v -> startActivityForResult(
                new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE)
                        .setType("*/*"), 3));
        layout.addView(chooseCode);
        Button settings = new Button(this);
        settings.setText("Settings");
        settings.setOnClickListener(v -> startActivityForResult(new Intent(this, SettingsActivity.class), 2));
        layout.addView(settings);
        preview = new Button(this);
        preview.setText("Start preview");
        preview.setVisibility(android.view.View.GONE);
        preview.setOnClickListener(v -> {
            android.content.SharedPreferences prefs = Settings.main(this);
            int oldLayout = prefs.getBoolean("stacked", false) ? 1 : 0;
            startActivity(new Intent(this, PreviewActivity.class)
                    .putExtra("sound", prefs.getBoolean("sound", true))
                    .putExtra("volume", prefs.getInt("volume", 100) / 100f)
                    .putExtra("stats", prefs.getBoolean("stats", false))
                    .putExtra("scale", prefs.getInt("scale", 1))
                    .putExtra("vulkan", prefs.getBoolean("vulkan", true))
                    .putExtra("gpuShading", prefs.getBoolean("gpuShading", false))
                    .putExtra("layout", prefs.getInt("layout", oldLayout))
                    .putExtra("aspect", prefs.getInt("aspect", 3))
                    .putExtra("fps", new int[]{0,60,90,120}[prefs.getInt("fps",3)]));
        });
        layout.addView(preview);
        android.widget.ScrollView scroll = new android.widget.ScrollView(this);
        scroll.setFillViewport(true);
        scroll.addView(layout);
        setContentView(scroll);
        load(null, null);
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request == 1 && result == RESULT_OK && data != null && data.getData() != null) {
            load(data.getData(), null);
        } else if (request == 3 && result == RESULT_OK && data != null && data.getData() != null) {
            load(null, data.getData());
        } else if (request == 2 && result == SettingsActivity.CHOOSE_DUMP && choose.isEnabled()) {
            choose.performClick();
        }
    }

    private void load(Uri gameSource, Uri codeSource) {
        choose.setEnabled(false);
        chooseCode.setEnabled(false);
        preview.setVisibility(android.view.View.GONE);
        choose.setText(game.exists() ? "Replace game file" : "Import game file");
        chooseCode.setText(codeLib.exists() ? "Replace compiled code (.so)" : "Import compiled code (.so)");
        if (gameSource != null) status.setText("Copying and checking game…");
        else if (codeSource != null) status.setText("Copying and verifying compiled code…");
        new Thread(null, () -> {
            try {
                System.loadLibrary("uprising_android");
                String result = "Android emulator preview";
                if (!getPackageName().endsWith(".preview")) {
                    System.loadLibrary("uprising_sample");
                    int value = runSample();
                    result = value == 42 ? "Recompiled ARM test passed (42)"
                            : "Recompiled ARM test failed (" + value + ")";
                }
                finishCheck(result + "\n\n" + inspect(gameSource, codeSource));
            } catch (IOException | SecurityException error) {
                finishCheck("Could not read or save file.\n" + error.getMessage());
            } catch (LinkageError error) {
                runOnUiThread(() -> status.setText(error.toString()));
            }
        }, "core-probe", 16 * 1024 * 1024).start();
    }

    private void finishCheck(String message) {
        runOnUiThread(() -> {
            status.setText(message);
            choose.setText(game.exists() ? "Replace game file" : "Import game file");
            choose.setEnabled(true);
            chooseCode.setText(codeLib.exists() ? "Replace compiled code (.so)" : "Import compiled code (.so)");
            chooseCode.setEnabled(game.exists());
        });
    }

    private String copyUri(Uri source, File dest, long maxBytes) throws IOException {
        try (InputStream in = getContentResolver().openInputStream(source);
             OutputStream out = new FileOutputStream(dest)) {
            if (in == null) throw new IOException("File provider unavailable");
            byte[] buffer = new byte[1024 * 1024];
            long total = 0;
            for (int n; (n = in.read(buffer)) != -1;) {
                total += n;
                if (total > maxBytes) return "File exceeds size limit.";
                out.write(buffer, 0, n);
            }
        }
        return null;
    }

    private static String editionName(int code) {
        switch (code) {
            case 10: return "USA";
            case 11: return "Europe";
            case 12: return "Japan";
            case 13: return "homuhomu Undub";
            default: return null;
        }
    }

    private static String errorMessage(int code, boolean forCodeImport) {
        switch (code) {
            case 1: return "Encrypted file. Select a decrypted dump.";
            case 2: return "Unreadable game. Select a decrypted 3DS, CIA or CXI file.";
            case 3: return "Select Kid Icarus: Uprising (USA, Europe, Japan or Undub).";
            case 4: return "Game data (RomFS) missing.";
            case 6: return forCodeImport
                    ? "Compiled code does not match the imported game file (SHA-256 mismatch)."
                    : "This build requires the exact file used for recompilation.";
            case 7: return forCodeImport
                    ? "Could not load compiled code (.so). Ensure it was exported for Android ARM64."
                    : "Zakuro could not load the bundled native library.";
            case 8: return "Startup test failed to confirm native execution.";
            case 9: return "Compiled code is outdated. Re-export it with the latest UprisingHack PC.";
            default: return "Zakuro could not load the game executable.";
        }
    }

    private String inspect(Uri gameSource, Uri codeSource) throws IOException {
        if (gameSource == null && !game.exists()) {
            return "Zakuro initialized · " + probeCore() + " cycles per frame\n"
                    + "Select a decrypted USA, Europe, Japan or Undub dump.\nA private copy will be saved.";
        }
        if (codeSource != null) {
            File tempCode = File.createTempFile("import-code", ".so", getFilesDir());
            try {
                String limitError = copyUri(codeSource, tempCode, 512L * 1024 * 1024);
                if (limitError != null) return limitError;
                int result;
                try (ParcelFileDescriptor romFd = ParcelFileDescriptor.open(game, ParcelFileDescriptor.MODE_READ_ONLY);
                     ParcelFileDescriptor codeFd = ParcelFileDescriptor.open(tempCode, ParcelFileDescriptor.MODE_READ_ONLY)) {
                    result = checkCode(romFd.getFd(), codeFd.getFd());
                }
                if (result < 20 || result > 23) {
                    if (game.exists()) runOnUiThread(() -> preview.setVisibility(android.view.View.VISIBLE));
                    return errorMessage(result, true);
                }
                Files.move(tempCode.toPath(), codeLib.toPath(), StandardCopyOption.ATOMIC_MOVE);
                runOnUiThread(() -> preview.setVisibility(android.view.View.VISIBLE));
                return "Kid Icarus: Uprising (" + editionName(result - 10) + ")\n"
                        + "Game file and compiled code verified.\nPreview uses precompiled code.\n"
                        + "Connect a controller or use touch controls.";
            } finally {
                tempCode.delete();
            }
        }
        File file = gameSource == null ? game : File.createTempFile("import", ".tmp", getFilesDir());
        try {
            if (gameSource != null) {
                String limitError = copyUri(gameSource, file, 4L * 1024 * 1024 * 1024);
                if (limitError != null) return "File exceeds 4 GiB.";
            }
            String edition;
            boolean executed;
            String codeWarning = null;
            try (ParcelFileDescriptor fd = ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)) {
                int result = checkDump(fd.getFd());
                executed = result >= 20 && result <= 23;
                edition = editionName(executed ? result - 10 : result);
                if (edition == null) return errorMessage(result, false);
            }
            if (gameSource != null) {
                Files.move(file.toPath(), game.toPath(), StandardCopyOption.ATOMIC_MOVE);
                if (codeLib.exists()) {
                    try (ParcelFileDescriptor romFd = ParcelFileDescriptor.open(game, ParcelFileDescriptor.MODE_READ_ONLY);
                         ParcelFileDescriptor codeFd = ParcelFileDescriptor.open(codeLib, ParcelFileDescriptor.MODE_READ_ONLY)) {
                        int codeResult = checkCode(romFd.getFd(), codeFd.getFd());
                        if (codeResult >= 20 && codeResult <= 23) {
                            executed = true;
                        } else {
                            codeLib.delete();
                            codeWarning = "Previous compiled code was cleared because it did not match the new dump.";
                        }
                    }
                }
            } else if (!executed && codeLib.exists()) {
                try (ParcelFileDescriptor romFd = ParcelFileDescriptor.open(game, ParcelFileDescriptor.MODE_READ_ONLY);
                     ParcelFileDescriptor codeFd = ParcelFileDescriptor.open(codeLib, ParcelFileDescriptor.MODE_READ_ONLY)) {
                    int codeResult = checkCode(romFd.getFd(), codeFd.getFd());
                    if (codeResult >= 20 && codeResult <= 23) {
                        executed = true;
                    } else {
                        codeWarning = errorMessage(codeResult, true);
                    }
                }
            }
            runOnUiThread(() -> preview.setVisibility(android.view.View.VISIBLE));
            StringBuilder msg = new StringBuilder();
            msg.append("Kid Icarus: Uprising (").append(edition).append(")\nGame file verified.\n");
            if (executed) {
                msg.append("Preview uses precompiled code.");
            } else {
                msg.append("Preview uses the interpreter.\nImport compiled code (.so) exported from UprisingHack PC for full speed.");
            }
            if (codeWarning != null) msg.append("\n\n").append(codeWarning);
            msg.append("\nConnect a controller or use touch controls.");
            return msg.toString();
        } finally {
            if (gameSource != null) file.delete();
        }
    }
}
