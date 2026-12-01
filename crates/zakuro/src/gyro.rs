//! a controller's gyroscope, read through SDL, which knows the motion
//! sensors of DualShock 4, DualSense and Switch controllers. gilrs reads
//! the buttons and sticks; this reads only the turning, given to the
//! console's own gyroscope for titles that read it, and in Kid Icarus:
//! Uprising's battles to the port's own Gyro Aim.

use std::time::{Duration, Instant};

use sdl3::sensor::SensorType;

use crate::preferences::{Aim, GyroMode};

/// how long a calibration averages a controller lying still.
const CALIBRATION: Duration = Duration::from_secs(1);

/// how often to look again for a controller with a gyroscope, one being
/// plugged in or out.
const RESCAN: Duration = Duration::from_secs(2);

/// how long the controller reads the same, within STILL_SPREAD, for that
/// reading to be taken as its rest: a gyroscope's rest wanders a little,
/// and uncorrected it turns the aim slowly on its own.
const STILL: Duration = Duration::from_millis(800);

/// how far apart, degrees a second on any axis, readings of a controller
/// lying or held still may be.
const STILL_SPREAD: f32 = 1.5;

/// the furthest from nothing a rest can be, degrees a second: past it the
/// controller is turning slowly, not resting.
const REST_MOST: f32 = 6.0;

/// how often the log says what the gyroscope reads.
const LOG_EVERY: Duration = Duration::from_secs(5);

/// what the gyro can do now, to tell the player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// SDL could not start, so no gyroscope can be read.
    Unavailable,
    NoController,
    /// controllers, none with a gyroscope.
    NoGyroscope,
    Calibrating,
    Ready,
}

pub struct Gyro {
    /// SDL and its gamepads, none when it could not start.
    gamepads: Option<(sdl3::Sdl, sdl3::GamepadSubsystem)>,
    /// the open controller with a gyroscope, and its name.
    pad: Option<(sdl3::gamepad::Gamepad, String)>,
    any_controller: bool,
    scanned: Option<Instant>,
    /// what the still controller reads, taken out of every reading.
    bias: [f32; 3],
    /// a calibration under way: when it started, and the readings so far.
    calibrating: Option<(Instant, [f32; 3], u32)>,
    /// the last reading, its rest taken out, degrees a second.
    reading: [f32; 3],
    /// a run of still readings: when it started, the first, their sum and
    /// how many.
    still: Option<(Instant, [f32; 3], [f32; 3], u32)>,
    /// for the log: when it last said, the last raw reading, and how many
    /// readings there were and how many differed from the one before.
    logged: (Instant, [f32; 3], u32, u32),
}

impl Gyro {
    pub fn new() -> Gyro {
        let gamepads = sdl3::init()
            .and_then(|sdl| sdl.gamepad().map(|gamepads| (sdl, gamepads)))
            .inspect_err(|error| log::warn!("controller gyroscopes are not available, {error}"))
            .ok();
        Gyro {
            gamepads,
            pad: None,
            any_controller: false,
            scanned: None,
            bias: [0.0; 3],
            calibrating: None,
            reading: [0.0; 3],
            still: None,
            logged: (Instant::now(), [0.0; 3], 0, 0),
        }
    }

    pub fn status(&self) -> Status {
        match (&self.gamepads, &self.pad, self.calibrating) {
            (None, ..) => Status::Unavailable,
            (_, Some(_), Some(_)) => Status::Calibrating,
            (_, Some(_), None) => Status::Ready,
            (_, None, _) if self.any_controller => Status::NoGyroscope,
            _ => Status::NoController,
        }
    }

    /// the controller being read, by name.
    pub fn controller(&self) -> Option<&str> {
        self.pad.as_ref().map(|(_, name)| name.as_str())
    }

    /// starts taking what the controller reads lying still as its rest.
    pub fn calibrate(&mut self) {
        self.calibrating = Some((Instant::now(), [0.0; 3], 0));
    }

    /// opens a controller with a gyroscope when none is, and lets go of
    /// one that went away.
    fn scan(&mut self, now: Instant) {
        let Some((_, gamepads)) = &self.gamepads else { return };
        gamepads.update();
        if self.pad.as_ref().is_some_and(|(pad, _)| !pad.connected()) {
            log::info!("the gyroscope's controller went away");
            self.pad = None;
            self.calibrating = None;
            self.still = None;
        }
        if self.pad.is_some() || self.scanned.is_some_and(|at| now < at + RESCAN) {
            return;
        }
        self.scanned = Some(now);
        let ids = gamepads.gamepads().unwrap_or_default();
        self.any_controller = !ids.is_empty();
        for id in ids {
            let Ok(pad) = gamepads.open(id) else { continue };
            // SAFETY: the gamepad is open, as SDL_GamepadHasSensor needs
            if unsafe { pad.has_sensor(SensorType::Gyroscope) } && pad.sensor_set_enabled(SensorType::Gyroscope, true).is_ok() {
                let name = pad.name().unwrap_or_else(|| "a controller".to_owned());
                log::info!("aiming with the gyroscope of {name}");
                self.pad = Some((pad, name));
                return;
            }
        }
    }

    /// reads the controller, every pass of the host's loop whether the game
    /// runs or not, so a calibration started in the settings takes its
    /// second of still readings while they are open.
    pub fn update(&mut self) {
        let now = Instant::now();
        self.scan(now);
        self.reading = [0.0; 3];
        let Some((pad, _)) = &self.pad else { return };
        let mut reading = [0.0f32; 3];
        if pad.sensor_get_data(SensorType::Gyroscope, &mut reading).is_err() {
            return;
        }
        // SDL gives radians a second, x pitch, y yaw and z roll as the
        // controller is held, the console's own axes held as it is
        let reading = reading.map(f32::to_degrees);
        if let Some((started, sum, count)) = &mut self.calibrating {
            for (sum, value) in sum.iter_mut().zip(reading) {
                *sum += value;
            }
            *count += 1;
            if now >= *started + CALIBRATION {
                let count = *count as f32;
                self.bias = sum.map(|sum| sum / count);
                self.calibrating = None;
                log::info!("gyroscope calibrated, rest {:?}", self.bias);
            }
            return;
        }
        self.rest(now, reading);
        self.log(now, reading);
        self.reading = [0, 1, 2].map(|axis| reading[axis] - self.bias[axis]);
    }

    /// takes a run of still readings as the controller's rest: the reading
    /// it gives lying on a table or held still drifts, and turns the aim.
    fn rest(&mut self, now: Instant, reading: [f32; 3]) {
        let near = |a: [f32; 3], b: [f32; 3]| (0..3).all(|axis| (a[axis] - b[axis]).abs() <= STILL_SPREAD);
        let resting = reading.iter().all(|value| value.abs() <= REST_MOST);
        match &mut self.still {
            Some((started, first, sum, count)) if resting && near(*first, reading) => {
                for (sum, value) in sum.iter_mut().zip(reading) {
                    *sum += value;
                }
                *count += 1;
                if now >= *started + STILL {
                    let count = *count as f32;
                    self.bias = sum.map(|sum| sum / count);
                    // the next run starts here, so a long rest keeps following it
                    self.still = None;
                }
            }
            _ => self.still = resting.then_some((now, reading, reading, 1)),
        }
    }

    /// says in the log, now and then, what the gyroscope reads, so a report
    /// shows whether it turns with the controller.
    fn log(&mut self, now: Instant, reading: [f32; 3]) {
        let (at, last, count, changed) = &mut self.logged;
        *count += 1;
        if reading != *last {
            *changed += 1;
        }
        *last = reading;
        if now >= *at + LOG_EVERY {
            let fixed = |values: [f32; 3]| values.map(|value| format!("{value:.1}")).join(", ");
            log::info!("gyroscope reads ({}) °/s, rest ({}), {changed} of {count} readings new", fixed(reading), fixed(self.bias));
            (*at, *count, *changed) = (now, 0, 0);
        }
    }

    /// how fast the controller turned at the last update, in degrees a
    /// second about the console's x, y and z axes, as the aim preferences
    /// want it: nothing with the gyro off, not held for Hold, outside a
    /// battle or while calibrating.
    pub fn turning(&self, aim: &Aim, battle: bool, held: bool) -> [f32; 3] {
        let on = match aim.gyro {
            GyroMode::Off => false,
            GyroMode::Always => true,
            GyroMode::Hold => held,
        };
        if !on || !battle {
            return [0.0; 3];
        }
        let flip = |inverted: bool| if inverted { -1.0 } else { 1.0 };
        let [x, y, z] = self.reading.map(|rate| rate * aim.gyro_sensitivity);
        [x * flip(aim.gyro_invert_y), y * flip(aim.gyro_invert_x), z]
    }

    /// how fast the controller turns now, degrees a second, whatever the
    /// preferences say, for the settings to show the gyroscope reading.
    pub fn speed(&self) -> f32 {
        let [x, y, z] = self.reading;
        (x * x + y * y + z * z).sqrt()
    }

    /// whether the controller read for its gyroscope holds a button, as SDL
    /// reads it. gilrs may not know a controller's layout (a Pro Controller
    /// on Windows goes by a default mapping) where SDL does.
    pub fn holding(&self, button: gilrs::Button) -> bool {
        use gilrs::Button as G;
        use sdl3::gamepad::{Axis, Button as S};
        let Some((pad, _)) = &self.pad else { return false };
        let pressed = |button: S| pad.button(button);
        match button {
            G::South => pressed(S::South),
            G::East => pressed(S::East),
            G::North => pressed(S::North),
            G::West => pressed(S::West),
            G::LeftTrigger => pressed(S::LeftShoulder),
            G::RightTrigger => pressed(S::RightShoulder),
            G::LeftTrigger2 => pad.axis(Axis::TriggerLeft) > i16::MAX / 2,
            G::RightTrigger2 => pad.axis(Axis::TriggerRight) > i16::MAX / 2,
            G::Select => pressed(S::Back),
            G::Start => pressed(S::Start),
            G::Mode => pressed(S::Guide),
            G::LeftThumb => pressed(S::LeftStick),
            G::RightThumb => pressed(S::RightStick),
            G::DPadUp => pressed(S::DPadUp),
            G::DPadDown => pressed(S::DPadDown),
            G::DPadLeft => pressed(S::DPadLeft),
            G::DPadRight => pressed(S::DPadRight),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gyro() -> Gyro {
        Gyro {
            gamepads: None,
            pad: None,
            any_controller: false,
            scanned: None,
            bias: [0.0; 3],
            calibrating: None,
            reading: [0.0; 3],
            still: None,
            logged: (Instant::now(), [0.0; 3], 0, 0),
        }
    }

    /// a controller reading about the same for long enough has that as its
    /// rest; one turning, or reading too much to be resting, does not.
    #[test]
    fn a_still_controller_reads_its_rest() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut resting = gyro();
        for ms in (0..=900).step_by(10) {
            let wobble = if ms % 20 == 0 { 0.5 } else { -0.5 };
            resting.rest(at(ms), [2.0 + wobble, -1.0, 0.25]);
        }
        assert!((resting.bias[0] - 2.0).abs() < 0.1 && (resting.bias[1] + 1.0).abs() < 1e-3, "{:?}", resting.bias);

        let mut turning = gyro();
        for ms in (0..=900).step_by(10) {
            turning.rest(at(ms), [ms as f32 / 50.0, 0.0, 0.0]);
        }
        assert_eq!(turning.bias, [0.0; 3]);

        let mut fast = gyro();
        for ms in (0..=900).step_by(10) {
            fast.rest(at(ms), [20.0, 0.0, 0.0]);
        }
        assert_eq!(fast.bias, [0.0; 3]);
    }
}
