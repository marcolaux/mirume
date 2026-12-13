//! EXIF orientation transforms (values 1–8) on packed RGBA8 pixel buffers.
//!
//! Embedded previews inside RAW files are almost always stored unrotated, with
//! the camera's orientation recorded in the container's IFD0 (`Orientation`,
//! tag `0x0112`). Applying the orientation before scaling/encoding keeps both
//! grid thumbnails and viewer previews upright.

/// Applies EXIF orientation `1..=8` to a packed RGBA8 image `(w, h, rgba)`.
/// Unknown or identity orientations (`1`) return the input unchanged.
pub fn apply_rgba(w: u32, h: u32, rgba: Vec<u8>, orientation: u16) -> (u32, u32, Vec<u8>) {
    let expected = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    if rgba.len() != expected || w == 0 || h == 0 || !(2..=8).contains(&orientation) {
        return (w, h, rgba);
    }
    let (w_us, h_us) = (w as usize, h as usize);
    let (nw, nh) = if orientation >= 5 { (h_us, w_us) } else { (w_us, h_us) };
    let mut out = vec![0u8; expected];

    for y in 0..h_us {
        for x in 0..w_us {
            let (dx, dy) = match orientation {
                // 2: flip horizontal
                2 => (w_us - 1 - x, y),
                // 3: rotate 180°
                3 => (w_us - 1 - x, h_us - 1 - y),
                // 4: flip vertical
                4 => (x, h_us - 1 - y),
                // 5: transpose (mirror horizontal + rotate 270° CW)
                5 => (y, x),
                // 6: rotate 90° CW
                6 => (h_us - 1 - y, x),
                // 7: transverse (mirror horizontal + rotate 90° CW)
                7 => (h_us - 1 - y, w_us - 1 - x),
                // 8: rotate 270° CW (90° CCW)
                8 => (y, w_us - 1 - x),
                _ => (x, y),
            };
            let src = (y * w_us + x) * 4;
            let dst = (dy * nw + dx) * 4;
            out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }

    (nw as u32, nh as u32, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 3×2 asymmetric test image with distinct RGBA per pixel:
    /// row 0: A, B, C
    /// row 1: D, E, F
    fn sample() -> Vec<u8> {
        let pixels: [[u8; 4]; 6] = [
            [1, 0, 0, 255], // A (0,0)
            [2, 0, 0, 255], // B (1,0)
            [3, 0, 0, 255], // C (2,0)
            [4, 0, 0, 255], // D (0,1)
            [5, 0, 0, 255], // E (1,1)
            [6, 0, 0, 255], // F (2,1)
        ];
        pixels.into_iter().flatten().collect()
    }

    fn tags(rgba: &[u8]) -> Vec<u8> {
        rgba.as_chunks::<4>().0.iter().map(|p| p[0]).collect()
    }

    #[test]
    fn all_eight_exif_orientations() {
        // 1: identity
        let (w, h, px) = apply_rgba(3, 2, sample(), 1);
        assert_eq!((w, h, tags(&px)), (3, 2, vec![1, 2, 3, 4, 5, 6]));

        // 2: flip horizontal -> C B A / F E D
        let (w, h, px) = apply_rgba(3, 2, sample(), 2);
        assert_eq!((w, h, tags(&px)), (3, 2, vec![3, 2, 1, 6, 5, 4]));

        // 3: rotate 180 -> F E D / C B A
        let (w, h, px) = apply_rgba(3, 2, sample(), 3);
        assert_eq!((w, h, tags(&px)), (3, 2, vec![6, 5, 4, 3, 2, 1]));

        // 4: flip vertical -> D E F / A B C
        let (w, h, px) = apply_rgba(3, 2, sample(), 4);
        assert_eq!((w, h, tags(&px)), (3, 2, vec![4, 5, 6, 1, 2, 3]));

        // 5: transpose -> A D / B E / C F (2×3)
        let (w, h, px) = apply_rgba(3, 2, sample(), 5);
        assert_eq!((w, h, tags(&px)), (2, 3, vec![1, 4, 2, 5, 3, 6]));

        // 6: rotate 90 CW -> D A / E B / F C (2×3)
        let (w, h, px) = apply_rgba(3, 2, sample(), 6);
        assert_eq!((w, h, tags(&px)), (2, 3, vec![4, 1, 5, 2, 6, 3]));

        // 7: transverse -> F C / E B / D A (2×3)
        let (w, h, px) = apply_rgba(3, 2, sample(), 7);
        assert_eq!((w, h, tags(&px)), (2, 3, vec![6, 3, 5, 2, 4, 1]));

        // 8: rotate 270 CW -> C F / B E / A D (2×3)
        let (w, h, px) = apply_rgba(3, 2, sample(), 8);
        assert_eq!((w, h, tags(&px)), (2, 3, vec![3, 6, 2, 5, 1, 4]));
    }
}
