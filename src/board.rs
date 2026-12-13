use std::sync::OnceLock;
use crate::nnue::{Accumulator, NnueNetwork};
use crate::pext::{bishop_attacks_fast, rook_attacks_fast};

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Color {
    White = 0,
    Black = 1,
}

impl Color {
    #[inline(always)]
    pub fn opp(self) -> Self {
        match self {
            Color::White => Color::Black,
            Color::Black => Color::White,
        }
    }
}

pub const WP: usize = 0;
pub const WN: usize = 1;
pub const WB: usize = 2;
pub const WR: usize = 3;
pub const WQ: usize = 4;
pub const WK: usize = 5;
pub const BP: usize = 6;
pub const BN: usize = 7;
pub const BB: usize = 8;
pub const BR: usize = 9;
pub const BQ: usize = 10;
pub const BK: usize = 11;
pub const EMPTY: u8 = 12;

#[derive(Copy, Clone, PartialEq, Eq, Default, Debug)]
pub struct Move(pub u16);

pub const FLAG_QUIET: u16 = 0;
pub const FLAG_DOUBLE_PAWN: u16 = 1;
pub const FLAG_KING_CASTLE: u16 = 2;
pub const FLAG_QUEEN_CASTLE: u16 = 3;
pub const FLAG_CAPTURE: u16 = 4;
pub const FLAG_EP: u16 = 5;
pub const FLAG_PROMO_N: u16 = 8;
pub const FLAG_PROMO_B: u16 = 9;
pub const FLAG_PROMO_R: u16 = 10;
pub const FLAG_PROMO_Q: u16 = 11;

impl Move {
    #[inline(always)]
    pub const fn new(from: usize, to: usize, flag: u16) -> Self {
        Self((from as u16) | ((to as u16) << 6) | (flag << 12))
    }
    #[inline(always)]
    pub const fn from(self) -> usize { (self.0 & 0x3F) as usize }
    #[inline(always)]
    pub const fn to(self) -> usize { ((self.0 >> 6) & 0x3F) as usize }
    #[inline(always)]
    pub const fn flag(self) -> u16 { self.0 >> 12 }
    #[inline(always)]
    pub const fn is_capture(self) -> bool { (self.flag() & 4) != 0 }
    #[inline(always)]
    pub const fn is_promo(self) -> bool { (self.flag() & 8) != 0 }
    #[inline(always)]
    pub const fn is_none(self) -> bool { self.0 == 0 }

    pub fn to_uci(self) -> String {
        if self.is_none() {
            return "0000".to_string();
        }
        let f_file = (self.from() % 8) as u8 + b'a';
        let f_rank = (self.from() / 8) as u8 + b'1';
        let t_file = (self.to() % 8) as u8 + b'a';
        let t_rank = (self.to() / 8) as u8 + b'1';
        let mut s = format!(
            "{}{}{}{}",
            f_file as char, f_rank as char, t_file as char, t_rank as char
        );
        if self.is_promo() {
            let p = match self.flag() & 3 {
                0 => 'n',
                1 => 'b',
                2 => 'r',
                _ => 'q',
            };
            s.push(p);
        }
        s
    }
}

pub struct Tables {
    pub knight: [u64; 64],
    pub king: [u64; 64],
    pub pawn_atk: [[u64; 64]; 2],
    pub zobrist_piece: [[u64; 64]; 12],
    pub zobrist_side: u64,
    pub zobrist_castle: [u64; 16],
    pub zobrist_ep: [u64; 8],
    pub castle_mask: [u8; 64],
}

static TABLES: OnceLock<Tables> = OnceLock::new();

pub fn tables() -> &'static Tables {
    TABLES.get_or_init(|| {
        let mut knight = [0u64; 64];
        let mut king = [0u64; 64];
        let mut pawn_atk = [[0u64; 64]; 2];

        for sq in 0..64 {
            let r = (sq / 8) as i32;
            let f = (sq % 8) as i32;

            for &(dr, df) in &[
                (-2, -1), (-2, 1), (-1, -2), (-1, 2),
                (1, -2), (1, 2), (2, -1), (2, 1),
            ] {
                let (nr, nf) = (r + dr, f + df);
                if (0..8).contains(&nr) && (0..8).contains(&nf) {
                    knight[sq] |= 1u64 << (nr * 8 + nf);
                }
            }

            for dr in -1..=1 {
                for df in -1..=1 {
                    if dr == 0 && df == 0 { continue; }
                    let (nr, nf) = (r + dr, f + df);
                    if (0..8).contains(&nr) && (0..8).contains(&nf) {
                        king[sq] |= 1u64 << (nr * 8 + nf);
                    }
                }
            }

            if r < 7 {
                if f > 0 { pawn_atk[0][sq] |= 1u64 << ((r + 1) * 8 + (f - 1)); }
                if f < 7 { pawn_atk[0][sq] |= 1u64 << ((r + 1) * 8 + (f + 1)); }
            }
            if r > 0 {
                if f > 0 { pawn_atk[1][sq] |= 1u64 << ((r - 1) * 8 + (f - 1)); }
                if f < 7 { pawn_atk[1][sq] |= 1u64 << ((r - 1) * 8 + (f + 1)); }
            }
        }

        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next_u64 = || -> u64 {
            seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = seed;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };

        let mut zobrist_piece = [[0u64; 64]; 12];
        for p in 0..12 {
            for sq in 0..64 {
                zobrist_piece[p][sq] = next_u64();
            }
        }
        let zobrist_side = next_u64();
        let mut zobrist_castle = [0u64; 16];
        for c in 0..16 { zobrist_castle[c] = next_u64(); }
        let mut zobrist_ep = [0u64; 8];
        for f in 0..8 { zobrist_ep[f] = next_u64(); }

        let mut castle_mask = [15u8; 64];
        castle_mask[0] &= !2;
        castle_mask[4] &= !3;
        castle_mask[7] &= !1;
        castle_mask[56] &= !8;
        castle_mask[60] &= !12;
        castle_mask[63] &= !4;

        Tables {
            knight,
            king,
            pawn_atk,
            zobrist_piece,
            zobrist_side,
            zobrist_castle,
            zobrist_ep,
            castle_mask,
        }
    })
}

#[derive(Copy, Clone)]
pub struct Board {
    pub bb: [u64; 12],
    pub occ: [u64; 3],
    pub mailbox: [u8; 64],
    pub side: Color,
    pub castling: u8,
    pub ep_sq: u8,
    pub halfmove: u8,
    pub hash: u64,
}

impl Board {
    pub fn from_fen(fen: &str) -> Self {
        let mut b = Self {
            bb: [0; 12],
            occ: [0; 3],
            mailbox: [EMPTY; 64],
            side: Color::White,
            castling: 0,
            ep_sq: 64,
            halfmove: 0,
            hash: 0,
        };
        let parts: Vec<&str> = fen.split_whitespace().collect();
        if parts.is_empty() {
            return b;
        }
        let mut rank = 7usize;
        let mut file = 0usize;

        for ch in parts[0].chars() {
            if ch == '/' {
                if rank > 0 { rank -= 1; }
                file = 0;
            } else if let Some(d) = ch.to_digit(10) {
                file += d as usize;
            } else {
                let piece = match ch {
                    'P' => WP, 'N' => WN, 'B' => WB, 'R' => WR, 'Q' => WQ, 'K' => WK,
                    'p' => BP, 'n' => BN, 'b' => BB, 'r' => BR, 'q' => BQ, 'k' => BK,
                    _ => continue,
                };
                if file < 8 {
                    b.put_piece(piece, rank * 8 + file);
                    file += 1;
                }
            }
        }

        if parts.get(1) == Some(&"b") {
            b.side = Color::Black;
        }
        if let Some(&c_str) = parts.get(2) {
            if c_str.contains('K') { b.castling |= 1; }
            if c_str.contains('Q') { b.castling |= 2; }
            if c_str.contains('k') { b.castling |= 4; }
            if c_str.contains('q') { b.castling |= 8; }
        }
        if let Some(&ep) = parts.get(3) {
            if ep != "-" && ep.len() == 2 {
                let bytes = ep.as_bytes();
                let f = bytes[0].saturating_sub(b'a');
                let r = bytes[1].saturating_sub(b'1');
                if f < 8 && r < 8 {
                    b.ep_sq = r * 8 + f;
                }
            }
        }
        if let Some(&hm) = parts.get(4) {
            b.halfmove = hm.parse().unwrap_or(0);
        }
        b.hash = b.compute_hash();
        b
    }

    pub fn startpos() -> Self {
        Self::from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1")
    }

    pub fn to_fen(&self) -> String {
        let mut fen = String::with_capacity(80);
        const CHARS: [char; 12] = ['P', 'N', 'B', 'R', 'Q', 'K', 'p', 'n', 'b', 'r', 'q', 'k'];
        for r in (0..8).rev() {
            let mut empty = 0;
            for f in 0..8 {
                let p = self.mailbox[r * 8 + f];
                if p == EMPTY {
                    empty += 1;
                } else {
                    if empty > 0 {
                        fen.push(char::from_digit(empty, 10).unwrap());
                        empty = 0;
                    }
                    fen.push(CHARS[p as usize]);
                }
            }
            if empty > 0 {
                fen.push(char::from_digit(empty, 10).unwrap());
            }
            if r > 0 {
                fen.push('/');
            }
        }
        fen.push(' ');
        fen.push(if self.side == Color::White { 'w' } else { 'b' });
        fen.push(' ');
        if self.castling == 0 {
            fen.push('-');
        } else {
            if (self.castling & 1) != 0 { fen.push('K'); }
            if (self.castling & 2) != 0 { fen.push('Q'); }
            if (self.castling & 4) != 0 { fen.push('k'); }
            if (self.castling & 8) != 0 { fen.push('q'); }
        }
        fen.push(' ');
        if self.ep_sq < 64 {
            fen.push(((self.ep_sq % 8) + b'a') as char);
            fen.push(((self.ep_sq / 8) + b'1') as char);
        } else {
            fen.push('-');
        }
        fen.push_str(&format!(" {} 1", self.halfmove));
        fen
    }

    #[inline(always)]
    pub fn piece_count(&self) -> usize {
        self.occ[2].count_ones() as usize
    }

    #[inline(always)]
    fn put_piece(&mut self, piece: usize, sq: usize) {
        let mask = 1u64 << sq;
        self.bb[piece] |= mask;
        self.occ[piece / 6] |= mask;
        self.occ[2] |= mask;
        self.mailbox[sq] = piece as u8;
    }

    #[inline(always)]
    fn remove_piece(&mut self, piece: usize, sq: usize) {
        let mask = !(1u64 << sq);
        self.bb[piece] &= mask;
        self.occ[piece / 6] &= mask;
        self.occ[2] &= mask;
        self.mailbox[sq] = EMPTY;
    }

    fn compute_hash(&self) -> u64 {
        let t = tables();
        let mut h = 0u64;
        for sq in 0..64 {
            let p = self.mailbox[sq];
            if p != EMPTY {
                h ^= t.zobrist_piece[p as usize][sq];
            }
        }
        if self.side == Color::Black {
            h ^= t.zobrist_side;
        }
        h ^= t.zobrist_castle[self.castling as usize];
        if self.ep_sq < 64 {
            h ^= t.zobrist_ep[(self.ep_sq % 8) as usize];
        }
        h
    }

    #[inline(always)]
    pub fn is_square_attacked(&self, sq: usize, by: Color) -> bool {
        let t = tables();
        let base = (by as usize) * 6;
        if (t.pawn_atk[by.opp() as usize][sq] & self.bb[base]) != 0 { return true; }
        if (t.knight[sq] & self.bb[base + 1]) != 0 { return true; }
        if (t.king[sq] & self.bb[base + 5]) != 0 { return true; }
        let occ = self.occ[2];
        if (bishop_attacks_fast(sq, occ) & (self.bb[base + 2] | self.bb[base + 4])) != 0 { return true; }
        if (rook_attacks_fast(sq, occ) & (self.bb[base + 3] | self.bb[base + 4])) != 0 { return true; }
        false
    }

    #[inline(always)]
    pub fn in_check(&self, color: Color) -> bool {
        let kbb = self.bb[(color as usize) * 6 + 5];
        if kbb == 0 { return true; }
        self.is_square_attacked(kbb.trailing_zeros() as usize, color.opp())
    }

    #[inline(always)]
    pub fn has_non_pawn_material(&self, color: Color) -> bool {
        let b = (color as usize) * 6;
        (self.bb[b + 1] | self.bb[b + 2] | self.bb[b + 3] | self.bb[b + 4]) != 0
    }

    pub fn make_null_move(&self) -> Self {
        let t = tables();
        let mut next = *self;
        if next.ep_sq < 64 {
            next.hash ^= t.zobrist_ep[(next.ep_sq % 8) as usize];
            next.ep_sq = 64;
        }
        next.side = next.side.opp();
        next.hash ^= t.zobrist_side;
        next
    }

    pub fn make_move(&self, mv: Move) -> Option<Self> {
        self.make_move_nnue(mv, None, None)
    }

    pub fn make_move_nnue(
        &self,
        mv: Move,
        net: Option<&NnueNetwork>,
        mut acc: Option<&mut Accumulator>,
    ) -> Option<Self> {
        let t = tables();
        let mut next = *self;
        let from = mv.from();
        let to = mv.to();
        let flag = mv.flag();
        let us = self.side;
        let piece = self.mailbox[from] as usize;
        if piece >= 12 {
            return None;
        }
        let captured = self.mailbox[to];

        if next.ep_sq < 64 {
            next.hash ^= t.zobrist_ep[(next.ep_sq % 8) as usize];
            next.ep_sq = 64;
        }
        next.hash ^= t.zobrist_castle[next.castling as usize];

        next.remove_piece(piece, from);
        next.hash ^= t.zobrist_piece[piece][from];

        let mut ep_cap_info: Option<(usize, usize)> = None;
        if flag == FLAG_EP {
            let cap_sq = if us == Color::White { to - 8 } else { to + 8 };
            let cap_p = if us == Color::White { BP } else { WP };
            next.remove_piece(cap_p, cap_sq);
            next.hash ^= t.zobrist_piece[cap_p][cap_sq];
            ep_cap_info = Some((cap_p, cap_sq));
        } else if captured != EMPTY {
            next.remove_piece(captured as usize, to);
            next.hash ^= t.zobrist_piece[captured as usize][to];
        }

        let placed = if mv.is_promo() {
            let base = (us as usize) * 6;
            base + 1 + (flag & 3) as usize
        } else {
            piece
        };
        next.put_piece(placed, to);
        next.hash ^= t.zobrist_piece[placed][to];

        let mut castle_rook: Option<(usize, usize, usize)> = None;
        if flag == FLAG_DOUBLE_PAWN {
            next.ep_sq = ((from + to) / 2) as u8;
            next.hash ^= t.zobrist_ep[(next.ep_sq % 8) as usize];
        } else if flag == FLAG_KING_CASTLE {
            let (rf, rt, rook) = if us == Color::White { (7, 5, WR) } else { (63, 61, BR) };
            next.remove_piece(rook, rf);
            next.put_piece(rook, rt);
            next.hash ^= t.zobrist_piece[rook][rf] ^ t.zobrist_piece[rook][rt];
            castle_rook = Some((rook, rf, rt));
        } else if flag == FLAG_QUEEN_CASTLE {
            let (rf, rt, rook) = if us == Color::White { (0, 3, WR) } else { (56, 59, BR) };
            next.remove_piece(rook, rf);
            next.put_piece(rook, rt);
            next.hash ^= t.zobrist_piece[rook][rf] ^ t.zobrist_piece[rook][rt];
            castle_rook = Some((rook, rf, rt));
        }

        next.castling &= t.castle_mask[from] & t.castle_mask[to];
        next.hash ^= t.zobrist_castle[next.castling as usize];
        next.halfmove = if piece % 6 == 0 || mv.is_capture() {
            0
        } else {
            next.halfmove.saturating_add(1)
        };

        next.side = us.opp();
        next.hash ^= t.zobrist_side;

        if next.in_check(us) {
            return None;
        }

        // Incremental NNUE Accumulator Update (only performed for legal moves!)
        if let (Some(n), Some(a)) = (net, acc.as_deref_mut()) {
            if let Some((cap_p, cap_sq)) = ep_cap_info {
                a.sub_piece(n, cap_p, cap_sq);
            } else if captured != EMPTY {
                a.sub_piece(n, captured as usize, to);
            }

            if mv.is_promo() {
                a.sub_piece(n, piece, from);
                a.add_piece(n, placed, to);
            } else {
                a.move_piece(n, piece, from, to);
            }

            if let Some((rook, rf, rt)) = castle_rook {
                a.move_piece(n, rook, rf, rt);
            }
        }

        Some(next)
    }

    pub fn generate_pseudo_moves(&self, captures_only: bool) -> Vec<Move> {
        let mut moves = Vec::with_capacity(if captures_only { 24 } else { 64 });
        let t = tables();
        let us = self.side;
        let them = us.opp();
        let base = (us as usize) * 6;
        let own_occ = self.occ[us as usize];
        let enemy_occ = self.occ[them as usize];
        let all_occ = self.occ[2];

        // 1. Pawns
        let mut pawns = self.bb[base];
        while pawns != 0 {
            let from = pawns.trailing_zeros() as usize;
            pawns &= pawns - 1;
            let rank = from / 8;

            if us == Color::White {
                let to = from + 8;
                if !captures_only && (all_occ & (1u64 << to)) == 0 {
                    if rank == 6 {
                        for f in [FLAG_PROMO_Q, FLAG_PROMO_R, FLAG_PROMO_B, FLAG_PROMO_N] {
                            moves.push(Move::new(from, to, f));
                        }
                    } else {
                        moves.push(Move::new(from, to, FLAG_QUIET));
                        if rank == 1 && (all_occ & (1u64 << (from + 16))) == 0 {
                            moves.push(Move::new(from, from + 16, FLAG_DOUBLE_PAWN));
                        }
                    }
                } else if captures_only && rank == 6 && (all_occ & (1u64 << to)) == 0 {
                    moves.push(Move::new(from, to, FLAG_PROMO_Q));
                }

                let mut atk = t.pawn_atk[0][from] & enemy_occ;
                while atk != 0 {
                    let cap_to = atk.trailing_zeros() as usize;
                    atk &= atk - 1;
                    if rank == 6 {
                        for f in [FLAG_PROMO_Q, FLAG_PROMO_R, FLAG_PROMO_B, FLAG_PROMO_N] {
                            moves.push(Move::new(from, cap_to, f | FLAG_CAPTURE));
                        }
                    } else {
                        moves.push(Move::new(from, cap_to, FLAG_CAPTURE));
                    }
                }
                if self.ep_sq < 64 && (t.pawn_atk[0][from] & (1u64 << self.ep_sq)) != 0 {
                    moves.push(Move::new(from, self.ep_sq as usize, FLAG_EP));
                }
            } else {
                let to = from - 8;
                if !captures_only && (all_occ & (1u64 << to)) == 0 {
                    if rank == 1 {
                        for f in [FLAG_PROMO_Q, FLAG_PROMO_R, FLAG_PROMO_B, FLAG_PROMO_N] {
                            moves.push(Move::new(from, to, f));
                        }
                    } else {
                        moves.push(Move::new(from, to, FLAG_QUIET));
                        if rank == 6 && (all_occ & (1u64 << (from - 16))) == 0 {
                            moves.push(Move::new(from, from - 16, FLAG_DOUBLE_PAWN));
                        }
                    }
                } else if captures_only && rank == 1 && (all_occ & (1u64 << to)) == 0 {
                    moves.push(Move::new(from, to, FLAG_PROMO_Q));
                }

                let mut atk = t.pawn_atk[1][from] & enemy_occ;
                while atk != 0 {
                    let cap_to = atk.trailing_zeros() as usize;
                    atk &= atk - 1;
                    if rank == 1 {
                        for f in [FLAG_PROMO_Q, FLAG_PROMO_R, FLAG_PROMO_B, FLAG_PROMO_N] {
                            moves.push(Move::new(from, cap_to, f | FLAG_CAPTURE));
                        }
                    } else {
                        moves.push(Move::new(from, cap_to, FLAG_CAPTURE));
                    }
                }
                if self.ep_sq < 64 && (t.pawn_atk[1][from] & (1u64 << self.ep_sq)) != 0 {
                    moves.push(Move::new(from, self.ep_sq as usize, FLAG_EP));
                }
            }
        }

        // 2. Knights, Bishops, Rooks, Queens, King (PEXT / Fancy Magic)
        let target_mask = if captures_only { enemy_occ } else { !own_occ };

        let mut push_targets = |from: usize, mut bb: u64| {
            while bb != 0 {
                let to = bb.trailing_zeros() as usize;
                bb &= bb - 1;
                let flag = if (enemy_occ & (1u64 << to)) != 0 { FLAG_CAPTURE } else { FLAG_QUIET };
                moves.push(Move::new(from, to, flag));
            }
        };

        for p_off in 1..=5 {
            let mut pieces = self.bb[base + p_off];
            while pieces != 0 {
                let from = pieces.trailing_zeros() as usize;
                pieces &= pieces - 1;
                let atk = match p_off {
                    1 => t.knight[from],
                    2 => bishop_attacks_fast(from, all_occ),
                    3 => rook_attacks_fast(from, all_occ),
                    4 => bishop_attacks_fast(from, all_occ) | rook_attacks_fast(from, all_occ),
                    _ => t.king[from],
                };
                push_targets(from, atk & target_mask);
            }
        }

        // 3. Castling
        if !captures_only {
            if us == Color::White {
                if (self.castling & 1) != 0 && (all_occ & 0x60) == 0
                    && !self.is_square_attacked(4, Color::Black)
                    && !self.is_square_attacked(5, Color::Black)
                    && !self.is_square_attacked(6, Color::Black)
                {
                    moves.push(Move::new(4, 6, FLAG_KING_CASTLE));
                }
                if (self.castling & 2) != 0 && (all_occ & 0x0E) == 0
                    && !self.is_square_attacked(4, Color::Black)
                    && !self.is_square_attacked(3, Color::Black)
                    && !self.is_square_attacked(2, Color::Black)
                {
                    moves.push(Move::new(4, 2, FLAG_QUEEN_CASTLE));
                }
            } else {
                if (self.castling & 4) != 0 && (all_occ & (0x60u64 << 56)) == 0
                    && !self.is_square_attacked(60, Color::White)
                    && !self.is_square_attacked(61, Color::White)
                    && !self.is_square_attacked(62, Color::White)
                {
                    moves.push(Move::new(60, 62, FLAG_KING_CASTLE));
                }
                if (self.castling & 8) != 0 && (all_occ & (0x0Eu64 << 56)) == 0
                    && !self.is_square_attacked(60, Color::White)
                    && !self.is_square_attacked(59, Color::White)
                    && !self.is_square_attacked(58, Color::White)
                {
                    moves.push(Move::new(60, 58, FLAG_QUEEN_CASTLE));
                }
            }
        }
        moves
    }
}

// ============================================================================
// FALLBACK BLACK-TUNED TAPERED EVALUATION (Used when no NNUE .bin is loaded)
// ============================================================================
const MG_VAL: [i32; 6] = [82, 337, 365, 477, 1025, 0];
const EG_VAL: [i32; 6] = [94, 281, 297, 512, 936, 0];
const PHASE_WEIGHT: [i32; 6] = [0, 1, 1, 2, 4, 0];

#[rustfmt::skip]
const PST_PAWN_MG: [i32; 64] = [
      0,   0,   0,   0,   0,   0,   0,   0,
     98, 134,  61,  95,  68, 126,  34, -11,
     -6,   7,  26,  31,  65,  56,  25, -20,
    -14,  13,   6,  21,  23,  12,  17, -23,
    -27,  -2,  -5,  12,  17,   6,  10, -25,
    -26,  -4,  -4, -10,   3,   3,  33, -12,
    -35,  -1, -20, -23, -15,  24,  38, -22,
      0,   0,   0,   0,   0,   0,   0,   0,
];

#[rustfmt::skip]
const PST_KNIGHT_MG: [i32; 64] = [
   -167, -89, -34, -49,  61, -97, -15,-107,
    -73, -41,  72,  36,  23,  62,   7, -17,
    -47,  60,  37,  65,  84, 129,  73,  44,
     -9,  17,  19,  53,  37,  69,  18,  22,
    -13,   4,  16,  13,  28,  19,  21,  -8,
    -23,  -9,  12,  10,  19,  17,  25, -16,
    -29, -53, -12,  -3,  -1,  18, -14, -19,
   -105, -21, -58, -33, -17, -28, -19, -23,
];

#[rustfmt::skip]
const PST_BISHOP_MG: [i32; 64] = [
    -29,   4, -82, -37, -25, -42,   7,  -8,
    -26,  16, -18, -13,  30,  59,  18, -47,
    -16,  37,  43,  40,  35,  50,  37,  -2,
     -4,   5,  19,  50,  37,  37,   7,  -2,
     -6,  13,  13,  26,  34,  12,  10,   4,
      0,  15,  15,  15,  14,  27,  18,  10,
      4,  15,  16,   0,   7,  21,  33,   1,
    -33,  -3, -14, -21, -13, -12, -39, -21,
];

#[rustfmt::skip]
const PST_ROOK_MG: [i32; 64] = [
     32,  42,  32,  51,  63,   9,  31,  43,
     27,  32,  58,  62,  80,  67,  26,  44,
     -5,  19,  26,  36,  17,  45,  61,  16,
    -24, -11,   7,  26,  24,  35,  -8, -20,
    -36, -26, -12,  -1,   9,  -7,   6, -23,
    -45, -25, -16, -17,   3,   0,  -5, -33,
    -44, -16, -20,  -9,  -1,  11,  -6, -71,
    -19, -13,   1,  17,  16,   7, -37, -26,
];

#[rustfmt::skip]
const PST_QUEEN_MG: [i32; 64] = [
    -28,   0,  29,  12,  59,  44,  43,  45,
    -24, -39,  -5,   1, -16,  57,  28,  54,
    -13, -17,   7,   8,  29,  56,  47,  57,
    -27, -27, -16, -16,  -1,  17,  -2,   1,
     -9, -26,  -9, -10,  -2,  -4,   3,  -3,
    -14,   2, -11,  -2,  -5,   2,  14,   5,
    -35,  -8,  11,   2,   8,  15,  -3,   1,
     -1, -18,  -9,  10, -15, -25, -31, -50,
];

#[rustfmt::skip]
const PST_KING_MG: [i32; 64] = [
    -65,  23,  16, -15, -56, -34,   2,  13,
     29,  -1, -20,  -7,  -8,  -4, -38, -29,
     -9,  24,   2, -16, -20,   6,  22, -22,
    -17, -20, -12, -27, -30, -25, -14, -36,
    -49,  -1, -27, -39, -46, -44, -33, -51,
    -14, -14, -22, -46, -44, -30, -15, -27,
      1,   7,  -8, -64, -43, -16,   9,   8,
    -15,  36,  12, -54,   8, -28,  24,  14,
];

#[rustfmt::skip]
const PST_KING_EG: [i32; 64] = [
    -74, -35, -18, -18, -11,  15,   4, -17,
    -12,  17,  14,  17,  17,  38,  23,  11,
     10,  17,  23,  15,  20,  45,  44,  13,
     -8,  22,  24,  27,  26,  33,  26,   3,
    -18,  -4,  21,  24,  27,  23,   9, -11,
    -19,  -3,  11,  21,  23,  16,   7,  -9,
    -27, -11,   4,  13,  14,   4,  -5, -17,
    -53, -34, -21, -11, -28, -14, -24, -43,
];

pub fn evaluate_classical(board: &Board) -> i32 {
    let mut mg = [0i32; 2];
    let mut eg = [0i32; 2];
    let mut phase = 0i32;

    for sq in 0..64 {
        let p = board.mailbox[sq];
        if p == EMPTY { continue; }
        let color = (p / 6) as usize;
        let pt = (p % 6) as usize;
        let pst_idx = if color == 0 { sq ^ 56 } else { sq };

        mg[color] += MG_VAL[pt];
        eg[color] += EG_VAL[pt];
        phase += PHASE_WEIGHT[pt];

        let pst_mg = match pt {
            0 => PST_PAWN_MG[pst_idx],
            1 => PST_KNIGHT_MG[pst_idx],
            2 => PST_BISHOP_MG[pst_idx],
            3 => PST_ROOK_MG[pst_idx],
            4 => PST_QUEEN_MG[pst_idx],
            _ => PST_KING_MG[pst_idx],
        };
        let pst_eg = if pt == 5 { PST_KING_EG[pst_idx] } else { pst_mg / 2 };

        mg[color] += pst_mg;
        eg[color] += pst_eg;
    }

    if board.bb[WB].count_ones() >= 2 { mg[0] += 30; eg[0] += 45; }
    if board.bb[BB].count_ones() >= 2 { mg[1] += 35; eg[1] += 50; }

    let black_counterplay_sq: u64 = (1u64 << 34) | (1u64 << 35) | (1u64 << 33);
    mg[1] += (board.bb[BP] & black_counterplay_sq).count_ones() as i32 * 14;

    if (board.bb[BK] & ((1u64 << 62) | (1u64 << 63))) != 0 {
        let shield = (1u64 << 53) | (1u64 << 54) | (1u64 << 55);
        mg[1] += (board.bb[BP] & shield).count_ones() as i32 * 12;
    }

    for file in 0..8 {
        let file_mask = 0x0101_0101_0101_0101u64 << file;
        let wp_on_file = (board.bb[WP] & file_mask) != 0;
        let bp_on_file = (board.bb[BP] & file_mask) != 0;
        if (board.bb[WR] & file_mask) != 0 && !wp_on_file {
            mg[0] += if !bp_on_file { 22 } else { 10 };
        }
        if (board.bb[BR] & file_mask) != 0 && !bp_on_file {
            mg[1] += if !wp_on_file { 26 } else { 14 };
        }
    }

    let mg_phase = phase.min(24);
    let eg_phase = 24 - mg_phase;
    let white_score = ((mg[0] - mg[1]) * mg_phase + (eg[0] - eg[1]) * eg_phase) / 24;

    if board.side == Color::White { white_score } else { -white_score }
}
