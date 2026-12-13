use std::fs::File;
use std::io::{self, Read};

pub const INPUTS: usize = 768;
pub const HIDDEN: usize = 1024;
pub const QA: i32 = 255;
pub const QB: i32 = 64;
pub const SCALE: i32 = 400;

/// 64-byte aligned neuron row for AVX2 / AVX-512 loads without stack overflow on Windows.
#[repr(C, align(64))]
#[derive(Clone, Copy)]
pub struct AlignedRow(pub [i16; HIDDEN]);

impl AlignedRow {
    pub const fn zeroed() -> Self {
        Self([0; HIDDEN])
    }
}

pub struct NnueNetwork {
    pub ft_weights: Box<[AlignedRow]>, // Length: INPUTS (768)
    pub ft_biases: AlignedRow,
    pub out_weights: [AlignedRow; 2],  // [0]: Side-to-Move, [1]: Opponent
    pub out_bias: i16,
}

impl NnueNetwork {
    /// Load a bullet-quantized (768 -> 1024)x2 -> 1 binary weight file (QA=255, QB=64).
    pub fn load_from_file(path: &str) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let expected_i16 = INPUTS * HIDDEN + HIDDEN + 2 * HIDDEN + 1;
        let expected_bytes = expected_i16 * 2;
        let mut buf = vec![0u8; expected_bytes];
        file.read_exact(&mut buf)?;

        let mut ft_weights = vec![AlignedRow::zeroed(); INPUTS].into_boxed_slice();
        let mut ft_biases = AlignedRow::zeroed();
        let mut out_weights = [AlignedRow::zeroed(), AlignedRow::zeroed()];

        let mut chunks = buf.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]));
        for row in ft_weights.iter_mut() {
            for w in row.0.iter_mut() {
                *w = chunks.next().unwrap();
            }
        }
        for b in ft_biases.0.iter_mut() {
            *b = chunks.next().unwrap();
        }
        for side in out_weights.iter_mut() {
            for w in side.0.iter_mut() {
                *w = chunks.next().unwrap();
            }
        }
        let out_bias = chunks.next().unwrap();

        Ok(Self {
            ft_weights,
            ft_biases,
            out_weights,
            out_bias,
        })
    }
}

#[repr(C, align(64))]
#[derive(Clone, Copy)]
pub struct Accumulator {
    pub vals: [AlignedRow; 2],
}

impl Accumulator {
    pub const fn zeroed() -> Self {
        Self {
            vals: [AlignedRow::zeroed(), AlignedRow::zeroed()],
        }
    }

    #[inline(always)]
    pub fn feature_index(perspective: usize, piece_color: usize, piece_type: usize, sq: usize) -> usize {
        let rel_color = if perspective == piece_color { 0 } else { 1 };
        let rel_sq = if perspective == 0 { sq } else { sq ^ 56 };
        rel_color * 384 + piece_type * 64 + rel_sq
    }

    pub fn refresh(&mut self, net: &NnueNetwork, mailbox: &[u8; 64]) {
        self.vals[0] = net.ft_biases;
        self.vals[1] = net.ft_biases;
        for (sq, &p) in mailbox.iter().enumerate() {
            if p < 12 {
                self.add_piece(net, p as usize, sq);
            }
        }
    }

    #[inline(always)]
    pub fn add_piece(&mut self, net: &NnueNetwork, piece: usize, sq: usize) {
        let (pc, pt) = (piece / 6, piece % 6);
        let w_row = &net.ft_weights[Self::feature_index(0, pc, pt, sq)].0;
        let b_row = &net.ft_weights[Self::feature_index(1, pc, pt, sq)].0;
        for i in 0..HIDDEN {
            self.vals[0].0[i] = self.vals[0].0[i].wrapping_add(w_row[i]);
            self.vals[1].0[i] = self.vals[1].0[i].wrapping_add(b_row[i]);
        }
    }

    #[inline(always)]
    pub fn sub_piece(&mut self, net: &NnueNetwork, piece: usize, sq: usize) {
        let (pc, pt) = (piece / 6, piece % 6);
        let w_row = &net.ft_weights[Self::feature_index(0, pc, pt, sq)].0;
        let b_row = &net.ft_weights[Self::feature_index(1, pc, pt, sq)].0;
        for i in 0..HIDDEN {
            self.vals[0].0[i] = self.vals[0].0[i].wrapping_sub(w_row[i]);
            self.vals[1].0[i] = self.vals[1].0[i].wrapping_sub(b_row[i]);
        }
    }

    #[inline(always)]
    pub fn move_piece(&mut self, net: &NnueNetwork, piece: usize, from: usize, to: usize) {
        let (pc, pt) = (piece / 6, piece % 6);
        let wf = &net.ft_weights[Self::feature_index(0, pc, pt, from)].0;
        let wt = &net.ft_weights[Self::feature_index(0, pc, pt, to)].0;
        let bf = &net.ft_weights[Self::feature_index(1, pc, pt, from)].0;
        let bt = &net.ft_weights[Self::feature_index(1, pc, pt, to)].0;
        for i in 0..HIDDEN {
            self.vals[0].0[i] = self.vals[0].0[i].wrapping_sub(wf[i]).wrapping_add(wt[i]);
            self.vals[1].0[i] = self.vals[1].0[i].wrapping_sub(bf[i]).wrapping_add(bt[i]);
        }
    }

    #[inline(always)]
    pub fn evaluate(&self, net: &NnueNetwork, side_to_move: usize) -> i32 {
        let us = &self.vals[side_to_move].0;
        let them = &self.vals[side_to_move ^ 1].0;

        let sum = {
            #[cfg(all(target_arch = "x86_64", target_feature = "avx512bw"))]
            unsafe {
                dot_screlu_avx512(us, &net.out_weights[0].0)
                    + dot_screlu_avx512(them, &net.out_weights[1].0)
            }
            #[cfg(all(target_arch = "x86_64", target_feature = "avx2", not(target_feature = "avx512bw")))]
            unsafe {
                dot_screlu_avx2(us, &net.out_weights[0].0)
                    + dot_screlu_avx2(them, &net.out_weights[1].0)
            }
            #[cfg(not(all(target_arch = "x86_64", any(target_feature = "avx2", target_feature = "avx512bw"))))]
            {
                dot_screlu_scalar(us, &net.out_weights[0].0)
                    + dot_screlu_scalar(them, &net.out_weights[1].0)
            }
        };

        let eval = (sum / QA + net.out_bias as i32) * SCALE / (QA * QB);
        if side_to_move == 1 { eval + 5 } else { eval }
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "avx512bw"))]
#[target_feature(enable = "avx512bw", enable = "avx512f")]
unsafe fn dot_screlu_avx512(acc: &[i16; HIDDEN], weights: &[i16; HIDDEN]) -> i32 {
    use std::arch::x86_64::*;
    let zero = _mm512_setzero_si512();
    let qa = _mm512_set1_epi16(QA as i16);
    let mut sum = _mm512_setzero_si512();

    let mut i = 0;
    while i < HIDDEN {
        let v = _mm512_load_si512(acc.as_ptr().add(i) as *const __m512i);
        let w = _mm512_load_si512(weights.as_ptr().add(i) as *const __m512i);
        let clamped = _mm512_min_epi16(_mm512_max_epi16(v, zero), qa);
        let vw = _mm512_mullo_epi16(clamped, w);
        let prod = _mm512_madd_epi16(vw, clamped);
        sum = _mm512_add_epi32(sum, prod);
        i += 32;
    }
    _mm512_reduce_add_epi32(sum)
}

#[cfg(all(target_arch = "x86_64", target_feature = "avx2", not(target_feature = "avx512bw")))]
#[target_feature(enable = "avx2")]
unsafe fn dot_screlu_avx2(acc: &[i16; HIDDEN], weights: &[i16; HIDDEN]) -> i32 {
    use std::arch::x86_64::*;
    let zero = _mm256_setzero_si256();
    let qa = _mm256_set1_epi16(QA as i16);
    let mut sum = _mm256_setzero_si256();

    let mut i = 0;
    while i < HIDDEN {
        let v = _mm256_load_si256(acc.as_ptr().add(i) as *const __m256i);
        let w = _mm256_load_si256(weights.as_ptr().add(i) as *const __m256i);
        let clamped = _mm256_min_epi16(_mm256_max_epi16(v, zero), qa);
        let vw = _mm256_mullo_epi16(clamped, w);
        let prod = _mm256_madd_epi16(vw, clamped);
        sum = _mm256_add_epi32(sum, prod);
        i += 16;
    }

    let hi = _mm256_extracti128_si256::<1>(sum);
    let lo = _mm256_castsi256_si128(sum);
    let s128 = _mm_add_epi32(lo, hi);
    let hi64 = _mm_unpackhi_epi64(s128, s128);
    let s64 = _mm_add_epi32(s128, hi64);
    let hi32 = _mm_shuffle_epi32::<0b01_01_01_01>(s64);
    _mm_cvtsi128_si32(_mm_add_epi32(s64, hi32))
}

#[allow(dead_code)]
fn dot_screlu_scalar(acc: &[i16; HIDDEN], weights: &[i16; HIDDEN]) -> i32 {
    let mut sum = 0i32;
    for i in 0..HIDDEN {
        let v = (acc[i] as i32).clamp(0, QA);
        sum += v * v * (weights[i] as i32);
    }
    sum
}
