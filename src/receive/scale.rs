//! Scale the two NV12 planes before expanding to BGRA. One scaler per decoder.
use crate::Frame;

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
mod sse2;

type Size = (usize, usize);

#[derive(Default)]
pub(super) struct Scaler {
    y: Plane,
    uv: Plane,
    scratch: Vec<u8>,
}

fn fit((w, h): (u32, u32), (bw, bh): (u32, u32)) -> (u32, u32) {
    if bw == 0 || bh == 0 {
        return (w, h);
    }
    let factor = (bw as f64 / w as f64).min(bh as f64 / h as f64);
    let side = |n: u32| ((n as f64 * factor).round() as u32).max(1);
    let size = (side(w), side(h));
    // Bound the allocation even for oversized windows spanning several displays.
    if u64::from(size.0) * u64::from(size.1) > 8192 * 4320 {
        (w, h)
    } else {
        size
    }
}

impl Scaler {
    pub(super) fn convert(
        &mut self,
        nv12: &[u8],
        src: (u32, u32),
        bounds: (u32, u32),
    ) -> Option<Frame> {
        if !crate::video::valid(src) {
            return None;
        }
        let (w, h) = (src.0 as usize, src.1 as usize);
        let n = w * h;
        let (mut y_plane, mut uv_plane) = nv12.get(..n + n / 2)?.split_at(n);
        let (width, height) = fit(src, bounds);
        let dst = (width as usize, height as usize);
        if src != (width, height) {
            self.y.scale::<1>(y_plane, (w, h), dst, &mut self.scratch);
            self.uv.scale::<2>(
                uv_plane,
                (w / 2, h / 2),
                (dst.0.div_ceil(2), dst.1.div_ceil(2)),
                &mut self.scratch,
            );
            y_plane = &self.y.output;
            uv_plane = &self.uv.output;
        }
        let image = yuv::YuvBiPlanarImage {
            width,
            height,
            y_stride: width,
            uv_stride: width.next_multiple_of(2),
            y_plane,
            uv_plane,
        };
        let mut bgra = vec![0; dst.0 * dst.1 * 4];
        yuv::yuv_nv12_to_bgra(
            &image,
            &mut bgra,
            width * 4,
            yuv::YuvRange::Limited,
            yuv::YuvStandardMatrix::Bt709,
            yuv::YuvConversionMode::Balanced,
        )
        .ok()?;
        Some(Frame {
            width,
            height,
            bgra,
        })
    }
}

// A half-size pass first keeps the Lanczos2 support within eight samples.
// Fold edge weights onto the first/last sample. Q7 sums exactly to 128 so
// flat areas stay flat, and signed, centered bytes fit an i16 accumulator.
struct Tap {
    start: usize,
    center: usize,
    weights: [i16; 8],
}

fn axis(src: usize, dst: usize) -> Vec<Tap> {
    let step = src as f64 / dst as f64;
    let kernel = |x: f64| {
        if step <= 1.0 {
            // Catmull-Rom bicubic for enlargement.
            if x < 1.0 {
                1.0 + x * x * (1.5 * x - 2.5)
            } else {
                -0.5 * (x - 1.0) * (x - 2.0).powi(2)
            }
        } else if x < 1e-8 {
            1.0
        } else {
            let t = x * std::f64::consts::PI;
            t.sin() * (t * 0.5).sin() * 2.0 / (t * t)
        }
    };
    (0..dst)
        .map(|i| {
            let pos = (i as f64 + 0.5) * step - 0.5;
            let base = pos.floor() as isize;
            let start = ((base - 3).max(0) as usize).min(src.saturating_sub(8));
            let center = (base.max(0) as usize).min(src.saturating_sub(2));
            let mut coeff = [0.0; 8];
            for j in base - 3..=base + 4 {
                let x = (pos - j as f64).abs() / step.max(1.0);
                if x < 2.0 {
                    coeff[j.clamp(0, src as isize - 1) as usize - start] += kernel(x);
                }
            }
            let sum: f64 = coeff.iter().sum();
            let mut weights = coeff.map(|v| (v * 128.0 / sum).round() as i16);
            weights[pos.round() as usize - start] += 128 - weights.iter().sum::<i16>();
            debug_assert!(weights.iter().map(|w| w.abs()).sum::<i16>() < 255);
            Tap {
                start,
                center,
                weights,
            }
        })
        .collect()
}

#[derive(Default)]
struct Plane {
    plan: (Size, Size),
    x: Vec<Tap>,
    y: Vec<Tap>,
    row: Vec<u8>,
    output: Vec<u8>,
}

impl Plane {
    // C is one byte for luma, two interleaved bytes for chroma.
    fn scale<const C: usize>(
        &mut self,
        input: &[u8],
        mut src: Size,
        dst: Size,
        scratch: &mut Vec<u8>,
    ) {
        let mut data = input;
        while src.0 > 2 * dst.0 || src.1 > 2 * dst.1 || src == (2 * dst.0, 2 * dst.1) {
            let next = (src.0.div_ceil(2), src.1.div_ceil(2));
            self.output.resize(next.0 * next.1 * C, 0);
            half::<C>(data, src, &mut self.output);
            if next == dst {
                return;
            }
            // Alternate buffers between successive reductions.
            std::mem::swap(&mut self.output, scratch);
            data = scratch;
            src = next;
        }
        if self.plan != (src, dst) {
            self.x = axis(src.0, dst.0);
            self.y = axis(src.1, dst.1);
            self.plan = (src, dst);
        }
        self.output.resize(dst.0 * dst.1 * C, 0);
        let row_len = src.0.max(8) * C;
        let (x, y) = (&self.x, &self.y);
        let render = |taps: &[Tap], out: &mut [u8], row: &mut [u8]| {
            render_rows::<C>(data, src, x, taps, out, row);
        };
        // Split large output planes into independent bands. Keep one band
        // on the decoder thread and fall back if workers cannot be created.
        let workers = if dst.0 * dst.1 >= 3_000_000 {
            std::thread::available_parallelism()
                .map_or(1, |n| n.get().min(4))
                .min(dst.1)
        } else {
            1
        };
        self.row.resize(row_len * workers, 0);
        if workers > 1 {
            let band = dst.1.div_ceil(workers);
            let done = std::thread::scope(|scope| {
                let mut bands = y
                    .chunks(band)
                    .zip(self.output.chunks_mut(band * dst.0 * C))
                    .zip(self.row.chunks_exact_mut(row_len));
                let ((taps, out), row) = bands.next().unwrap();
                for ((t, o), r) in bands {
                    if std::thread::Builder::new()
                        .spawn_scoped(scope, move || render(t, o, r))
                        .is_err()
                    {
                        return false;
                    }
                }
                render(taps, out, row);
                true
            });
            if done {
                return;
            }
        }
        render(y, &mut self.output, &mut self.row[..row_len]);
    }
}

fn render_rows<const C: usize>(
    data: &[u8],
    src: Size,
    x: &[Tap],
    y: &[Tap],
    out: &mut [u8],
    row: &mut [u8],
) {
    let stride = src.0 * C;
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    let simd = is_x86_feature_detected!("sse2");
    for (tap, out) in y.iter().zip(out.chunks_exact_mut(x.len() * C)) {
        let rows: [&[u8]; 8] = std::array::from_fn(|i| {
            let offset = (tap.start + i).min(src.1 - 1) * stride;
            &data[offset..offset + stride]
        });
        let middle = tap.center - tap.start;
        #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
        let first = 0;
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        let first = if simd {
            // All eight rows have stride bytes. The working row is padded
            // to at least eight pixels for the horizontal loads.
            unsafe { sse2::vertical(&rows, middle, &tap.weights, &mut row[..stride]) }
        } else {
            0
        };
        for (i, p) in row[..stride].iter_mut().enumerate().skip(first) {
            *p = filter(&tap.weights, |j| rows[j][i], middle);
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        if simd && src.0 >= 8 {
            unsafe {
                sse2::horizontal::<C>(row, x, out);
            }
            continue;
        }
        for (t, pixel) in x.iter().zip(out.chunks_exact_mut(C)) {
            for (ch, p) in pixel.iter_mut().enumerate() {
                *p = filter(
                    &t.weights,
                    |j| row[(t.start + j) * C + ch],
                    t.center - t.start,
                );
            }
        }
    }
}

// Limit overshoot to the range of the two samples bracketing the center.
fn filter(weights: &[i16; 8], sample: impl Fn(usize) -> u8, middle: usize) -> u8 {
    let mut sum = 64;
    for (j, &w) in weights.iter().enumerate() {
        sum += i32::from(sample(j)) * i32::from(w);
    }
    let (a, b) = (sample(middle), sample(middle + 1));
    (sum >> 7).clamp(a.min(b) as i32, a.max(b) as i32) as u8
}

fn half<const C: usize>(data: &[u8], (w, h): Size, output: &mut [u8]) {
    let stride = w * C;
    for (y, out) in output.chunks_exact_mut(w.div_ceil(2) * C).enumerate() {
        let top = &data[2 * y * stride..][..stride];
        let bottom = &data[(2 * y + 1).min(h - 1) * stride..][..stride];
        #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
        let first = 0;
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        let first = if is_x86_feature_detected!("sse2") {
            unsafe { sse2::half::<C>(top, bottom, out) }
        } else {
            0
        };
        for (x, pixel) in out.chunks_exact_mut(C).enumerate().skip(first / C) {
            for (ch, p) in pixel.iter_mut().enumerate() {
                let i = 2 * x * C + ch;
                let j = (2 * x + 1).min(w - 1) * C + ch;
                *p = ((top[i] as u16 + top[j] as u16 + bottom[i] as u16 + bottom[j] as u16 + 2)
                    >> 2) as u8;
            }
        }
    }
}

#[test]
fn odd_viewport_preserves_chroma() {
    let mut scaler = Scaler::default();
    let mut input = vec![96; 38 * 22];
    input.extend([48, 192].repeat(19 * 11));
    let original = scaler.convert(&input, (38, 22), (38, 22)).unwrap();
    for size in [(19, 11), (29, 17), (57, 33), (1, 1)] {
        let frame = scaler.convert(&input, (38, 22), size).unwrap();
        assert_eq!((frame.width, frame.height), size);
        assert!(frame.bgra.chunks_exact(4).all(|p| p == &original.bgra[..4]));
    }
}
