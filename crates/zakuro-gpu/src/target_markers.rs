//! Battle item and enemy triangles. Apply before either renderer expands
//! camera-facing points, leaving the game's targeting data untouched.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TargetMarkers {
    #[default]
    Normal,
    Small,
    Off,
}

impl TargetMarkers {
    pub const ALL: [Self; 3] = [Self::Normal, Self::Small, Self::Off];

    pub fn name(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Small => "Small",
            Self::Off => "Off",
        }
    }

    pub(crate) fn matches_draw(self, registers: &[u32]) -> bool {
        self != Self::Normal
            && registers[0x229] & 3 == 2
            && registers[0x28A] & 0xffff == 0xB6
            && registers[0x082] == (256 << 16 | 256)
            && registers[0x08E] & 15 == 13 // ETC1A4
    }

    pub fn apply<const N: usize>(self, registers: &[u32], points: &mut [[[f32; 4]; N]]) {
        if N < 5 || !self.matches_draw(registers) {
            return;
        }
        // Distinct rectangles on the battle sheet, independent of tint and
        // texture replacement. Shot glows and beams share this shader.
        const ITEM: [f32; 4] = [63.0 / 256.0, 79.0 / 256.0, 95.0 / 256.0, 57.0 / 256.0];
        const ENEMY: [f32; 4] = [63.0 / 256.0, 57.0 / 256.0, 78.0 / 256.0, 42.0 / 256.0];
        for point in points {
            if point[1][3].abs() >= 8.0 || (point[4] != ITEM && point[4] != ENEMY) {
                continue;
            }
            // Keep the tip in place, including the enemy marker's gap.
            // A zero extent emits no fragments.
            let [left, top, right, bottom] = point[2];
            let half = (left - right) * 0.25;
            point[2] = match self {
                Self::Small => [left - half, (top + bottom) * 0.5, right + half, bottom],
                Self::Off => [0.0; 4],
                Self::Normal => unreachable!(),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_triangle_changes_in_a_mixed_batch() {
        let mut regs = [0; 0x300];
        regs[0x229] = 2;
        regs[0x28A] = 182;
        regs[0x082] = 0x01000100;
        regs[0x08E] = 13;
        let mut triangle = [[0.0; 4]; 9];
        triangle[0] = [1.0, 2.0, 3.0, 1.6];
        triangle[4] = [63., 79., 95., 57.].map(|v| v / 256.);
        triangle[2] = [0.727, -1.0, -0.727, 0.0];
        let mut enemy = triangle;
        enemy[4] = [63., 57., 78., 42.].map(|v| v / 256.);
        enemy[2] = [7.5, -18.0, -7.5, -3.0];
        let mut beam = triangle;
        beam[1][3] = 16.;
        let mut glow = triangle;
        glow[4] = [0., 1., 0.5, 0.75];
        let original = [triangle, enemy, beam, glow];
        for mode in TargetMarkers::ALL {
            let mut batch = original;
            mode.apply(&regs, &mut batch);
            let mut expected = original;
            match mode {
                TargetMarkers::Normal => {}
                TargetMarkers::Small => {
                    expected[0][2] = [0.3635, -0.5, -0.3635, 0.0];
                    expected[1][2] = [3.75, -10.5, -3.75, -3.0];
                }
                TargetMarkers::Off => {
                    expected[0][2] = [0.; 4];
                    expected[1][2] = [0.; 4];
                }
            }
            assert_eq!(batch, expected);
        }
        regs[0x28A] = 276;
        let mut batch = [triangle];
        TargetMarkers::Off.apply(&regs, &mut batch);
        assert_eq!(batch, [triangle]);
    }
}
