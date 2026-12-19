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
    private static native int runSample();
    private TextView status;
    private Button choose;
    private Button preview;
    private File game;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        game = new File(getFilesDir(), "game.rom");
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
        load(null);
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request == 1 && result == RESULT_OK && data != null && data.getData() != null) {
            load(data.getData());
        } else if (request == 2 && result == SettingsActivity.CHOOSE_DUMP && choose.isEnabled()) {
            choose.performClick();
        }
    }

    private void load(Uri source) {
        choose.setEnabled(false);
        preview.setVisibility(android.view.View.GONE);
        choose.setText(game.exists() ? "Replace game file" : "Import game file");
        if (source != null) status.setText("Copying and checking game…");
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
                finishCheck(result + "\n\n" + inspect(source));
            } catch (IOException | SecurityException error) {
                finishCheck("Could not read or save game.\n" + error.getMessage());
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
        });
    }

    private String inspect(Uri source) throws IOException {
        if (source == null && !game.exists()) {
            return "Zakuro initialized · " + probeCore() + " cycles per frame\n"
                    + "Select a decrypted USA, Europe, Japan or Undub dump.\nA private copy will be saved.";
        }
        File file = source == null ? game : File.createTempFile("import", ".tmp", getFilesDir());
        try {
            if (source != null) {
                try (InputStream in = getContentResolver().openInputStream(source);
                     OutputStream out = new FileOutputStream(file)) {
                    if (in == null) throw new IOException("File provider unavailable");
                    byte[] buffer = new byte[1024 * 1024];
                    long total = 0;
                    for (int n; (n = in.read(buffer)) != -1;) {
                        total += n;
                        if (total > 4L * 1024 * 1024 * 1024) return "File exceeds 4 GiB.";
                        out.write(buffer, 0, n);
                    }
                }
            }
            String edition;
            boolean executed;
            try (ParcelFileDescriptor fd = ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)) {
                int result = checkDump(fd.getFd());
                executed = result >= 20 && result <= 23;
                switch (executed ? result - 10 : result) {
                    case 10: edition = "USA"; break;
                    case 11: edition = "Europe"; break;
                    case 12: edition = "Japan"; break;
                    case 13: edition = "homuhomu Undub"; break;
                    case 1: return "Encrypted file. Select a decrypted dump.";
                    case 2: return "Unreadable game. Select a decrypted 3DS, CIA or CXI file.";
                    case 3: return "Select Kid Icarus: Uprising (USA, Europe, Japan or Undub).";
                    case 4: return "Game data (RomFS) missing.";
                    case 6: return "This build requires the exact file used for recompilation.";
                    case 7: return "Zakuro could not load the bundled native library.";
                    case 8: return "Startup test failed to confirm native execution.";
                    default: return "Zakuro could not load the game executable.";
                }
            }
            if (source != null) Files.move(file.toPath(), game.toPath(), StandardCopyOption.ATOMIC_MOVE);
            runOnUiThread(() -> preview.setVisibility(android.view.View.VISIBLE));
            return "Kid Icarus: Uprising (" + edition + ")\nGame file verified.\n"
                    + (executed ? "Preview uses precompiled code." : "Preview uses the interpreter.")
                    + "\nConnect a controller or use touch controls.";
        } finally {
            if (source != null) file.delete();
        }
    }
}
