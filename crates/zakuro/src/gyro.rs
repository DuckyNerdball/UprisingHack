//! a controller's gyroscope, as the controller reader (gamepad) gives it
//! from SDL: calibrated, its rest taken out as it drifts, and turned into
//! the turning the aim preferences want. It goes to the console's own
//! gyroscope for titles that read it, and in Kid Icarus: Uprising's
//! battles to the port's own Gyro Aim.

use std::time::{Duration, Instant};

use crate::gamepad::Gyroscope;
use crate::preferences::{Aim, GyroMode};

/// how long a calibration averages a controller lying still.
const CALIBRATION: Duration = Duration::from_secs(1);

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
    /// what the controllers' gyroscopes gave at the last update.
    sensor: Gyroscope,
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
        Gyro {
            sensor: Gyroscope::NoController,
            bias: [0.0; 3],
            calibrating: None,
            reading: [0.0; 3],
            still: None,
            logged: (Instant::now(), [0.0; 3], 0, 0),
        }
    }

    pub fn status(&self) -> Status {
        match (&self.sensor, self.calibrating) {
            (Gyroscope::Unavailable, _) => Status::Unavailable,
            (Gyroscope::NoController, _) => Status::NoController,
            (Gyroscope::None, _) => Status::NoGyroscope,
            (Gyroscope::Reading(..), Some(_)) => Status::Calibrating,
            (Gyroscope::Reading(..), None) => Status::Ready,
        }
    }

    /// the controller being read, by name.
    pub fn controller(&self) -> Option<&str> {
        match &self.sensor {
            Gyroscope::Reading(name, _) => Some(name),
            _ => None,
        }
    }

    /// starts taking what the controller reads lying still as its rest.
    pub fn calibrate(&mut self) {
        self.calibrating = Some((Instant::now(), [0.0; 3], 0));
    }

    /// takes the gyroscope's reading, every pass of the host's loop whether
    /// the game runs or not, so a calibration started in the settings takes
    /// its second of still readings while they are open.
    pub fn update(&mut self, sensor: Gyroscope) {
        let now = Instant::now();
        let name = |sensor: &Gyroscope| match sensor {
            Gyroscope::Reading(name, _) => Some(name.clone()),
            _ => None,
        };
        // another controller, or none: its rest is its own
        if name(&sensor) != name(&self.sensor) {
            self.calibrating = None;
            self.still = None;
            self.bias = [0.0; 3];
        }
        self.sensor = sensor;
        self.reading = [0.0; 3];
        let Gyroscope::Reading(_, Some(reading)) = self.sensor else { return };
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gyro() -> Gyro {
        Gyro {
            sensor: Gyroscope::NoController,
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
