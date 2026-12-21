package io.github.patricksmill.uprising;

import android.content.Context;
import android.content.SharedPreferences;

/**
 * Where each setting is kept, and the ones the running game reads, numbered as
 * controls.rs's key module numbers them. The start screen's choices stay in
 * MainActivity's file and the controller's in "controls", as before.
 */
final class Settings {
    private Settings() {}

    static SharedPreferences main(Context c) { return c.getSharedPreferences(MainActivity.class.getName(), 0); }
    static SharedPreferences controls(Context c) { return c.getSharedPreferences("controls", 0); }
    static SharedPreferences game(Context c) { return c.getSharedPreferences("game", 0); }

    static final int HUD = 0, PORTRAIT = 1, LAND_CAMERA = 2, FIELD_OF_VIEW = 3, FLICK_TO_DASH = 4,
            DRAG_AIR = 5, DRAG_LAND = 6, DRAG_INVERT_X = 7, DRAG_INVERT_Y = 8, STICK_AIR = 9, STICK_LAND = 10,
            SHOW_FPS = 11, MOTION = 12, ROWS = 13, LANGUAGE = 23;
    /** the "game" file's name for each key the game reads; SHOW_FPS and MOTION live elsewhere */
    static final String[] NAMES = {"hudScale", "portraitScale", "landCamera", "fieldOfView", "flickToDash",
            "dragAir", "dragLand", "dragInvertX", "dragInvertY", "stickAir", "stickLand", null, null,
            "showHealth", "showScore", "showBattery", "showWifi", "showView", "showAutosave", "showPortraits",
            "showSpecialOrb", "showPowers", "showHearts", "language"};
    static final float[] DEFAULTS = {0.7f, 0.5f, 1.25f, 1f, 1f, 1f, 1f, 0f, 0f, 1f, 1f, 0f, 0f,
            1f, 1f, 0f, 1f, 1f, 1f, 1f, 1f, 1f, 1f, 1f};
    static final String[] ROW_NAMES = {"Health", "Score", "Battery", "Wi-Fi", "Change View prompt", "Autosave",
            "Portraits", "Special Attack orb", "Powers list", "Hearts"};
    static final String[] ROW_HINTS = {"Pit's health.", "The score's label and number. Points still count.",
            "The console's battery indicator.", "The console's Wi-Fi indicator, in lobbies, transitions and Together.",
            null, "The yellow autosave indicator. The game still saves.",
            "The talking characters' portraits. Their lines still show.",
            "The blue orb that fills for a Special Attack. It still charges and fires.",
            "The list of Powers on the bottom screen. Only its drawing is hidden.",
            "The box beside the chapter title with the intensity and the hearts collected."};

    static float value(Context c, int key) {
        if (key == SHOW_FPS) return main(c).getBoolean("stats", false) ? 1f : 0f;
        if (key == MOTION) return controls(c).getBoolean("gyro", false) ? 1f : 0f;
        return game(c).getFloat(NAMES[key], DEFAULTS[key]);
    }

    static void put(Context c, int key, float value) {
        if (key == SHOW_FPS) main(c).edit().putBoolean("stats", value > .5f).apply();
        else if (key == MOTION) controls(c).edit().putBoolean("gyro", value > .5f).apply();
        else game(c).edit().putFloat(NAMES[key], value).apply();
    }

    /** every setting the game reads, into the native side */
    static void push(Context c) {
        for (int key = 0; key < NAMES.length; key++) Controls.set(key, value(c, key));
    }

    /** a Row or Flick to Dash the player toggled in the game's own menus, kept; true when any was */
    static boolean pull(Context c) {
        if (!Controls.changed()) return false;
        for (int key = 0; key < NAMES.length; key++) {
            float now = Controls.get(key);
            if (now != value(c, key)) put(c, key, now);
        }
        return true;
    }

    /** a "game" file setting back to the PC port's default */
    static void restore(Context c, int... keys) {
        SharedPreferences.Editor edit = game(c).edit();
        for (int key : keys) if (NAMES[key] != null) edit.remove(NAMES[key]);
        edit.apply();
    }
}
