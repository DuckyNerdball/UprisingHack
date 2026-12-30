//! The keyboard, mouse and controller of the `play` window, with the port's own bindings.
use std::collections::HashSet;

use winit::event::{MouseButton, MouseScrollDelta};
use winit::keyboard::KeyCode;
use zakuro::bindings::{Action, ActionBindings, Context, Source, Wheel};
use zakuro::gamepad::{Button as PadButton, Gamepads, Gyroscope, Sticks};
use zakuro::gyro::Gyro;
use zakuro::input::Keyboard;
use zakuro::preferences::{Aim, Movement};
use zakuro::settings::{Keys, PadButtons};
use zakuro_core::aim_mouse::{AimMouse, AnalogAim};
use zakuro_core::services::hid::{InputState, PadState};

trait GamepadSource {
    fn poll(&mut self) -> Vec<(PadButton, bool)>;
    fn gyroscope(&self) -> Gyroscope;
    fn disconnected(&mut self) -> bool;
    fn apply(&self, input: InputState, sticks: Sticks, use_c_stick: bool) -> InputState;
}

impl GamepadSource for Gamepads {
    fn poll(&mut self) -> Vec<(PadButton, bool)> {
        Gamepads::poll(self)
    }

    fn gyroscope(&self) -> Gyroscope {
        Gamepads::gyroscope(self)
    }

    fn disconnected(&mut self) -> bool {
        Gamepads::disconnected(self)
    }

    fn apply(&self, input: InputState, sticks: Sticks, use_c_stick: bool) -> InputState {
        Gamepads::apply(self, input, sticks, use_c_stick)
    }
}

pub struct Controls {
    held: Keyboard,
    /// `None` in deterministic tests that isolate controller hardware polling.
    gamepads: Option<Box<dyn GamepadSource>>,
    gyro: Gyro,
    aim: Aim,
    /// what the controller holds counts only in front
    pub focused: bool,
    keys: HashSet<KeyCode>,
    wheel: f32,
    /// what the presses since the last refresh start, tagged by input source
    started: Vec<(Source, Action)>,
}

impl Controls {
    fn with_gamepads(gamepads: Option<Box<dyn GamepadSource>>) -> Controls {
        let mut held = Keyboard::new(Keys::default());
        held.set_bindings(Some(ActionBindings::default()));
        let movement = Movement::default();
        held.set_walk(movement.walk_lean(), movement.walk_by_default);
        Controls {
            held,
            gamepads,
            gyro: Gyro::new(),
            aim: Aim::default(),
            focused: true,
            keys: HashSet::new(),
            wheel: 0.0,
            started: Vec::new(),
        }
    }

    pub fn new() -> Controls {
        Self::with_gamepads(Some(Box::new(Gamepads::new(PadButtons::default()))))
    }

    #[cfg(test)]
    pub(crate) fn without_gamepads() -> Controls {
        Self::with_gamepads(None)
    }

    /// Whether a key went down just now. The system repeats held ones.
    /// Presses while unfocused are ignored; releases are always processed.
    pub fn key(&mut self, key: KeyCode, pressed: bool) -> bool {
        if pressed && !self.focused {
            return false;
        }
        let new = if pressed { self.keys.insert(key) } else { self.keys.remove(&key) };
        if new {
            self.press(Source::Key(key), pressed);
        }
        new && pressed
    }

    pub fn button(&mut self, button: MouseButton, pressed: bool) {
        self.press(Source::Mouse(button), pressed);
    }

    /// Each whole notch taps what the wheel is bound to.
    pub fn wheel(&mut self, delta: MouseScrollDelta) {
        self.wheel += zakuro::wheel_turn(delta);
        while self.wheel.abs() >= 1.0 {
            let way = if self.wheel > 0.0 { Wheel::Up } else { Wheel::Down };
            self.wheel -= self.wheel.signum();
            self.held.notch(Source::Wheel(way));
        }
    }

    /// A point of the bottom screen.
    pub fn touch(&mut self, at: Option<(u16, u16)>) {
        self.held.touch(at);
    }

    /// The mouse went back to pointing, so its buttons no longer attack.
    pub fn release_mouse(&mut self) {
        self.held.release_where(|source| matches!(source, Source::Mouse(_)));
        self.held.release_notches();
        self.wheel = 0.0;
        self.started
            .retain(|(source, _)| !matches!(source, Source::Mouse(_) | Source::Wheel(_)));
    }

    /// The window is behind another, which gets the keys from now on.
    pub fn release(&mut self) {
        self.keys.clear();
        self.started.clear();
        self.wheel = 0.0;
        self.held.release();
    }

    fn press(&mut self, source: Source, pressed: bool) {
        let started = self.held.source(source, pressed);
        self.started.extend(started.into_iter().map(|action| (source, action)));
    }

    /// Reads the controllers, and gives the input of the game's next refresh. `context` is what the game shows.
    pub fn next(&mut self, mouse: &mut AimMouse, frame: u64, context: Context) -> InputState {
        self.held.set_context(context);
        self.held.set_on_land(mouse.on_land());
        if let Some(gamepads) = &mut self.gamepads {
            let events = gamepads.poll();
            let gyro_sample = gamepads.gyroscope();
            let disconnected = gamepads.disconnected();
            for (button, pressed) in events {
                if self.focused || !pressed {
                    self.press(Source::Pad(button), pressed);
                }
            }
            self.gyro.update(gyro_sample);
            if disconnected {
                self.held.release_where(|source| matches!(source, Source::Pad(_)));
                self.started
                    .retain(|(source, _)| !matches!(source, Source::Pad(_)));
            }
        }
        let mut actions: Vec<Action> = std::mem::take(&mut self.started)
            .into_iter()
            .map(|(_, action)| action)
            .collect();
        actions.extend(self.held.step_notches());
        zakuro::do_actions(mouse, frame, actions);

        mouse.analog = AnalogAim::default();
        let mut input = self.held.state();
        let battle = context == Context::Gameplay;
        let mut turning = [0.0; 3];
        if self.focused {
            if let Some(gamepads) = &self.gamepads {
                let sticks = Sticks { dead_zone: self.aim.dead_zone, ..Sticks::default() };
                input = gamepads.apply(input, sticks, true);
                turning = self.gyro.turning(&self.aim, battle, self.held.gyro_held());
            }
        }
        if battle {
            mouse.analog = zakuro::take_analog_aim(&self.aim, &mut input, turning);
        }
        // as the port does for the controls video before Chapter 1
        if input.buttons.contains(PadState::B) && mouse.quit_shown(frame) {
            input.buttons.set(PadState::START, true);
        }
        input
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdl3::gamepad::{Axis, Button};
    use sdl3::joystick::{JoystickType, VirtualJoystickDescription};

    const PLAYS: Context = Context::Gameplay;

    /// One test for all, since SDL wants to be used from a single thread.
    #[test]
    fn the_ports_bindings_play_the_game() {
        // no real controller: someone may be playing with it
        sdl3::hint::set("SDL_JOYSTICK_HIDAPI", "0");
        sdl3::hint::set("SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT", "0x0000/0x0000");
        let mut controls = Controls::new();
        let mut mouse = AimMouse::default();
        let mouse = &mut mouse;

        controls.next(mouse, 0, PLAYS);
        assert!(controls.key(KeyCode::KeyW, true));
        assert!(!controls.key(KeyCode::KeyW, true), "it was held already");
        controls.button(MouseButton::Left, true);
        controls.touch(Some((12, 34)));
        let input = controls.next(mouse, 1, PLAYS);
        assert_eq!((input.circle_x, input.circle_y, input.touch), (0.0, 1.0, Some((12, 34))));
        assert_eq!(input.buttons, PadState::L);
        controls.release_mouse();
        assert_eq!(controls.next(mouse, 2, PLAYS).buttons, PadState::empty());
        controls.key(KeyCode::ShiftLeft, true);
        assert_eq!(controls.next(mouse, 3, PLAYS).circle_y, 0.5);
        controls.release();
        assert_eq!(controls.next(mouse, 4, PLAYS), InputState::default());

        // two halves of a notch tap once
        controls.wheel(MouseScrollDelta::LineDelta(0.0, 0.5));
        assert_eq!(controls.next(mouse, 5, PLAYS).buttons, PadState::empty());
        controls.wheel(MouseScrollDelta::LineDelta(0.0, 0.5));
        assert_eq!(controls.next(mouse, 6, PLAYS).buttons, PadState::LEFT);

        // a controller that only this program sees
        let sdl = sdl3::init().unwrap();
        let system = sdl.joystick().unwrap();
        let axes = [Axis::LeftX, Axis::LeftY, Axis::RightX, Axis::RightY, Axis::TriggerLeft, Axis::TriggerRight];
        let described = VirtualJoystickDescription::new().joystick_type(JoystickType::Gamepad).with_button(Button::South);
        let described = axes.into_iter().fold(described, |described, axis| described.with_axis(axis));
        // it goes away with this
        let attached = system.attach_virtual_joystick(described).unwrap();
        let pad = system.open(attached.id()).unwrap();
        let (right_x, right_trigger, south) = (2, 5, 0);
        // at rest the triggers are at their lowest
        pad.set_virtual_axis(4, i16::MIN).unwrap();
        pad.set_virtual_axis(right_trigger, i16::MIN).unwrap();
        for frame in 7..12 {
            controls.next(mouse, frame, PLAYS);
        }
        controls.focused = true;
        pad.set_virtual_axis(1, i16::MIN).unwrap();
        pad.set_virtual_axis(right_x, i16::MAX).unwrap();
        pad.set_virtual_axis(right_trigger, i16::MAX).unwrap();
        pad.set_virtual_button(south, true).unwrap();
        // what is set arrives with SDL's next update
        controls.next(mouse, 12, PLAYS);
        let input = controls.next(mouse, 13, PLAYS);
        assert!(input.circle_y > 0.95, "up is forward: {input:?}");
        assert!(input.buttons.contains(PadState::L), "the right trigger attacks: {input:?}");
        // the right stick aims through the port's own hooks, and the game does not see it
        assert_eq!((input.c_stick_x, input.c_stick_y), (0.0, 0.0));
        assert!(mouse.analog.stick[0] > 0.95 && mouse.analog.stick[1].abs() < 0.05);
        assert!(mouse.analog.stick_sensitivity.iter().all(|&turns| turns > 0.0));
        // in a menu the same button confirms
        pad.set_virtual_button(south, false).unwrap();
        controls.next(mouse, 14, PLAYS);
        controls.next(mouse, 15, PLAYS);
        pad.set_virtual_button(south, true).unwrap();
        controls.next(mouse, 16, Context::Screens);
        assert!(controls.next(mouse, 17, Context::Screens).buttons.contains(PadState::A));
        assert_eq!(mouse.analog.stick, [0.0; 2]);
        // behind another window it does nothing
        controls.focused = false;
        assert_eq!(controls.next(mouse, 18, PLAYS).circle_y, 0.0);
    }

    #[test]
    fn focus_loss_clears_held_inputs_wheel_and_touch_and_allows_fresh_press() {
        let mut controls = Controls::without_gamepads();
        let mut mouse = AimMouse::default();
        controls.next(&mut mouse, 0, PLAYS);

        // Hold multiple keyboard inputs, mouse buttons, a queued wheel notch + partial delta,
        // and an active bottom-screen touch drag.
        assert!(controls.key(KeyCode::KeyW, true));
        assert!(controls.key(KeyCode::KeyD, true));
        assert!(controls.key(KeyCode::ShiftLeft, true));
        assert!(controls.key(KeyCode::ControlLeft, true));
        controls.button(MouseButton::Left, true);
        controls.button(MouseButton::Right, true);
        controls.wheel(MouseScrollDelta::LineDelta(0.0, 1.0));
        controls.wheel(MouseScrollDelta::LineDelta(0.0, 0.5));
        controls.touch(Some((120, 90)));
        controls.touch(Some((160, 120)));

        // Focus loss clears all state, including queued actions and partial wheel residue.
        controls.focused = false;
        controls.release();
        assert!(controls.started.is_empty());
        assert!(controls.keys.is_empty());
        assert_eq!(controls.wheel, 0.0);

        // Next two input samples must have zero stuck buttons, actions, movement, or touch.
        assert_eq!(controls.next(&mut mouse, 1, PLAYS), InputState::default());
        assert_eq!(controls.next(&mut mouse, 2, PLAYS), InputState::default());

        // Focus returns: a half-notch wheel delta must not combine with pre-blur residue.
        controls.focused = true;
        controls.wheel(MouseScrollDelta::LineDelta(0.0, 0.5));
        assert_eq!(controls.next(&mut mouse, 3, PLAYS), InputState::default());

        // Fresh press works once; OS key-repeat does not re-trigger.
        assert!(controls.key(KeyCode::KeyW, true));
        assert!(!controls.key(KeyCode::KeyW, true));
        controls.button(MouseButton::Left, true);
        controls.touch(Some((40, 50)));
        let resumed = controls.next(&mut mouse, 4, PLAYS);
        assert_eq!(resumed.circle_y, 1.0);
        assert_eq!(resumed.buttons, PadState::L);
        assert_eq!(resumed.touch, Some((40, 50)));
    }

    #[test]
    fn mouse_release_preserves_keyboard_and_drops_mouse_actions() {
        let mut controls = Controls::without_gamepads();
        let mut mouse = AimMouse::default();
        controls.next(&mut mouse, 0, PLAYS);

        // Hold keyboard movement + Dodge alongside mouse attack, UsePower, and wheel notches.
        assert!(controls.key(KeyCode::KeyW, true));
        assert!(controls.key(KeyCode::ControlLeft, true));
        controls.button(MouseButton::Left, true);
        controls.button(MouseButton::Right, true);
        controls.wheel(MouseScrollDelta::LineDelta(0.0, 1.0));
        controls.wheel(MouseScrollDelta::LineDelta(0.0, 0.5));

        controls.release_mouse();

        // Mouse-started UsePower must be dropped while keyboard-started Dodge survives.
        assert!(
            !controls
                .started
                .iter()
                .any(|(_, action)| *action == Action::UsePower),
            "mouse-originated UsePower survived release_mouse"
        );
        assert!(
            controls
                .started
                .iter()
                .any(|(_, action)| *action == Action::Dodge),
            "keyboard-originated Dodge was dropped by release_mouse"
        );
        assert_eq!(controls.wheel, 0.0);

        // Next two samples preserve held keyboard movement while mouse/wheel remain clear.
        let s1 = controls.next(&mut mouse, 1, PLAYS);
        let s2 = controls.next(&mut mouse, 2, PLAYS);
        assert_eq!((s1.circle_y, s1.buttons), (1.0, PadState::empty()));
        assert_eq!((s2.circle_y, s2.buttons), (1.0, PadState::empty()));
        assert!(controls.started.is_empty());

        // Releasing held keys returns cleanly to neutral.
        assert!(!controls.key(KeyCode::KeyW, false));
        assert!(!controls.key(KeyCode::ControlLeft, false));
        assert_eq!(controls.next(&mut mouse, 3, PLAYS), InputState::default());
    }

    #[test]
    fn context_changes_consecutive_releases_and_hundred_cycle_recovery() {
        let mut controls = Controls::without_gamepads();
        let mut mouse = AimMouse::default();
        let mut frame = 0u64;
        controls.next(&mut mouse, frame, PLAYS);

        for cycle in 0..100u64 {
            frame += 1;
            controls.focused = true;

            // 1. Multi-input hold + queued wheel + touch drag -> two consecutive focus-loss releases.
            assert!(controls.key(KeyCode::KeyW, true));
            assert!(controls.key(KeyCode::KeyA, true));
            controls.button(MouseButton::Left, true);
            controls.button(MouseButton::Right, true);
            controls.wheel(MouseScrollDelta::LineDelta(0.0, 1.5));
            controls.touch(Some(((cycle % 300) as u16, 110)));
            controls.touch(Some((((cycle + 10) % 300) as u16, 140)));

            controls.focused = false;
            controls.release();
            controls.release();
            assert!(controls.started.is_empty());
            assert_eq!(controls.wheel, 0.0);
            frame += 1;
            assert_eq!(controls.next(&mut mouse, frame, PLAYS), InputState::default());
            frame += 1;
            assert_eq!(controls.next(&mut mouse, frame, PLAYS), InputState::default());

            // 2. Focus returns -> fresh press works once, then two consecutive mouse-only releases
            //    preserve held keyboard input.
            controls.focused = true;
            assert!(controls.key(KeyCode::KeyW, true));
            assert!(!controls.key(KeyCode::KeyW, true));
            controls.button(MouseButton::Left, true);
            controls.button(MouseButton::Right, true);
            controls.wheel(MouseScrollDelta::LineDelta(0.0, 1.0));
            controls.release_mouse();
            controls.release_mouse();
            frame += 1;
            let after_mouse_rel_1 = controls.next(&mut mouse, frame, PLAYS);
            frame += 1;
            let after_mouse_rel_2 = controls.next(&mut mouse, frame, PLAYS);
            assert_eq!(
                (after_mouse_rel_1.circle_y, after_mouse_rel_1.buttons),
                (1.0, PadState::empty())
            );
            assert_eq!(
                (after_mouse_rel_2.circle_y, after_mouse_rel_2.buttons),
                (1.0, PadState::empty())
            );

            // 3. Context switch Gameplay -> Screens drops wheel notches and updates bindings,
            //    then Screens -> Gameplay and release leaves two clean samples.
            controls.wheel(MouseScrollDelta::LineDelta(0.0, 1.0));
            controls.touch(Some((80, 60)));
            frame += 1;
            let in_screens = controls.next(&mut mouse, frame, Context::Screens);
            assert_eq!(in_screens.buttons, PadState::empty());
            assert_eq!(in_screens.touch, Some((80, 60)));

            frame += 1;
            let back_in_battle = controls.next(&mut mouse, frame, PLAYS);
            assert_eq!(back_in_battle.buttons, PadState::empty());

            controls.release();
            frame += 1;
            assert_eq!(controls.next(&mut mouse, frame, PLAYS), InputState::default());
            frame += 1;
            assert_eq!(controls.next(&mut mouse, frame, PLAYS), InputState::default());
        }
    }

    #[test]
    fn unfocused_presses_ignored_releases_allowed_and_modifier_chords_recover() {
        let mut controls = Controls::without_gamepads();
        let mut mouse = AimMouse::default();
        controls.next(&mut mouse, 0, PLAYS);

        // Modifier chord: ShiftLeft + KeyW walks (0.5); releasing ShiftLeft returns to full run (1.0).
        assert!(controls.key(KeyCode::ShiftLeft, true));
        assert!(controls.key(KeyCode::KeyW, true));
        assert!(!controls.key(KeyCode::KeyW, true), "OS repeat must not re-trigger");
        let walking = controls.next(&mut mouse, 1, PLAYS);
        assert_eq!(walking.circle_y, 0.5);

        assert!(!controls.key(KeyCode::ShiftLeft, false));
        let running = controls.next(&mut mouse, 2, PLAYS);
        assert_eq!(running.circle_y, 1.0);

        // Focus loss between press and release clears state; release while unfocused is safe.
        controls.focused = false;
        controls.release();
        assert!(!controls.key(KeyCode::KeyD, true), "unfocused press must be ignored");
        assert!(!controls.key(KeyCode::KeyW, false), "release while unfocused is allowed");
        assert_eq!(controls.next(&mut mouse, 3, PLAYS), InputState::default());
        assert_eq!(controls.next(&mut mouse, 4, PLAYS), InputState::default());

        // Focus returns: requires a fresh press; modifier chord ControlLeft + KeyW triggers Dodge once.
        controls.focused = true;
        assert_eq!(controls.next(&mut mouse, 5, PLAYS), InputState::default());
        assert!(controls.key(KeyCode::ControlLeft, true));
        assert!(!controls.key(KeyCode::ControlLeft, true), "repeat must not duplicate Dodge");
        assert!(controls.key(KeyCode::KeyW, true));
        let dodge_count = controls
            .started
            .iter()
            .filter(|(_, a)| *a == Action::Dodge)
            .count();
        assert_eq!(dodge_count, 1);
        let chord = controls.next(&mut mouse, 6, PLAYS);
        assert_eq!(chord.circle_y, 1.0);
    }

    #[test]
    fn controller_disconnect_focus_and_reconnect_hundred_cycles() {
        use std::cell::RefCell;
        use std::rc::Rc;

        #[derive(Default)]
        struct MockPadState {
            events: Vec<(PadButton, bool)>,
            connected: bool,
            disconnected_flag: bool,
            circle: [f32; 2],
            c_stick: [f32; 2],
        }

        struct MockPad(Rc<RefCell<MockPadState>>);

        impl GamepadSource for MockPad {
            fn poll(&mut self) -> Vec<(PadButton, bool)> {
                std::mem::take(&mut self.0.borrow_mut().events)
            }

            fn gyroscope(&self) -> Gyroscope {
                Gyroscope::None
            }

            fn disconnected(&mut self) -> bool {
                let mut state = self.0.borrow_mut();
                let was = state.disconnected_flag;
                state.disconnected_flag = false;
                was
            }

            fn apply(&self, mut input: InputState, _sticks: Sticks, _use_c_stick: bool) -> InputState {
                let state = self.0.borrow();
                if state.connected {
                    if input.circle_x == 0.0 && input.circle_y == 0.0 {
                        input.circle_x = state.circle[0];
                        input.circle_y = state.circle[1];
                    }
                    input.c_stick_x = state.c_stick[0];
                    input.c_stick_y = state.c_stick[1];
                }
                input
            }
        }

        let pad_state = Rc::new(RefCell::new(MockPadState::default()));
        let mut controls = Controls::with_gamepads(Some(Box::new(MockPad(pad_state.clone()))));
        let mut mouse = AimMouse::default();
        let mut frame = 0u64;
        controls.next(&mut mouse, frame, PLAYS);

        for _cycle in 0..100u64 {
            // 1. Connect controller with held buttons + nonzero analog sticks.
            {
                let mut s = pad_state.borrow_mut();
                s.connected = true;
                s.circle = [0.0, 0.9];
                s.c_stick = [0.85, 0.0];
                s.events.push((PadButton::RightTrigger2, true));
                s.events.push((PadButton::South, true));
            }
            frame += 1;
            let active = controls.next(&mut mouse, frame, PLAYS);
            assert!(active.circle_y > 0.85);
            assert!(active.buttons.contains(PadState::L));
            assert!(mouse.analog.stick[0] > 0.5);

            // 2. Disconnect mid-hold (even if a one-shot press arrives on the same poll):
            //    input must immediately become neutral and queued pad actions must not replay.
            {
                let mut s = pad_state.borrow_mut();
                s.connected = false;
                s.disconnected_flag = true;
                s.circle = [0.0, 0.0];
                s.c_stick = [0.0, 0.0];
                s.events.push((PadButton::South, true));
            }
            frame += 1;
            let after_disc = controls.next(&mut mouse, frame, PLAYS);
            assert_eq!(after_disc, InputState::default());
            assert_eq!(mouse.analog.stick, [0.0, 0.0]);
            assert!(controls.started.is_empty());

            // 3. Keyboard and mouse remain fully usable while controller is disconnected.
            assert!(controls.key(KeyCode::KeyW, true));
            controls.button(MouseButton::Left, true);
            frame += 1;
            let kb_mouse = controls.next(&mut mouse, frame, PLAYS);
            assert_eq!(kb_mouse.circle_y, 1.0);
            assert_eq!(kb_mouse.buttons, PadState::L);

            // 4. Focus loss & regain while disconnected clears keyboard/mouse cleanly.
            controls.focused = false;
            controls.release();
            frame += 1;
            assert_eq!(controls.next(&mut mouse, frame, PLAYS), InputState::default());
            controls.focused = true;

            // 5. Reconnect with neutral sticks and no fresh press: no replayed one-shot actions
            //    or stuck buttons over the next two samples.
            {
                let mut s = pad_state.borrow_mut();
                s.connected = true;
                s.circle = [0.0, 0.0];
                s.c_stick = [0.0, 0.0];
            }
            frame += 1;
            assert_eq!(controls.next(&mut mouse, frame, PLAYS), InputState::default());
            assert_eq!(mouse.analog.stick, [0.0, 0.0]);
            frame += 1;
            assert_eq!(controls.next(&mut mouse, frame, PLAYS), InputState::default());
        }
    }
}
