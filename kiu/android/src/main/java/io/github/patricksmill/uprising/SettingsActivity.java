package io.github.patricksmill.uprising;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.SharedPreferences;
import android.graphics.Typeface;
import android.os.Bundle;
import android.view.Gravity;
import android.view.View;
import android.widget.*;

/**
 * The PC port's Settings window on a phone: its tabs and groups in the same
 * order, with what a phone has in place of a keyboard and mouse.
 */
public final class SettingsActivity extends Activity {
    /** MainActivity opens the file picker when Settings ends with this */
    static final int CHOOSE_DUMP = RESULT_FIRST_USER;
    private static final String[] TABS = {"Game", "Display", "Touch", "Controller", "Sound and interface"};
    private static final int SKY = 0xff6ab8f0, SOFT = 0xff9aa4b0;
    private LinearLayout tabs, page;
    private int tab;
    private float density;
    /** opened from the game's pause menu: the dump can't change under it */
    private boolean inGame;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        density = getResources().getDisplayMetrics().density;
        tab = state == null ? 0 : state.getInt("tab");
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        // under the status and navigation bars, which the app draws behind
        root.setFitsSystemWindows(true);
        // the window is see-through so a game under it keeps its screen
        root.setBackgroundColor(0xfff4f5f7);
        inGame = getIntent().getBooleanExtra("inGame", false);
        LinearLayout bar = new LinearLayout(this);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        bar.setPadding(dp(12), dp(8), dp(12), 0);
        TextView title = new TextView(this);
        title.setText("Settings");
        title.setTextSize(20);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        bar.addView(title, new LinearLayout.LayoutParams(0, -2, 1));
        Button done = new Button(this);
        done.setText("Done");
        done.setOnClickListener(v -> finish());
        bar.addView(done);
        root.addView(bar);
        tabs = new LinearLayout(this);
        tabs.setOrientation(LinearLayout.VERTICAL);
        tabs.setPadding(dp(8), 0, dp(8), dp(4));
        root.addView(tabs);
        ScrollView scroll = new ScrollView(this);
        page = new LinearLayout(this);
        page.setOrientation(LinearLayout.VERTICAL);
        page.setPadding(dp(16), dp(4), dp(16), dp(24));
        scroll.addView(page);
        root.addView(scroll, new LinearLayout.LayoutParams(-1, 0, 1));
        setContentView(root);
        show(tab);
    }

    @Override protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        state.putInt("tab", tab);
    }

    private int dp(float value) { return Math.round(value * density); }

    private void show(int index) {
        tab = index;
        tabs.removeAllViews();
        LinearLayout row = null;
        for (int i = 0; i < TABS.length; i++) {
            if (i % 3 == 0) {
                row = new LinearLayout(this);
                tabs.addView(row);
            }
            final int at = i;
            Button button = new Button(this, null, android.R.attr.borderlessButtonStyle);
            button.setText(TABS[i]);
            button.setAllCaps(false);
            button.setTextColor(i == tab ? SKY : SOFT);
            button.setTypeface(i == tab ? Typeface.DEFAULT_BOLD : Typeface.DEFAULT);
            button.setOnClickListener(v -> show(at));
            row.addView(button, new LinearLayout.LayoutParams(0, -2, 1));
        }
        page.removeAllViews();
        switch (tab) {
            case 0: game(); break;
            case 1: display(); break;
            case 2: touch(); break;
            case 3: controller(); break;
            default: soundInterface();
        }
    }

    // ---- the tabs, as the PC port's ----

    private void game() {
        heading("Dump");
        boolean has = new java.io.File(getFilesDir(), "game.rom").exists();
        note(has ? "A verified copy of your dump is saved in the app." : "none");
        if (inGame) note("Quit the game to replace it.");
        else button(has ? "Replace…" : "Choose…", () -> { setResult(CHOOSE_DUMP); finish(); });
        heading("Emulation");
        String[] names = {"Japanese", "English", "French", "German", "Italian", "Spanish"};
        int[] codes = {0, 1, 2, 3, 4, 5};
        int current = Math.round(Settings.value(this, Settings.LANGUAGE));
        int picked = 1;
        for (int i = 0; i < codes.length; i++) if (codes[i] == current) picked = i;
        pick("Language", names, picked, i -> Settings.put(this, Settings.LANGUAGE, codes[i]));
        note("The console's system language. A USA dump has English, French and Spanish, a European one "
                + "English, French, German, Italian and Spanish, and the Japanese game Japanese alone; "
                + "another plays in the dump's own. It changes with the next game started.");
    }

    private void display() {
        SharedPreferences main = Settings.main(this);
        heading("Graphics");
        check(main, "vulkan", true, "Hardware rasterizer (Vulkan)", "Off draws the 3D in software, much slower.");
        check(main, "turnip", true, "Bundled Turnip driver on Adreno\n" + TurnipApp.status,
                "Takes effect when the app restarts.", true);
        check(main, "gpuShading", false, "Shade vertices on the GPU",
                "Off shades them on the CPU, about 25 times faster on Adreno 660.");
        pickInt(main, "scale", 1, "Resolution", new String[]{"1× · Native (fastest)", "2×", "3×"}, 1);
        pickInt(main, "fps", 3, "Frame rate", new String[]{"Original timing", "Variable · 60 FPS",
                "Variable · 90 FPS", "Variable · 120 FPS"}, 0);
        heading("Screens");
        int oldLayout = main.getBoolean("stacked", false) ? 1 : 0;
        pickInt(main, "layout", oldLayout, "Layout", new String[]{"Single screen · PC menus and HUD",
                "Both screens · Auto", "Large top + small touch panel"}, 0);
        pickInt(main, "aspect", 3, "Top screen shape", new String[]{"5:3 · Original", "16:9", "21:9",
                "Fit display"}, 0);
        heading("Kid Icarus: Uprising");
        slider(Settings.HUD, "HUD and reticle size", 0.5f, 1f, 0.05f, false);
        slider(Settings.PORTRAIT, "Portrait size", 0f, 1f, 0.05f, false);
        slider(Settings.LAND_CAMERA, "Land Battle camera distance", 1f, 1.6f, 0.05f, true);
        note("How far behind Pit the camera stays on the ground. 100% is the game's own.");
        slider(Settings.FIELD_OF_VIEW, "Field of view", 0.8f, 1.5f, 0.05f, true);
        note("How much of the scene the top screen's 3D view takes in during battles; menus keep the game's.");
        label("Battle display (also on the game's More Controls)");
        for (int i = 0; i < Settings.ROW_NAMES.length; i++)
            flag(Settings.ROWS + i, Settings.ROW_NAMES[i], Settings.ROW_HINTS[i]);
        restore("Default presentation", () -> {
            int[] keys = new int[4 + Settings.ROW_NAMES.length];
            for (int i = 0; i < 4; i++) keys[i] = i;
            for (int i = 0; i < Settings.ROW_NAMES.length; i++) keys[4 + i] = Settings.ROWS + i;
            Settings.restore(this, keys);
        });
        note("Graphics and Screens change the next time the game starts; the rest at once.");
    }

    /** the PC port's Keyboard and mouse tab, for the phone's own touch screen */
    private void touch() {
        SharedPreferences controls = Settings.controls(this);
        heading("On-screen controls");
        check(controls, "overlay", true, "On-screen controls", null);
        check(controls, "dynamicOverlay", true, "Controls only in battle",
                "Elsewhere, tap the game's own buttons. Off shows them everywhere.");
        check(controls, "aimStick", false, "On-screen Aim stick", "Dragging on the game aims anyway.");
        check(controls, "dodgeButton", false, "On-screen Dodge button", "Flicking the Move stick dodges anyway, with Flick to Dash on.");
        heading("Aim");
        note("In battle, a finger dragged on the top screen aims, as the PC port's captured mouse.");
        slider(Settings.DRAG_AIR, "Air Battle drag sensitivity", 0.1f, 3f, 0.05f, false);
        slider(Settings.DRAG_LAND, "Land Battle drag sensitivity", 0.1f, 3f, 0.05f, false);
        flag(Settings.DRAG_INVERT_X, "Invert drag horizontally", null);
        flag(Settings.DRAG_INVERT_Y, "Invert drag vertically", null);
        restore("Default touch", () -> {
            controls.edit().remove("overlay").remove("dynamicOverlay").remove("aimStick").remove("dodgeButton").apply();
            Settings.restore(this, Settings.DRAG_AIR, Settings.DRAG_LAND, Settings.DRAG_INVERT_X, Settings.DRAG_INVERT_Y);
        });
    }

    private void controller() {
        SharedPreferences controls = Settings.controls(this);
        heading("Movement");
        note("The left stick always moves Pit.");
        flag(Settings.FLICK_TO_DASH, "Flick to Dash", "Turn off to dash and dodge only with the Dodge button.");
        heading("Aim");
        note("The right stick always aims.");
        slider(Settings.STICK_AIR, "Air Battle stick sensitivity", 0.25f, 3f, 0.05f, false);
        slider(Settings.STICK_LAND, "Land Battle stick sensitivity", 0.25f, 3f, 0.05f, false);
        sliderPercent(controls, "dead", 15, "Stick dead zone", 0, 50);
        check(controls, "stickInvertX", false, "Invert right stick horizontally", null);
        check(controls, "stickInvertY", false, "Invert right stick vertically", null);
        check(controls, "gyro", false, "Gyro aim with the phone", "Also the game's Motion Control.");
        sliderPercent(controls, "gyroGain", 100, "Gyro sensitivity", 25, 400);
        check(controls, "invertYaw", true, "Invert gyro horizontally", null);
        check(controls, "invertPitch", true, "Invert gyro vertically", null);
        heading("Buttons");
        for (int i = 0; i < Controls.KEYS.length; i++) {
            final int index = i;
            String key = "key" + i;
            Button row = new Button(this);
            row.setAllCaps(false);
            row.setText(Controls.NAMES[i] + " · " + Controls.ACTIONS[controls.getInt(key, Controls.DEFAULT[i])]);
            row.setOnClickListener(v -> new AlertDialog.Builder(this).setTitle(Controls.NAMES[index])
                    .setItems(Controls.ACTIONS, (dialog, choice) -> {
                        controls.edit().putInt(key, choice).apply();
                        row.setText(Controls.NAMES[index] + " · " + Controls.ACTIONS[choice]);
                    }).show());
            page.addView(row);
        }
        restore("Default controller", () -> {
            SharedPreferences.Editor edit = controls.edit();
            for (String key : new String[]{"dead", "stickInvertX", "stickInvertY", "gyro", "gyroGain", "invertYaw", "invertPitch"})
                edit.remove(key);
            for (int i = 0; i < Controls.KEYS.length; i++) edit.remove("key" + i);
            edit.apply();
            Settings.restore(this, Settings.FLICK_TO_DASH, Settings.STICK_AIR, Settings.STICK_LAND);
        });
    }

    private void soundInterface() {
        SharedPreferences main = Settings.main(this);
        heading("Sound");
        sliderPercent(main, "volume", 100, "Volume", 0, 100);
        CheckBox mute = new CheckBox(this);
        mute.setText("Mute");
        mute.setChecked(!main.getBoolean("sound", true));
        mute.setOnCheckedChangeListener((v, on) -> main.edit().putBoolean("sound", !on).apply());
        page.addView(mute);
        heading("Interface");
        check(main, "stats", false, "Show the frame rate", "With the renderer and timings, over the game.");
        heading("About");
        note("The UprisingHack icon is \"Winged arrow\" by Lorc (game-icons.net), CC BY 3.0, recolored.");
        note("Game text uses M PLUS 1p, Copyright 2016 The M+ Project Authors, under the SIL Open Font License 1.1 (scripts.sil.org/OFL).");
    }

    // ---- the pieces each tab is made of ----

    private void heading(String text) {
        TextView view = new TextView(this);
        view.setText(text);
        view.setTextSize(16);
        view.setTypeface(Typeface.DEFAULT_BOLD);
        view.setTextColor(SKY);
        view.setPadding(0, dp(18), 0, dp(4));
        page.addView(view);
    }

    private void label(String text) {
        TextView view = new TextView(this);
        view.setText(text);
        view.setPadding(0, dp(10), 0, dp(2));
        page.addView(view);
    }

    private void note(String text) {
        TextView view = new TextView(this);
        view.setText(text);
        view.setTextSize(13);
        view.setTextColor(SOFT);
        view.setPadding(dp(4), 0, 0, dp(6));
        page.addView(view);
    }

    private void button(String text, Runnable action) {
        Button button = new Button(this);
        button.setAllCaps(false);
        button.setText(text);
        button.setOnClickListener(v -> action.run());
        page.addView(button, new LinearLayout.LayoutParams(-2, -2));
    }

    /** a Restore Defaults button, asking first as the PC port's does */
    private void restore(String text, Runnable action) {
        View gap = new View(this);
        page.addView(gap, new LinearLayout.LayoutParams(1, dp(12)));
        button(text, () -> new AlertDialog.Builder(this).setMessage(text + "?")
                .setPositiveButton("Restore", (d, i) -> { action.run(); show(tab); })
                .setNegativeButton("Cancel", null).show());
    }

    private void check(SharedPreferences prefs, String key, boolean fallback, String text, String hint) {
        check(prefs, key, fallback, text, hint, false);
    }

    private void check(SharedPreferences prefs, String key, boolean fallback, String text, String hint, boolean now) {
        CheckBox box = new CheckBox(this);
        box.setText(text);
        box.setChecked(prefs.getBoolean(key, fallback));
        box.setOnCheckedChangeListener((v, on) -> {
            SharedPreferences.Editor edit = prefs.edit().putBoolean(key, on);
            // read before the next start, which may be a restart
            if (now) edit.commit(); else edit.apply();
        });
        page.addView(box);
        if (hint != null) note(hint);
    }

    /** an on/off setting the game reads */
    private void flag(int key, String text, String hint) {
        CheckBox box = new CheckBox(this);
        box.setText(text);
        box.setChecked(Settings.value(this, key) > .5f);
        box.setOnCheckedChangeListener((v, on) -> Settings.put(this, key, on ? 1f : 0f));
        page.addView(box);
        if (hint != null) note(hint);
    }

    /** a slider for a number the game reads, from low to high in steps */
    private void slider(int key, String text, float low, float high, float step, boolean percent) {
        TextView label = new TextView(this);
        label.setPadding(0, dp(8), 0, 0);
        SeekBar bar = new SeekBar(this);
        int steps = Math.round((high - low) / step);
        bar.setMax(steps);
        Runnable shown = () -> {
            float value = low + bar.getProgress() * step;
            label.setText(text + " · " + (percent ? Math.round(value * 100) + "%" : String.format(java.util.Locale.US, "%.2f", value)));
        };
        bar.setProgress(Math.round((Math.max(low, Math.min(high, Settings.value(this, key))) - low) / step));
        shown.run();
        bar.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            public void onStartTrackingTouch(SeekBar b) {}
            public void onStopTrackingTouch(SeekBar b) {}
            public void onProgressChanged(SeekBar b, int n, boolean user) {
                shown.run();
                if (user) Settings.put(SettingsActivity.this, key, low + n * step);
            }
        });
        page.addView(label);
        page.addView(bar);
    }

    /** a slider for a whole percent kept as an int */
    private void sliderPercent(SharedPreferences prefs, String key, int fallback, String text, int low, int high) {
        TextView label = new TextView(this);
        label.setPadding(0, dp(8), 0, 0);
        SeekBar bar = new SeekBar(this);
        bar.setMin(low);
        bar.setMax(high);
        bar.setProgress(prefs.getInt(key, fallback));
        label.setText(text + " · " + bar.getProgress() + "%");
        bar.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            public void onStartTrackingTouch(SeekBar b) {}
            public void onStopTrackingTouch(SeekBar b) {}
            public void onProgressChanged(SeekBar b, int n, boolean user) {
                label.setText(text + " · " + n + "%");
                if (user) prefs.edit().putInt(key, n).apply();
            }
        });
        page.addView(label);
        page.addView(bar);
    }

    interface Picked { void at(int index); }

    private void pick(String title, String[] items, int current, Picked picked) {
        Button button = new Button(this);
        button.setAllCaps(false);
        int[] now = {current};
        button.setText(title + " · " + items[current]);
        button.setOnClickListener(v -> new AlertDialog.Builder(this).setTitle(title)
                .setSingleChoiceItems(items, now[0], (dialog, i) -> {
                    now[0] = i;
                    picked.at(i);
                    button.setText(title + " · " + items[i]);
                    dialog.dismiss();
                }).show());
        page.addView(button);
    }

    /** a choice kept as an int, offset from its index (Resolution keeps 1 to 3) */
    private void pickInt(SharedPreferences prefs, String key, int fallback, String title, String[] items, int offset) {
        int current = Math.max(0, Math.min(items.length - 1, prefs.getInt(key, fallback) - offset));
        pick(title, items, current, i -> prefs.edit().putInt(key, i + offset).apply());
    }
}
