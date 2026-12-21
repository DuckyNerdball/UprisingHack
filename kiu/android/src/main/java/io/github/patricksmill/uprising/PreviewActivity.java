package io.github.patricksmill.uprising;

import android.app.Activity;
import android.app.Presentation;
import android.hardware.display.DisplayManager;
import android.graphics.*;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.view.*;
import android.widget.Toast;
import java.io.*;
import java.nio.ByteBuffer;

public final class PreviewActivity extends Activity implements SurfaceHolder.Callback, DisplayManager.DisplayListener {
    private static final int STACKED = 0, SINGLE = 1, EXTERNAL = 2, LARGE_TOP = 3;
    private static native void route(int mode);
    private static native void resize(int width, int height);
    /** the game held still while its pause menu or Settings is open */
    private static native void hold(boolean held);
    /** the window given up and back while the game keeps running, as in the app switcher */
    private static native void detach();
    private static native boolean attach(Surface surface);
    private static native void quit();
    private static final int SIDE_BY_SIDE = 4;
    private DisplayManager displays;
    private Presentation presentation;
    private volatile SurfaceHolder external;
    private int localMode;
    private GameAudio audio;
    private Controls controls;
    private TouchPad touch;

    @Override public boolean dispatchKeyEvent(KeyEvent event) {
        return (controls != null && controls.key(event)) || super.dispatchKeyEvent(event);
    }
    @Override public boolean onGenericMotionEvent(MotionEvent event) {
        return controls.motion(event) || super.onGenericMotionEvent(event);
    }
    /** Back pauses the game with Resume, Settings and Quit, as the PC port's Escape does */
    @Override public void onBackPressed() {
        hold(true);
        new android.app.AlertDialog.Builder(this).setTitle("Paused")
                .setItems(new String[]{"Resume", "Settings", "Quit"}, (dialog, i) -> {
                    if (i == 1) startActivityForResult(new android.content.Intent(this, SettingsActivity.class)
                            .putExtra("inGame", true), 3);
                    else if (i == 2) finish();
                    else hold(false);
                })
                .setOnCancelListener(dialog -> hold(false))
                .show();
    }
    @Override protected void onActivityResult(int request, int result, android.content.Intent data) {
        super.onActivityResult(request, result, data);
        if (request != 3) return;
        // the controls' choices are read when they are made; onResume starts them
        controls.stop();
        controls = new Controls(this);
        touch.setControls(controls);
        if (audio != null) {
            audio.setVolume(Settings.main(this).getInt("volume", 100) / 100f);
            audio.setActive(started && Settings.main(this).getBoolean("sound", true));
        }
        hold(false);
    }
    @Override protected void onResume() {
        super.onResume();
        Settings.push(this);
        controls.start();
    }
    @Override protected void onPause() {
        Settings.pull(this);
        controls.stop();
        touch.clear();
        super.onPause();
    }
    @Override public void onWindowFocusChanged(boolean focus) {
        super.onWindowFocusChanged(focus);
        if (!focus && touch != null) touch.clear();
    }
    private boolean started;

    @Override protected void onStart() {
        super.onStart();
        started = true;
        if (audio != null) audio.setActive(Settings.main(this).getBoolean("sound", getIntent().getBooleanExtra("sound", true)));
        displays.registerDisplayListener(this, null);
        refreshDisplays();
    }

    @Override protected void onStop() {
        started = false;
        if (audio != null) audio.setActive(false);
        displays.unregisterDisplayListener(this);
        disconnect();
        super.onStop();
    }

    @Override public void onDisplayAdded(int id) { refreshDisplays(); }
    @Override public void onDisplayRemoved(int id) { refreshDisplays(); }
    @Override public void onDisplayChanged(int id) { refreshDisplays(); }

    private void disconnect() {
        route(localMode);
        external = null;
        Presentation old = presentation;
        presentation = null;
        if (old != null) old.dismiss();
    }

    private void refreshDisplays() {
        int primary = getWindowManager().getDefaultDisplay().getDisplayId();
        Display[] candidates = displays.getDisplays(DisplayManager.DISPLAY_CATEGORY_PRESENTATION);
        for (Display d : candidates) {
            if (d.getDisplayId() == primary || !d.isValid() || d.getState() == Display.STATE_OFF) continue;
            if (presentation != null && presentation.getDisplay().getDisplayId() == d.getDisplayId()) return;
            disconnect();
            Presentation next = new Presentation(this, d);
            presentation = next;
            SurfaceView panel = new SurfaceView(next.getContext());
            panel.setKeepScreenOn(true);
            panel.getHolder().addCallback(new SurfaceHolder.Callback() {
                public void surfaceCreated(SurfaceHolder h) {
                    if (presentation == next) {
                        external = h;
                        route(EXTERNAL);
                    }
                }
                public void surfaceChanged(SurfaceHolder h, int format, int w, int height) {}
                public void surfaceDestroyed(SurfaceHolder h) {
                    if (external == h) {
                        external = null;
                        route(localMode);
                    }
                }
            });
            next.setContentView(panel);
            next.setOnDismissListener(dialog -> {
                if (presentation == next) disconnect();
            });
            try {
                next.show();
                return;
            } catch (WindowManager.InvalidDisplayException ignored) {
                disconnect();
            }
        }
        disconnect();
    }
    private static native void render(int rom, int pipe, boolean vulkan, int scale,
                                      int aspect, float targetHz, Surface surface);
    private float targetHz;

    private static String prop(String key) {
        try {
            return (String) Class.forName("android.os.SystemProperties").getMethod("get", String.class).invoke(null, key);
        } catch (ReflectiveOperationException e) {
            return "";
        }
    }

    private void requestRefresh() {
        int cap = getIntent().getIntExtra("fps", 0);
        if (cap == 0) return;
        Display display = getWindowManager().getDefaultDisplay();
        Display.Mode current = display.getMode();
        float maximum = current.getRefreshRate();
        for (Display.Mode m : display.getSupportedModes()) {
            if (m.getPhysicalWidth() == current.getPhysicalWidth() &&
                    m.getPhysicalHeight() == current.getPhysicalHeight())
                maximum = Math.max(maximum, m.getRefreshRate());
        }
        targetHz = Math.min(cap, maximum);
        WindowManager.LayoutParams params = getWindow().getAttributes();
        params.preferredRefreshRate = targetHz;
        getWindow().setAttributes(params);
        android.util.Log.i("ZakuroPreview", "Display " + display.getRefreshRate()
                + " Hz, requested " + targetHz + " Hz");
    }
    private android.widget.TextView performance;
    private volatile DataInputStream current;

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        // Zakuro uses XDG_CACHE_HOME for its per-title Vulkan pipeline files.
        try {
            android.system.Os.setenv("XDG_CACHE_HOME", getCacheDir().getAbsolutePath(), false);
            // Read when the Vulkan renderer starts. CPU shading measured ~25x faster on Adreno 660.
            // adb shell setprop debug.uprising.touchlog 1 logs every touch's mapping
            if ("1".equals(System.getProperty("debug.uprising.touchlog", ""))
                    || "1".equals(prop("debug.uprising.touchlog")))
                android.system.Os.setenv("UPRISING_TOUCH_LOG", "1", true);
            boolean gpu = getIntent().getBooleanExtra("gpuShading", false);
            android.system.Os.unsetenv(gpu ? "ZAKURO_CPU_SHADERS" : "ZAKURO_GPU_SHADERS");
            android.system.Os.setenv(gpu ? "ZAKURO_GPU_SHADERS" : "ZAKURO_CPU_SHADERS", "1", true);
        } catch (android.system.ErrnoException error) {
            android.util.Log.w("ZakuroPreview", "Could not configure the pipeline cache", error);
        }
        System.loadLibrary("uprising_android");
        // the language before the game loads, the rest read each frame
        Settings.push(this);
        hold(false);
        displays = getSystemService(DisplayManager.class);
        requestRefresh();
        int layout = getIntent().getIntExtra("layout", 0);
        localMode = layout == 1 ? STACKED : layout == 2 ? LARGE_TOP : SINGLE;
        route(localMode);
        SurfaceView view = new SurfaceView(this);
        view.setKeepScreenOn(true);
        view.getHolder().addCallback(this);
        controls = new Controls(this);
        touch = new TouchPad(this, controls);
        android.widget.FrameLayout frame = new android.widget.FrameLayout(this);
        frame.addView(view);
        frame.addView(touch);
        if (getIntent().getBooleanExtra("stats", false)) {
            performance = new android.widget.TextView(this);
            performance.setTextColor(Color.WHITE);
            performance.setBackgroundColor(0xb0000000);
            performance.setTextSize(12);
            performance.setPadding(16, 12, 16, 12);
            frame.addView(performance, new android.widget.FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT,
                    Gravity.TOP | Gravity.CENTER_HORIZONTAL));
        }
        setContentView(frame);
    }

    @Override public void surfaceCreated(SurfaceHolder holder) {
        if (android.os.Build.VERSION.SDK_INT >= 30 && targetHz > 0)
            holder.getSurface().setFrameRate(targetHz, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT);
        Rect bounds = holder.getSurfaceFrame();
        resize(bounds.width(), bounds.height());
        // back from the app switcher: the running game takes the new window
        if (current != null && attach(holder.getSurface())) {
            if (audio != null) audio.setActive(started && Settings.main(this).getBoolean("sound", true));
            return;
        }
        try {
            ParcelFileDescriptor[] pipe = ParcelFileDescriptor.createPipe();
            DataInputStream frames = new DataInputStream(new ParcelFileDescriptor.AutoCloseInputStream(pipe[0]));
            current = frames;
            new Thread(null, () -> {
                try (ParcelFileDescriptor writer = pipe[1];
                     ParcelFileDescriptor game = ParcelFileDescriptor.open(
                         new File(getFilesDir(), "game.rom"), ParcelFileDescriptor.MODE_READ_ONLY)) {
                    render(game.getFd(), writer.detachFd(), getIntent().getBooleanExtra("vulkan", true),
                            getIntent().getIntExtra("scale", 1), getIntent().getIntExtra("aspect", 3),
                            targetHz, holder.getSurface());
                } catch (IOException ignored) {
                    // The reader reports a closed stream.
                }
            }, "zakuro", 16 * 1024 * 1024).start();
            GameAudio stream = new GameAudio(getSystemService(android.media.AudioManager.class));
            stream.setVolume(getIntent().getFloatExtra("volume", 1f));
            audio = stream;
            stream.setActive(started && getIntent().getBooleanExtra("sound", true));
            new Thread(() -> display(holder, frames, stream), "screens").start();
        } catch (IOException error) {
            finish();
        }
    }

    private void display(SurfaceHolder holder, DataInputStream frames, GameAudio sound) {
        try (DataInputStream input = frames; GameAudio stream = sound) {
            boolean nativeSurface = input.readBoolean();
            int size = input.readInt();
            if (size < 1 || size > 4096) throw new IOException("Invalid renderer status");
            byte[] message = new byte[size];
            input.readFully(message);
            stream.open(input.readInt());
            String renderer = new String(message, java.nio.charset.StandardCharsets.UTF_8);
            runOnUiThread(() -> {
                if (current == frames) Toast.makeText(this, renderer, Toast.LENGTH_LONG).show();
            });
            Bitmap top = Bitmap.createBitmap(400, 240, Bitmap.Config.ARGB_8888);
            Bitmap bottom = Bitmap.createBitmap(320, 240, Bitmap.Config.ARGB_8888);
            ByteBuffer bytes = ByteBuffer.allocate(top.getByteCount());
            Paint paint = new Paint(Paint.FILTER_BITMAP_FLAG);
            while (current == input) {
                int mode = input.readUnsignedByte();
                float topWidth = input.readFloat();
                int length = input.readInt();
                if (length < 0 || length > 1024) throw new IOException("Invalid performance message");
                if (length > 0) {
                    byte[] data = new byte[length];
                    input.readFully(data);
                    if (performance != null) {
                        String label = renderer.split("\n", 2)[0] + "\n"
                                + new String(data, java.nio.charset.StandardCharsets.UTF_8);
                        runOnUiThread(() -> {
                            if (current == frames) performance.setText(label);
                        });
                    }
                }
                stream.read(input);
                if (nativeSurface && mode != EXTERNAL) continue;
                input.readFully(bytes.array());
                bytes.rewind();
                top.copyPixelsFromBuffer(bytes);
                if (mode == EXTERNAL && current == input) draw(external, top, null, SINGLE, topWidth, paint);
                if (nativeSurface) continue;
                if (mode != SINGLE) {
                    input.readFully(bytes.array(), 0, bottom.getByteCount());
                    bytes.rewind();
                    bottom.copyPixelsFromBuffer(bytes);
                }
                if (current != input) return;
                draw(holder, top, bottom, mode, topWidth, paint);
            }
        } catch (IOException error) {
            runOnUiThread(() -> {
                if (current == frames) {
                    Toast.makeText(this, "Preview stopped", Toast.LENGTH_LONG).show();
                    finish();
                }
            });
        }
    }

    private static void draw(SurfaceHolder holder, Bitmap top, Bitmap bottom, int mode, float topWidth, Paint paint) {
        if (holder == null || !holder.getSurface().isValid()) return;
        try {
            Canvas c = holder.lockHardwareCanvas();
            if (c == null) return;
            try {
                c.drawColor(Color.BLACK);
                float w = mode == SIDE_BY_SIDE ? topWidth+320 : mode == LARGE_TOP ? topWidth+160 : mode == EXTERNAL ? 320 : topWidth;
                float h = mode == STACKED ? 480 : 240;
                float scale = Math.min(c.getWidth()/w, c.getHeight()/h);
                c.translate((c.getWidth()-w*scale)/2, (c.getHeight()-h*scale)/2);
                c.scale(scale, scale);
                if (mode != EXTERNAL) c.drawBitmap(top, null, new RectF(0,0,topWidth,240), paint);
                if (mode == STACKED) c.drawBitmap(bottom, (topWidth-320)/2, 240, paint);
                if (mode == SIDE_BY_SIDE) c.drawBitmap(bottom, topWidth, 0, paint);
                if (mode == EXTERNAL) c.drawBitmap(bottom, 0, 0, paint);
                if (mode == LARGE_TOP) c.drawBitmap(bottom, null, new RectF(topWidth,120,topWidth+160,240), paint);
            } finally {
                holder.unlockCanvasAndPost(c);
            }
        } catch (IllegalStateException | IllegalArgumentException ignored) {
            // A display can disappear between checking its surface and posting.
        }
    }

    @Override public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        resize(width, height);
    }
    @Override public void surfaceDestroyed(SurfaceHolder holder) {
        // the game holds still without a window, and goes on when it's back
        if (!isFinishing() && current != null) {
            detach();
            return;
        }
        end();
    }

    @Override protected void onDestroy() {
        end();
        super.onDestroy();
    }

    private void end() {
        quit();
        DataInputStream input = current;
        current = null;
        if (audio != null) audio.close();
        audio = null;
        if (input != null) try { input.close(); } catch (IOException ignored) {}
    }
}
