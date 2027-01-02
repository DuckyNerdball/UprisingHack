//! The smaller sizes of a texture that the game has in one size only.
//!
//! The console draws such a texture as it is, and a fine pattern far away flickers. The emulator
//! makes smaller sizes for it, and so do we, in the same way.

/// Each size half of the last, down to one texel. The images have four bytes to a texel.
pub fn smaller(width: u32, height: u32, texels: &[u8]) -> Vec<Vec<u8>> {
    let mut size = [width as usize, height as usize];
    let mut made: Vec<Vec<u8>> = Vec::new();
    while size != [1, 1] {
        let half = halve(size, made.last().map_or(texels, Vec::as_slice));
        size = size.map(|side| (side / 2).max(1));
        made.push(half);
    }
    made
}

/// Every texel is the average of four. The colors count by their alpha, so that the color of
/// clear texels, mostly black, does not darken edges.
fn halve([width, height]: [usize; 2], above: &[u8]) -> Vec<u8> {
    if width > 1 && height > 1 && above.as_chunks::<4>().0.iter().all(|texel| texel[3] == 255) {
        return halve_opaque(width, above);
    }
    let [across, down] = [width, height].map(|side| (side / 2).max(1));
    let mut half = Vec::with_capacity(across * down * 4);
    // an image one texel wide or high gives the same texel twice
    let [right, below] = [
        usize::from(width > 1) * 4,
        usize::from(height > 1) * width * 4,
    ];
    for y in 0..down {
        for x in 0..across {
            let at = (y * 2 * width + x * 2) * 4;
            let four = [at, at + right, at + below, at + below + right]
                .map(|at| [0, 1, 2, 3].map(|i| u32::from(above[at + i])));
            let alpha: u32 = four.iter().map(|texel| texel[3]).sum();
            for i in 0..3 {
                let color = match alpha {
                    0 => (four.iter().map(|texel| texel[i]).sum::<u32>() + 2) / 4,
                    _ => {
                        let sum: u32 = four.iter().map(|texel| texel[i] * texel[3]).sum();
                        (sum + alpha / 2) / alpha
                    }
                };
                half.push(color as u8);
            }
            half.push(((alpha + 2) / 4) as u8);
        }
    }
    half
}

/// The same for an image without clear texels, as most are. It is several times as fast.
fn halve_opaque(width: usize, above: &[u8]) -> Vec<u8> {
    let mut half = vec![0; above.len() / 4];
    let rows = above.chunks_exact(width * 8);
    for (made, two) in half.chunks_exact_mut(width * 2).zip(rows) {
        let (upper, lower) = two.split_at(width * 4);
        let fours = upper.as_chunks::<8>().0.iter().zip(lower.chunks_exact(8));
        for (texel, (a, b)) in made.as_chunks_mut::<4>().0.iter_mut().zip(fours) {
            for i in 0..4 {
                let sum =
                    u16::from(a[i]) + u16::from(a[i + 4]) + u16::from(b[i]) + u16::from(b[i + 4]);
                texel[i] = ((sum + 2) / 4) as u8;
            }
        }
    }
    half
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_texels_do_not_darken() {
        let texels = [[200, 100, 0, 255], [0; 4], [0; 4], [100, 100, 0, 255]].concat();
        assert_eq!(smaller(2, 2, &texels), [[150, 100, 0, 128]]);
        // all clear, they are averaged as they are
        let clear = [[8, 0, 0, 0], [0; 4], [0; 4], [0; 4]].concat();
        assert_eq!(smaller(2, 2, &clear), [[2, 0, 0, 0]]);
    }

    #[test]
    fn opaque_images_come_out_the_same() {
        let mut texels: Vec<u8> = (0..16 * 8 * 4).map(|i| (i * 89 % 251) as u8).collect();
        texels.chunks_exact_mut(4).for_each(|texel| texel[3] = 255);
        let fast = halve([16, 8], &texels);
        // one clear texel, so that only its own four differ
        texels[3] = 254;
        assert_eq!(halve([16, 8], &texels)[4..], fast[4..]);
    }

    #[test]
    fn goes_down_to_one_texel() {
        let sizes = |width: u32, height: u32| {
            let made = smaller(width, height, &vec![255; (width * height * 4) as usize]);
            assert!(made.iter().flatten().all(|&byte| byte == 255));
            made.iter().map(|image| image.len() / 4).collect::<Vec<_>>()
        };
        assert_eq!(sizes(8, 2), [4, 2, 1]);
        assert_eq!(sizes(1, 4), [2, 1]);
        assert!(sizes(1, 1).is_empty());
    }
}
