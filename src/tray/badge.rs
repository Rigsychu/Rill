//! Per-download notification icons. Draw at the taskbar's 16 px grid, then
//! expand each pixel to a 2x2 block for high-DPI displays.

use super::mark::{Rgb, readable};

type Rgba = [u8; 4];
type Grid = [[Rgba; 16]; 16];
pub(super) const SLOTS: usize = 12;
pub(super) type Palette = [Rgb; SLOTS];

// Start with the exact accent. Tint it toward light, shade and a range of
// hues for other files. Skip the swatch nearest the accent to avoid twins.
pub(super) fn palette(accent: Rgb) -> Palette {
    const TINTS: Palette = [
        [255, 252, 238],
        [15, 16, 35],
        [71, 222, 255],
        [255, 191, 69],
        [172, 119, 255],
        [60, 224, 150],
        [255, 78, 89],
        [61, 103, 248],
        [182, 244, 80],
        [255, 112, 201],
        [0, 106, 97],
        [158, 16, 94],
    ];
    let nearest = TINTS
        .iter()
        .min_by_key(|tone| {
            (0..3)
                .map(|i| i32::from(tone[i].abs_diff(accent[i])).pow(2))
                .sum::<i32>()
        })
        .unwrap();
    let mut result = [accent; SLOTS];
    for (out, tone) in result[1..]
        .iter_mut()
        .zip(TINTS.iter().filter(|c| *c != nearest))
    {
        *out = std::array::from_fn(|i| accent[i].midpoint(tone[i]));
    }
    result
}

// Each row is six bits, read from left to right. Keep two-pixel stems and
// open counters so the numerals survive scaling on intermediate DPI settings.
const DIGITS: [[u16; 8]; 10] = [
    [30, 51, 51, 51, 51, 51, 51, 30],
    [12, 28, 60, 12, 12, 12, 12, 63],
    [30, 51, 3, 6, 12, 24, 48, 63],
    [62, 3, 3, 30, 3, 3, 51, 30],
    [6, 14, 30, 54, 54, 63, 6, 6],
    [63, 48, 48, 62, 3, 3, 51, 30],
    [14, 24, 48, 62, 51, 51, 51, 30],
    [63, 3, 6, 6, 12, 12, 24, 24],
    [30, 51, 51, 30, 51, 51, 51, 30],
    [30, 51, 51, 31, 3, 3, 6, 28],
];

fn stamp(grid: &mut Grid, ink: Rgba, x: usize, width: usize, rows: &[u16]) {
    for (row, bits) in grid[3..].iter_mut().zip(rows) {
        for (shift, pixel) in row[x..x + width].iter_mut().rev().enumerate() {
            if bits & (1 << shift) != 0 {
                *pixel = ink;
            }
        }
    }
}

pub(super) fn pixels(slot: usize, percent: Option<u8>, colors: &Palette) -> Vec<u8> {
    let slot = slot % SLOTS;
    let mut grid = [[[0; 4]; 16]; 16];
    let [r, g, b] = colors[slot];
    let fill = [r, g, b, 255];
    let [x, y, z] = readable(colors[slot], [4, 20, 30]);
    let ink = [x, y, z, 255];
    let shade = |steps: i16| -> Rgba {
        std::array::from_fn(|i| {
            let start = i16::from(fill[i]);
            (start + (i16::from(ink[i]) - start) / steps) as u8
        })
    };
    let track = shade(3);
    let edge = shade(5);
    for (y, row) in grid.iter_mut().enumerate() {
        let inset = match y {
            0 | 15 => 3,
            1 | 14 => 1,
            _ => 0,
        };
        row[inset..16 - inset].fill(if y == 15 { track } else { fill });
        if y != 0 && y != 15 {
            row[inset] = edge;
            row[15 - inset] = edge;
        }
    }
    // This tick identifies the file independently of the changing progress bar.
    grid[1][1 + slot..4 + slot].fill(shade(2));
    grid[1][2 + slot] = ink;

    if let Some(value) = percent {
        let p = usize::from(value.min(100));
        match p {
            0..=9 => stamp(&mut grid, ink, 5, 6, &DIGITS[p]),
            10..=99 => {
                stamp(&mut grid, ink, 1, 6, &DIGITS[p / 10]);
                stamp(&mut grid, ink, 9, 6, &DIGITS[p % 10]);
            }
            _ => {
                // The only three-digit value can use narrower zeroes.
                stamp(&mut grid, ink, 1, 2, &[1, 3, 3, 3, 3, 3, 3, 3]);
                for x in [4, 10] {
                    stamp(&mut grid, ink, x, 5, &[14, 27, 27, 27, 27, 27, 27, 14]);
                }
            }
        }
        let length = match p {
            0 => 0,
            100 => 12,
            _ => ((p * 12 + 50) / 100).clamp(1, 11),
        };
        for row in &mut grid[12..14] {
            row[2..14].fill(track);
            row[2..2 + length].fill(ink);
        }
    } else {
        stamp(
            &mut grid,
            ink,
            3,
            10,
            &[48, 48, 48, 48, 819, 438, 252, 120, 48],
        );
        grid[13][3..13].fill(ink);
    }

    let mut rgba = Vec::with_capacity(32 * 32 * 4);
    for row in grid {
        for _ in 0..2 {
            for pixel in row {
                rgba.extend_from_slice(&pixel);
                rgba.extend_from_slice(&pixel);
            }
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn pixels(slot: usize, p: Option<u8>) -> Vec<u8> {
        super::pixels(slot, p, &palette([75, 214, 255]))
    }

    fn pixel(image: &[u8], x: usize, y: usize) -> Rgba {
        let offset = 4 * (32 * y + x);
        image[offset..offset + 4].try_into().unwrap()
    }

    fn ink_mask(image: &[u8], row: usize) -> u16 {
        (0..16).fold(0, |bits, x| {
            (bits << 1) | u16::from(pixel(image, x * 2, row * 2) == pixel(image, 4, 2))
        })
    }

    #[test]
    fn all_slots_are_distinct_even_without_color() {
        let mut fills = HashSet::new();
        let mut marks = HashSet::new();
        for (slot, &expected) in palette([75, 214, 255]).iter().enumerate() {
            let image = pixels(slot, None);
            assert_eq!(image.len(), 32 * 32 * 4);
            assert_eq!(pixel(&image, 0, 0), [0; 4]);
            let [r, g, b, a] = pixel(&image, 14, 4);
            assert_eq!(a, 255);
            assert_eq!([r, g, b], expected);
            assert!(fills.insert((r, g, b)));
            let ink = pixel(&image, (2 + slot) * 2, 2);
            let marker = |buf: &[u8]| {
                (0..16)
                    .map(|x| pixel(buf, 2 * x, 2) == ink)
                    .collect::<Vec<_>>()
            };
            assert!(marks.insert(marker(&image)));
            assert_eq!(marker(&image), marker(&pixels(slot, Some(64))));
            for y in 0..32 {
                for x in 0..32 {
                    assert_eq!(pixel(&image, x, y), pixel(&image, x & !1, y & !1));
                }
            }
        }
    }

    #[test]
    fn accents_drive_the_primary_and_keep_every_slot_distinct() {
        for accent in [
            [0; 3],
            [255; 3],
            [255, 122, 31],
            [15, 16, 35],
            [11, 91, 216],
        ] {
            let colors = palette(accent);
            assert_eq!(colors[0], accent);
            assert_eq!(colors.iter().collect::<HashSet<_>>().len(), SLOTS);
            for (slot, &fill) in colors.iter().enumerate() {
                let image = super::pixels(slot, Some(54), &colors);
                assert_eq!(&pixel(&image, 14, 4)[..3], fill);
                assert_ne!(&pixel(&image, 2 * (2 + slot), 2)[..3], fill);
            }
        }
    }

    #[test]
    fn percentages_are_unique_and_only_one_hundred_fills_the_track() {
        let mut masks = HashSet::new();
        let mut previous = 0;
        for p in (0..=100).map(Some).chain([None]) {
            let image = pixels(0, p);
            let glyph: [u16; 9] = std::array::from_fn(|row| ink_mask(&image, 3 + row));
            assert!(masks.insert(glyph), "repeated glyph at {p:?}");
            if let Some(p) = p {
                assert_eq!(ink_mask(&image, 12), ink_mask(&image, 13));
                let length = ink_mask(&image, 12).count_ones();
                assert!(length >= previous);
                assert_eq!(length == 0, p == 0);
                assert_eq!(length == 12, p == 100);
                previous = length;
            }
        }
        assert_eq!(pixels(0, Some(255)), pixels(0, Some(100)));
    }
}
