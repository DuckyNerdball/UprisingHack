//! Kid Icarus: Uprising's false credits after Chapter 9 roll over a black
//! plane (demo 041's `cp_box`) exactly as wide as the 3DS's top screen, in
//! camera space at a fixed depth. In a wider window the view widens past
//! it, so the plane is widened with the window here, and its texture
//! coordinates with it: the credits stay where they were and the black
//! (the texture's border) reaches the window's edges.
use std::sync::atomic::{AtomicU32, Ordering};

use crate::shader::{self, Vec4};

/// how many times wider than 5:3 the top screen's view is
static WIDEN: AtomicU32 = AtomicU32::new(0x3F80_0000);

/// the plane's corners, ±HALF_WIDTH by ±HALF_HEIGHT
const HALF_WIDTH: f32 = 107.583;
const HALF_HEIGHT: f32 = 64.5496;
/// the register its texture coordinates come in
const TEXCOORD: usize = 4;
/// past the view's edges by this much, so no sliver shows at them
const MARGIN: f32 = 1.02;

/// the view is widen times wider than 5:3 from now on
pub fn set_widen(widen: f32) {
    WIDEN.store(widen.to_bits(), Ordering::Relaxed);
}

/// widens the draw's vertices if they're the credits' plane
pub(crate) fn widen(inputs: &mut [[Vec4; shader::INPUT_REGISTERS]]) {
    let widen = f32::from_bits(WIDEN.load(Ordering::Relaxed));
    if !(widen > 1.0 && widen.is_finite()) || !is_plane(inputs) {
        return;
    }
    let scale = widen * MARGIN;
    let stock: Vec<_> = inputs.iter().map(|input| (input[0], input[TEXCOORD])).collect();
    for (input, &(position, texcoord)) in inputs.iter_mut().zip(&stock) {
        // the corner across from this one at the same height: the texture
        // coordinates run straight between them, so the middle stays put
        let Some(&(_, across)) = stock.iter().find(|(other, _)| other[0] == -position[0] && other[1] == position[1]) else {
            return;
        };
        input[0][0] = position[0] * scale;
        for axis in 0..2 {
            let middle = (texcoord[axis] + across[axis]) * 0.5;
            input[TEXCOORD][axis] = middle + (texcoord[axis] - middle) * scale;
        }
    }
}

fn is_plane(inputs: &[[Vec4; shader::INPUT_REGISTERS]]) -> bool {
    let near = |value: f32, wanted: f32| (value.abs() - wanted).abs() < 0.001;
    inputs.len() == 4
        && inputs.iter().all(|input| {
            let [x, y, z, w] = input[0];
            near(x, HALF_WIDTH) && near(y, HALF_HEIGHT) && z == 0.0 && w == 1.0 && input[TEXCOORD][2..] == [0.0, 1.0]
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn corner(x: f32, y: f32, u: f32, v: f32) -> [Vec4; shader::INPUT_REGISTERS] {
        let mut input = [[0.0; 4]; shader::INPUT_REGISTERS];
        input[0] = [x, y, 0.0, 1.0];
        input[TEXCOORD] = [u, v, 0.0, 1.0];
        input
    }

    #[test]
    fn widens_the_plane_and_keeps_its_middle() {
        // as Chapter 9 draws it
        let mut inputs = [
            corner(HALF_WIDTH, -HALF_HEIGHT, 1.36145, -0.0722531),
            corner(HALF_WIDTH, HALF_HEIGHT, 1.36242, 1.15633),
            corner(-HALF_WIDTH, -HALF_HEIGHT, -0.785086, -0.0711879),
            corner(-HALF_WIDTH, HALF_HEIGHT, -0.784115, 1.1574),
        ];
        set_widen(1.0);
        let stock = inputs;
        widen(&mut inputs);
        assert_eq!(inputs, stock);

        set_widen(1.4);
        widen(&mut inputs);
        set_widen(1.0);
        let scale = 1.4 * MARGIN;
        assert!((inputs[0][0][0] - HALF_WIDTH * scale).abs() < 1e-3);
        assert!((inputs[3][0][0] + HALF_WIDTH * scale).abs() < 1e-3);
        // where the stock corners were, the texture coordinates are the stock ones
        let middle = (1.36145 + -0.785086) * 0.5;
        assert!((inputs[0][TEXCOORD][0] - (middle + (1.36145 - middle) * scale)).abs() < 1e-4);
        let at_stock_edge = |a: [f32; 4], b: [f32; 4]| a[0] + (b[0] - a[0]) * (0.5 + 0.5 / scale);
        assert!((at_stock_edge(inputs[2][TEXCOORD], inputs[0][TEXCOORD]) - 1.36145).abs() < 1e-4);
        assert_eq!(inputs[0][0][1], -HALF_HEIGHT);
    }
}
