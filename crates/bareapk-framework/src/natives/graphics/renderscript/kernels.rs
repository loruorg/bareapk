//! What the ready scripts of the platform do with bytes: 1 or 4 channels, rows without gaps.

/// Bytes with a width in elements, a height, and channels in each element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Shape {
    pub width: usize,
    pub height: usize,
    pub channels: usize,
}

impl Shape {
    fn row(&self) -> usize {
        self.width * self.channels
    }
}

fn to_byte(v: f32) -> u8 {
    // The cast ends at 0 and 255.
    (v + 0.5) as u8
}

/// A row with `pad` more elements on both sides, which repeat the outer ones.
fn widen(row: &[f32], channels: usize, pad: usize, out: &mut Vec<f32>) {
    out.clear();
    (0..pad).for_each(|_| out.extend_from_slice(&row[..channels]));
    out.extend_from_slice(row);
    (0..pad).for_each(|_| out.extend_from_slice(&row[row.len() - channels..]));
}

/// Adds `weight` times each number of `from`.
fn add(to: &mut [f32], from: impl Iterator<Item = f32>, weight: f32) {
    to.iter_mut().zip(from).for_each(|(to, v)| *to += v * weight);
}

/// `ScriptIntrinsicBlur`. The weights are those of the platform. The outer pixels go on behind the edge.
pub(super) fn blur(input: &[u8], shape: Shape, radius: f32) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    if shape.width == 0 || shape.height == 0 {
        return out;
    }
    let reach = radius.ceil() as usize;
    let sigma = 0.4 * radius + 0.6;
    let mut weights: Vec<f32> =
        (0..=2 * reach).map(|i| (-(i as f32 - reach as f32).powi(2) / (2.0 * sigma * sigma)).exp()).collect();
    let sum: f32 = weights.iter().sum();
    weights.iter_mut().for_each(|w| *w /= sum);
    let (mut down, mut wide, mut across) = (vec![0.0; shape.row()], Vec::new(), vec![0.0; shape.row()]);
    for y in 0..shape.height {
        down.fill(0.0);
        for (i, weight) in weights.iter().enumerate() {
            let from = (y + i).saturating_sub(reach).min(shape.height - 1);
            add(&mut down, input[from * shape.row()..][..shape.row()].iter().map(|v| f32::from(*v)), *weight);
        }
        widen(&down, shape.channels, reach, &mut wide);
        across.fill(0.0);
        for (i, weight) in weights.iter().enumerate() {
            add(&mut across, wide[i * shape.channels..].iter().copied(), *weight);
        }
        out.extend(across.iter().map(|v| to_byte(*v)));
    }
    out
}

/// `ScriptIntrinsicConvolve3x3` and `5x5`: `side` rows of weights around each pixel.
pub(super) fn convolve(input: &[u8], shape: Shape, side: usize, weights: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    if shape.width == 0 || shape.height == 0 {
        return out;
    }
    let reach = side / 2;
    let (mut row, mut wide, mut sum) = (Vec::new(), Vec::new(), vec![0.0; shape.row()]);
    for y in 0..shape.height {
        sum.fill(0.0);
        for (i, weights) in weights.chunks(side).enumerate() {
            let from = (y + i).saturating_sub(reach).min(shape.height - 1);
            row.clear();
            row.extend(input[from * shape.row()..][..shape.row()].iter().map(|v| f32::from(*v)));
            widen(&row, shape.channels, reach, &mut wide);
            for (k, weight) in weights.iter().enumerate() {
                add(&mut sum, wide[k * shape.channels..].iter().copied(), *weight);
            }
        }
        out.extend(sum.iter().map(|v| to_byte(*v)));
    }
    out
}

/// `ScriptIntrinsicColorMatrix`: a matrix with 4 columns, and what is added to each channel, where 1 is the whole of it.
pub(super) fn color_matrix(input: &[u8], matrix: &[f32; 16], more: &[f32; 4]) -> Vec<u8> {
    let (pixels, _) = input.as_chunks::<4>();
    let change = |pixel: &[u8; 4]| {
        std::array::from_fn::<u8, 4, _>(|row| {
            let sum: f32 = (0..4).map(|column| matrix[column * 4 + row] * f32::from(pixel[column])).sum();
            to_byte(sum + more[row] * 255.0)
        })
    };
    pixels.iter().flat_map(change).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRAY: Shape = Shape { width: 7, height: 5, channels: 1 };

    #[test]
    fn a_blur_keeps_one_color_and_spreads_a_point_evenly() {
        for radius in [0.5, 1.0, 7.3, 25.0] {
            assert_eq!(blur(&[255; 35], GRAY, radius), [255; 35]);
        }
        let mut point = [0; 35];
        point[2 * 7 + 3] = 255;
        let out = blur(&point, GRAY, 1.0);
        // The weights for a radius of 1 are 0.2741, 0.4519 and 0.2741.
        assert_eq!(out[7 + 1..][..5], [0, 19, 32, 19, 0]);
        assert_eq!(out[2 * 7 + 1..][..5], [0, 32, 52, 32, 0]);
        let mirrored: Vec<u8> = out.iter().rev().copied().collect();
        assert_eq!(out, mirrored);
    }

    #[test]
    fn channels_do_not_mix() {
        let shape = Shape { width: 3, height: 2, channels: 4 };
        let input: Vec<u8> = [[10, 0, 200, 255]; 6].concat();
        assert_eq!(blur(&input, shape, 3.0), input);
    }

    #[test]
    fn empty_pictures_stay_empty() {
        let shape = Shape { width: 0, height: 4, channels: 4 };
        assert!(blur(&[], shape, 3.0).is_empty() && convolve(&[], shape, 3, &[0.0; 9]).is_empty());
    }

    #[test]
    fn a_convolution_moves_and_ends_at_the_limits() {
        let shape = Shape { width: 3, height: 1, channels: 1 };
        let left = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        assert_eq!(convolve(&[1, 2, 3], shape, 3, &left), [1, 1, 2]);
        assert_eq!(convolve(&[1, 2, 200], shape, 3, &[1.0; 9]), [12, 255, 255]);
        assert_eq!(convolve(&[1, 2, 3], shape, 3, &[-1.0; 9]), [0; 3]);
    }

    #[test]
    fn a_color_matrix_has_columns() {
        let mut swap = [0.0; 16];
        // Red goes to green.
        swap[1] = 1.0;
        swap[15] = 1.0;
        assert_eq!(color_matrix(&[100, 7, 9, 255], &swap, &[0.0, 0.0, 0.5, 0.0]), [0, 100, 128, 255]);
    }
}
