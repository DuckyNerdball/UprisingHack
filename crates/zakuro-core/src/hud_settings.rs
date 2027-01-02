//! The HUD rows, in display order. A single list feeds both crates without
//! making the emulated console depend on the frontend or its preferences.
//! A step names its typed binding. A toggle also names its existing Controls
//! body, runtime flag and localized art. Show FPS belongs to Display.
#[macro_export]
macro_rules! hud_settings {
    ($consume:ident $(, $prefix:tt)?) => {
        $consume! {
            $($prefix)?
            steps {
                hud_scale: slider(HUD, 0.05), 0.7, "HUD Scale", "HUD and reticle size", "1 is the size the game draws them.";
                target_markers: choice(TargetMarkers), zakuro_gpu::TargetMarkers::Normal, "Markers", "Item and enemy markers", "Size of the triangles above items and enemies. Small is half size.";
                portrait_scale: slider(PORTRAIT, 0.05), 0.5, "Portrait Scale", "Portrait size", "The talking portraits on the top screen, 0 for none.";
            }
            toggles {
                show_health: health, true, "health", "Health", "Health", "Pit's health and, in Together, your name with it.", Art::Darkshade(darkshade::HEALTH_DISPLAY);
                show_score: score, true, "score", "Score", "Score", "The score's label and number. Points still count.", Art::Darkshade(darkshade::SCORE_DISPLAY);
                show_battery: battery, false, "battery", "Battery", "Battery", "The console's battery indicator.", Art::Darkshade(darkshade::BATTERY_DISPLAY);
                show_view: view, true, "view", "View Prompt", "Change View prompt", "Show the Change View prompt in battle.", Art::Darkshade(darkshade::VIEW_DISPLAY);
                show_portraits: portraits, true, "portraits", "Portraits", "Portraits", "The talking characters' portraits, on either screen. Their lines still show.", Art::Lettered(Word::Portraits);
                show_special_orb: special_orb, true, "specialorb", "Special Orb", "Special Attack orb", "The blue orb that fills for a Special Attack. It still charges and fires.", Art::Lettered(Word::SpecialOrb);
                show_powers: powers, true, "powers", "Powers", "Powers list", "Only the Powers list is hidden. Powers still work.", Art::Lettered(Word::Powers);
                show_hearts: hearts, true, "hearts", "Hearts", "Hearts", "The intensity and hearts beside the chapter title. Hearts are still collected.", Art::Lettered(Word::Hearts);
                show_wifi: wifi, true, "wifi", "Wi-Fi Icon", "Wi-Fi", "The console's connection indicator in lobbies, transitions and Together.", Art::Lettered(Word::Text("Wi-Fi Icon"));
                show_autosave: autosave, true, "autosave", "Autosave Icon", "Autosave", "The yellow autosave indicator. The game still saves.", Art::Darkshade(darkshade::AUTOSAVE_DISPLAY);
            }
        }
    };
}
