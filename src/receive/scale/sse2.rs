use super::Tap;
#[cfg(target_arch = "x86")]
use std::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

// The scalar loops handle any remaining bytes, including incomplete pairs.
#[target_feature(enable = "sse2")]
pub(super) unsafe fn half<const C: usize>(a: &[u8], b: &[u8], out: &mut [u8]) -> usize {
    let mask = _mm_set1_epi16(255);
    let mut i = 0;
    while i + 16 <= a.len() {
        let x = _mm_loadu_si128(a.as_ptr().add(i).cast());
        let y = _mm_loadu_si128(b.as_ptr().add(i).cast());
        let pair = |v| {
            if C == 1 {
                _mm_add_epi16(_mm_and_si128(v, mask), _mm_srli_epi16::<8>(v))
            } else {
                // U0 V0 U1 V1 -> (U0+U1) (V0+V1), with 16-bit lanes.
                let lo = _mm_unpacklo_epi8(v, _mm_setzero_si128());
                let hi = _mm_unpackhi_epi8(v, _mm_setzero_si128());
                let sum = |z| _mm_add_epi16(z, _mm_srli_epi64::<32>(z));
                _mm_unpacklo_epi64(
                    _mm_shuffle_epi32::<0x88>(sum(lo)),
                    _mm_shuffle_epi32::<0x88>(sum(hi)),
                )
            }
        };
        let sum = _mm_add_epi16(pair(x), pair(y));
        let avg = _mm_srli_epi16::<2>(_mm_add_epi16(sum, _mm_set1_epi16(2)));
        _mm_storel_epi64(
            out.as_mut_ptr().add(i / 2).cast(),
            _mm_packus_epi16(avg, avg),
        );
        i += 16;
    }
    i / 2
}

#[target_feature(enable = "sse2")]
pub(super) unsafe fn vertical(
    rows: &[&[u8]; 8],
    middle: usize,
    weights: &[i16; 8],
    out: &mut [u8],
) -> usize {
    let mut i = 0;
    let zero = _mm_setzero_si128();
    let coeff = weights.map(|w| _mm_set1_epi16(w));
    while i + 16 <= out.len() {
        let load = |j: usize| _mm_loadu_si128(rows[j].as_ptr().add(i).cast());
        // Center before the arithmetic shift. Q7 weights sum to 128.
        let mut lo = _mm_set1_epi16(64 - 128 * 128);
        let mut hi = lo;
        for (j, &k) in coeff.iter().enumerate() {
            let v = load(j);
            lo = _mm_add_epi16(lo, _mm_mullo_epi16(_mm_unpacklo_epi8(v, zero), k));
            hi = _mm_add_epi16(hi, _mm_mullo_epi16(_mm_unpackhi_epi8(v, zero), k));
        }
        let finish = |v| _mm_add_epi16(_mm_srai_epi16::<7>(v), _mm_set1_epi16(128));
        let value = _mm_packus_epi16(finish(lo), finish(hi));
        let (a, b) = (load(middle), load(middle + 1));
        let bounded = _mm_min_epu8(_mm_max_epu8(value, _mm_min_epu8(a, b)), _mm_max_epu8(a, b));
        _mm_storeu_si128(out.as_mut_ptr().add(i).cast(), bounded);
        i += 16;
    }
    i
}

#[target_feature(enable = "sse2")]
pub(super) unsafe fn horizontal<const C: usize>(row: &[u8], taps: &[Tap], out: &mut [u8]) {
    for (t, pixel) in taps.iter().zip(out.chunks_exact_mut(C)) {
        // axis() always keeps the complete eight-sample window in this row.
        let ptr = row.as_ptr().add(t.start * C);
        let weights = _mm_loadu_si128(t.weights.as_ptr().cast());
        let dot = |v| {
            let pairs = _mm_madd_epi16(v, weights);
            let sums = _mm_add_epi32(pairs, _mm_srli_si128::<8>(pairs));
            let total = _mm_add_epi32(sums, _mm_srli_si128::<4>(sums));
            (_mm_cvtsi128_si32(total) + 64) >> 7
        };
        let bound = |v: i32, ch: usize| {
            let a = *row.get_unchecked(t.center * C + ch);
            let b = *row.get_unchecked((t.center + 1) * C + ch);
            v.clamp(a.min(b) as i32, a.max(b) as i32) as u8
        };
        if C == 1 {
            pixel[0] = bound(
                dot(_mm_unpacklo_epi8(
                    _mm_loadl_epi64(ptr.cast()),
                    _mm_setzero_si128(),
                )),
                0,
            );
        } else {
            let uv = _mm_loadu_si128(ptr.cast());
            pixel[0] = bound(dot(_mm_and_si128(uv, _mm_set1_epi16(255))), 0);
            pixel[1] = bound(dot(_mm_srli_epi16::<8>(uv)), 1);
        }
    }
}
