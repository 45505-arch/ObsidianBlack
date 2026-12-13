use std::sync::OnceLock;

const ROOK_TABLE_SIZE: usize = 102_400;
const BISHOP_TABLE_SIZE: usize = 5_248;

#[derive(Copy, Clone, Default)]
struct SliderEntry {
    mask: u64,
    magic: u64,
    offset: u32,
    shift: u8,
}

struct SliderTables {
    rooks: [SliderEntry; 64],
    bishops: [SliderEntry; 64],
    rook_attacks: Vec<u64>,
    bishop_attacks: Vec<u64>,
}

static SLIDERS: OnceLock<SliderTables> = OnceLock::new();

pub fn init() {
    let _ = SLIDERS.get_or_init(init_slider_tables);
}

#[inline(always)]
pub fn rook_attacks_fast(sq: usize, occ: u64) -> u64 {
    let t = SLIDERS.get_or_init(init_slider_tables);
    let e = &t.rooks[sq];
    let idx = slider_index(e, occ);
    // Safety: table offsets and sizes match the exact bitmask permutations for each square.
    unsafe { *t.rook_attacks.get_unchecked(idx) }
}

#[inline(always)]
pub fn bishop_attacks_fast(sq: usize, occ: u64) -> u64 {
    let t = SLIDERS.get_or_init(init_slider_tables);
    let e = &t.bishops[sq];
    let idx = slider_index(e, occ);
    unsafe { *t.bishop_attacks.get_unchecked(idx) }
}

#[inline(always)]
fn slider_index(e: &SliderEntry, occ: u64) -> usize {
    #[cfg(all(target_arch = "x86_64", target_feature = "bmi2", not(feature = "software-magic")))]
    {
        let pext = unsafe { std::arch::x86_64::_pext_u64(occ, e.mask) } as usize;
        e.offset as usize + pext
    }
    #[cfg(not(all(target_arch = "x86_64", target_feature = "bmi2", not(feature = "software-magic"))))]
    {
        let key = ((occ & e.mask).wrapping_mul(e.magic)) >> e.shift;
        e.offset as usize + key as usize
    }
}

fn rook_mask(sq: usize) -> u64 {
    let (r, f) = (sq / 8, sq % 8);
    let mut m = 0u64;
    for nr in (r + 1)..7 { m |= 1u64 << (nr * 8 + f); }
    for nr in 1..r { m |= 1u64 << (nr * 8 + f); }
    for nf in (f + 1)..7 { m |= 1u64 << (r * 8 + nf); }
    for nf in 1..f { m |= 1u64 << (r * 8 + nf); }
    m
}

fn bishop_mask(sq: usize) -> u64 {
    let (r, f) = ((sq / 8) as i32, (sq % 8) as i32);
    let mut m = 0u64;
    for &(dr, df) in &[(1, 1), (1, -1), (-1, 1), (-1, -1)] {
        let (mut nr, mut nf) = (r + dr, f + df);
        while (1..=6).contains(&nr) && (1..=6).contains(&nf) {
            m |= 1u64 << (nr * 8 + nf);
            nr += dr;
            nf += df;
        }
    }
    m
}

fn slow_attacks(sq: usize, occ: u64, is_bishop: bool) -> u64 {
    let (r, f) = ((sq / 8) as i32, (sq % 8) as i32);
    let dirs = if is_bishop {
        [(1, 1), (1, -1), (-1, 1), (-1, -1)]
    } else {
        [(1, 0), (-1, 0), (0, 1), (0, -1)]
    };
    let mut atk = 0u64;
    for &(dr, df) in &dirs {
        let (mut nr, mut nf) = (r + dr, f + df);
        while (0..8).contains(&nr) && (0..8).contains(&nf) {
            let bit = 1u64 << (nr * 8 + nf);
            atk |= bit;
            if (occ & bit) != 0 { break; }
            nr += dr;
            nf += df;
        }
    }
    atk
}

#[allow(dead_code)]
fn pext_software(src: u64, mut mask: u64) -> usize {
    let mut res = 0usize;
    let mut bit = 1usize;
    while mask != 0 {
        let lsb = mask & mask.wrapping_neg();
        if (src & lsb) != 0 { res |= bit; }
        mask &= mask - 1;
        bit <<= 1;
    }
    res
}

fn init_slider_tables() -> SliderTables {
    let mut rooks = [SliderEntry::default(); 64];
    let mut bishops = [SliderEntry::default(); 64];
    let mut rook_attacks = vec![0u64; ROOK_TABLE_SIZE];
    let mut bishop_attacks = vec![0u64; BISHOP_TABLE_SIZE];

    let mut seed = 0x7263_D9BD_8409_F526u64;
    let mut next_u64 = || -> u64 {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        seed.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };

    let use_pext = cfg!(all(
        target_arch = "x86_64",
        target_feature = "bmi2",
        not(feature = "software-magic")
    ));

    for is_bishop in [false, true] {
        let mut offset = 0usize;
        for sq in 0..64 {
            let mask = if is_bishop { bishop_mask(sq) } else { rook_mask(sq) };
            let bits = mask.count_ones() as usize;
            let count = 1usize << bits;
            let shift = (64 - bits) as u8;

            let mut subsets = Vec::with_capacity(count);
            let mut attacks = Vec::with_capacity(count);
            let mut sub = 0u64;
            loop {
                subsets.push(sub);
                attacks.push(slow_attacks(sq, sub, is_bishop));
                sub = sub.wrapping_sub(mask) & mask;
                if sub == 0 { break; }
            }

            let target_table = if is_bishop { &mut bishop_attacks } else { &mut rook_attacks };
            let mut magic = 0u64;

            if use_pext {
                for i in 0..count {
                    let idx = offset + pext_software(subsets[i], mask);
                    target_table[idx] = attacks[i];
                }
            } else {
                let mut used = vec![0u64; count];
                let mut occupied = vec![false; count];
                loop {
                    let cand = next_u64() & next_u64() & next_u64();
                    if (mask.wrapping_mul(cand) & 0xFF00_0000_0000_0000).count_ones() < 6 {
                        continue;
                    }
                    occupied.fill(false);
                    let mut ok = true;
                    for i in 0..count {
                        let idx = (subsets[i].wrapping_mul(cand) >> shift) as usize;
                        if !occupied[idx] {
                            occupied[idx] = true;
                            used[idx] = attacks[i];
                        } else if used[idx] != attacks[i] {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        magic = cand;
                        target_table[offset..offset + count].copy_from_slice(&used);
                        break;
                    }
                }
            }

            let entry = SliderEntry { mask, magic, offset: offset as u32, shift };
            if is_bishop { bishops[sq] = entry; } else { rooks[sq] = entry; }
            offset += count;
        }
    }

    SliderTables { rooks, bishops, rook_attacks, bishop_attacks }
}
