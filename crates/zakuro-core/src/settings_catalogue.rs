//! Menu metadata shared by the native pages and the frontend.
#[macro_export]
macro_rules! binding_catalogue {
    ($consume:ident) => { $consume! {
        MoveUp, Movement, [], "Move Forward";
        MoveDown, Movement, [], "Move Back";
        MoveLeft, Movement, [], "Move Left";
        MoveRight, Movement, [], "Move Right";
        Walk, Movement, [KeyboardMouse], "Walk (hold)";
        Dodge, Movement, [], "Dodge", (2, "dodge", "Dodge", Boot, "Dodge in the direction you are moving.");
        AimUp, Aim, [], "Aim Up";
        AimDown, Aim, [], "Aim Down";
        AimLeft, Aim, [], "Aim Left";
        AimRight, Aim, [], "Aim Right";
        Aim, Aim, [], "Take Aim (hold)", (1, "aim", "Take Aim", Target, "Hold to show the reticle and zoom in\nwith Modern Aiming.");
        Attack, Combat, [], "Attack", (0, "attack", "Attack", Bolt, "Fire your weapon or strike a nearby\nfoe.");
        UsePower, Combat, [], "Use Power", (3, "use_power", "Use Power", Powers, "Use the currently selected Power.");
        PreviousPower, Combat, [], "Previous Power", (4, "previous_power", "Previous Power", Powers, "Select the previous Power in the list.");
        NextPower, Combat, [], "Next Power", (5, "next_power", "Next Power", Powers, "Select the next Power in the list.");
        VehicleAbility, Vehicles, [], "Vehicle Ability", (7, "vehicle_ability", "Vehicle Ability", Bolt, "Use the vehicle's special ability.");
        ExitVehicle, Vehicles, [], "Exit Vehicle", (8, "exit_vehicle", "Exit Vehicle", Boot, "Get out of the current vehicle.");
        ChangeView, Combat, [], "Change View", (6, "change_view", "Change View", Camera, "Use the Change View action during\nbattle.");
        GyroAim, Aim, [Controller], "Gyro Aim (hold)", (9, "gyro_aim", "Gyro Aim", Gyro, "Hold to aim with motion when Gyro Mode\nis set to Hold.");
        Pause, Combat, [], "Pause", (10, "pause", "Pause", Pause, "Open the Pause screen during battle.");
        NavigateUp, Screens, [], "Menu Up";
        NavigateDown, Screens, [], "Menu Down";
        NavigateLeft, Screens, [], "Menu Left";
        NavigateRight, Screens, [], "Menu Right";
        Confirm, Screens, [], "Confirm";
        Back, Screens, [], "Back";
        Skip, Screens, [], "Skip Scene";
        OpenMenu, Screens, [Controller], "UprisingHack Menu";
        PreviousIdol, Idols, [], "Previous Idol";
        NextIdol, Idols, [], "Next Idol";
        ZoomIn, Idols, [], "Zoom In";
        ZoomOut, Idols, [], "Zoom Out";
        IdolViewOrbit, Idols, [Controller], "Idol View Orbit";
    }};
}

#[macro_export]
macro_rules! preference_catalogue {
    ($consume:ident $(, $prefix:ident)?) => { $consume! {
        $($prefix)?
        Behavior {
            walk_speed, movement.walk_lean, Movement::WALK_LEAN, 0.05, true, Saved, Movement, "Walk Speed", "Walk speed", "How far the movement keys push the stick while walking. Higher is faster; Pit never dashes while walking.";
        }
        Aim {
            air_mouse_sensitivity, aim.air_mouse_sensitivity, Aim::MOUSE_SENSITIVITY, 0.05, false, Saved, Mouse, "Air Mouse Sensitivity", "Air Battle mouse sensitivity", "";
            land_mouse_sensitivity, aim.land_mouse_sensitivity, Aim::MOUSE_SENSITIVITY, 0.05, false, Saved, Mouse, "Land Mouse Sensitivity", "Land Battle mouse sensitivity", "";
            air_stick_sensitivity, aim.air_stick_sensitivity, Aim::STICK_SENSITIVITY, 0.05, false, Saved, Stick, "Air Stick Sensitivity", "Air Battle stick sensitivity", "";
            land_stick_sensitivity, aim.land_stick_sensitivity, Aim::STICK_SENSITIVITY, 0.05, false, Saved, Stick, "Land Stick Sensitivity", "Land Battle stick sensitivity", "";
            gyro_sensitivity, aim.gyro_sensitivity, Aim::GYRO_SENSITIVITY, 0.05, false, Saved, Stick, "Gyro Sensitivity", "Gyro sensitivity", "";
            dead_zone, aim.dead_zone, Aim::DEAD_ZONE, 0.01, false, Saved, Stick, "Dead Zone", "Stick dead zone", "How far a stick leans before it counts.";
        }
        Camera {
            field_of_view, presentation.field_of_view, Presentation::FIELD_OF_VIEW, 0.05, true, View, Camera, "Field of View", "Field of view", "How much of the scene the top screen's 3D view takes in during battles; menus keep the game's. 100% is the game's own; the game's zooms still apply on top.";
            land_camera_distance, presentation.land_camera_distance, Presentation::LAND_CAMERA, 0.05, true, View, Camera, "Camera Distance", "Land Battle camera distance", "How far behind Pit the camera stays on the ground. 100% is the game's own.";
            idol_view_sensitivity, aim.idol_view_sensitivity, (0.25, 3.0), 0.05, false, Saved, Idols, "Idol View Orbit", "Idol View orbit sensitivity", "";
        }
        Desktop {
        }
        ; Toggles {
            Both, movement.flick_to_dash, "Flick to Dash", "Turn off to dash and dodge only with the Dodge binding.";
            Movement, movement.walk_by_default, "Walk by default", "In Land Battles, the movement keys walk by themselves; holding Run dashes and sprints, and letting go returns to walking. Air Battles stay at full speed, where Run dashes.", ("walk", "Walk by Default");
            Mouse, aim.mouse_acceleration, "Mouse acceleration", "Fast mouse swipes turn farther in Air and Land Battles. Slow movements keep your usual sensitivity.", ("mouseaccel", "Mouse acceleration");
            Mouse, aim.mouse_invert_x, "Invert mouse horizontally", "", ("mousex", "Invert Mouse X");
            Mouse, aim.mouse_invert_y, "Invert mouse vertically", "", ("mousey", "Invert Mouse Y");
            Stick, aim.stick_invert_x, "Invert right stick horizontally", "";
            Stick, aim.stick_invert_y, "Invert right stick vertically", "", ("sticky", "Invert Stick Y");
            Stick, aim.gyro_invert_x, "Invert gyro horizontally", "";
            Stick, aim.gyro_invert_y, "Invert gyro vertically", "", ("gyroy", "Invert Gyro Y");
            AimMode, aim.modern_aiming, "Modern aiming", "In Land Battles, hide the reticle until Take Aim (hold) is held, pull the neutral camera further back, and zoom in while aiming.";
            Stick, aim.aim_assist, "Controller aim assist", "With Modern aiming on, snap onto nearby enemies when pressing Take Aim (hold) and gently track them while aiming with a controller.";
        }
    }};
}

// Expand both catalogues for native On/Off rows, omitting desktop-only flags.
macro_rules! native_toggles {
    ($consume:ident Behavior $behavior:tt Aim $aim:tt Camera $camera:tt Desktop $desktop:tt ; Toggles {
        $($group:ident, $section:ident.$field:ident, $label:literal, $help:literal $(, ($body:literal, $short:literal))?;)*
    }) => {
        crate::hud_settings!($consume, { $($( $field, $body, $short; )?)* });
    };
}
pub(crate) use native_toggles;
