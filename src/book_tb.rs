use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

pub const TB_WIN_SCORE: i32 = 20_000;

/// External text opening book (format per line: `e2e4 c7c5 g1f3 => d7d6`)
/// combined with built-in Grandmaster Black Repertoire.
pub struct BlackBook {
    custom_lines: HashMap<String, String>,
}

impl BlackBook {
    pub fn new() -> Self {
        Self {
            custom_lines: HashMap::new(),
        }
    }

    pub fn load_file<P: AsRef<Path>>(&mut self, path: P) -> io::Result<usize> {
        let file = File::open(path)?;
        let reader = BufReader::new(file);
        self.custom_lines.clear();
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((hist, reply)) = trimmed.split_once("=>") {
                let k = hist.split_whitespace().collect::<Vec<_>>().join(" ");
                let v = reply.trim().to_string();
                if !k.is_empty() && !v.is_empty() {
                    self.custom_lines.insert(k, v);
                }
            }
        }
        Ok(self.custom_lines.len())
    }

    pub fn probe_black(&self, history: &[String]) -> Option<String> {
        let key = history.join(" ");
        if let Some(mv) = self.custom_lines.get(&key) {
            return Some(mv.clone());
        }
        builtin_black_gm_book(&key).map(|s| s.to_string())
    }
}

fn builtin_black_gm_book(key: &str) -> Option<&'static str> {
    match key {
        // Sicilian Najdorf / Classical Complex vs 1. e4
        "e2e4" => Some("c7c5"),
        "e2e4 c7c5 g1f3" => Some("d7d6"),
        "e2e4 c7c5 g1f3 d7d6 d2d4" => Some("c5d4"),
        "e2e4 c7c5 g1f3 d7d6 d2d4 c5d4 f3d4" => Some("g8f6"),
        "e2e4 c7c5 g1f3 d7d6 d2d4 c5d4 f3d4 g8f6 b1c3" => Some("a7a6"),
        "e2e4 c7c5 g1f3 d7d6 d2d4 c5d4 f3d4 g8f6 b1c3 a7a6 f1e3" => Some("e7e5"),
        "e2e4 c7c5 g1f3 d7d6 d2d4 c5d4 f3d4 g8f6 b1c3 a7a6 c1g5" => Some("e7e6"),
        "e2e4 c7c5 g1f3 d7d6 d2d4 c5d4 f3d4 g8f6 b1c3 a7a6 f1e2" => Some("e7e5"),
        "e2e4 c7c5 b1c3" => Some("b8c6"),
        "e2e4 c7c5 c2c3" => Some("g8f6"),
        "e2e4 c7c5 f2f4" => Some("d7d5"),

        // Nimzo-Indian / QGD / Ragozin Complex vs 1. d4
        "d2d4" => Some("g8f6"),
        "d2d4 g8f6 c2c4" => Some("e7e6"),
        "d2d4 g8f6 c2c4 e7e6 b1c3" => Some("f8b4"),
        "d2d4 g8f6 c2c4 e7e6 b1c3 f8b4 e2e3" => Some("e8g8"),
        "d2d4 g8f6 c2c4 e7e6 b1c3 f8b4 d1c2" => Some("e8g8"),
        "d2d4 g8f6 c2c4 e7e6 g1f3" => Some("d7d5"),
        "d2d4 g8f6 c1f4" => Some("d7d5"),
        "d2d4 g8f6 g1f3" => Some("d7d5"),

        // English 1. c4 -> Reversed Sicilian
        "c2c4" => Some("e7e5"),
        "c2c4 e7e5 b1c3" => Some("g8f6"),
        "c2c4 e7e5 g2g3" => Some("g8f6"),

        // Reti 1. Nf3
        "g1f3" => Some("d7d5"),
        "g1f3 d7d5 d2d4" => Some("g8f6"),
        "g1f3 d7d5 g2g3" => Some("g8f6"),
        _ => None,
    }
}

// ============================================================================
// OPTIONAL SYZYGY 7-MAN TABLEBASE PROBER (enable with `--features syzygy`)
// ============================================================================
#[cfg(feature = "syzygy")]
pub struct SyzygyProber {
    tb: shakmaty_syzygy::Tablebase<shakmaty::Chess>,
    max_pieces: usize,
}

#[cfg(feature = "syzygy")]
impl SyzygyProber {
    pub fn load_directory<P: AsRef<Path>>(path: P) -> Result<Self, Box<dyn std::error::Error>> {
        let mut tb = shakmaty_syzygy::Tablebase::new();
        tb.add_directory(path)?;
        let max_pieces = tb.max_pieces();
        Ok(Self { tb, max_pieces })
    }

    pub fn probe_root_black(&self, fen_str: &str, piece_count: usize) -> Option<String> {
        use shakmaty::{fen::Fen, CastlingMode, Chess, Color, Position};
        if piece_count > self.max_pieces || self.max_pieces == 0 {
            return None;
        }
        let fen: Fen = fen_str.parse().ok()?;
        let pos: Chess = fen.into_position(CastlingMode::Standard).ok()?;
        if pos.turn() != Color::Black {
            return None;
        }
        if let Ok(Some((best_mv, dtz))) = self.tb.best_move(&pos) {
            let uci = best_mv.to_uci(CastlingMode::Standard).to_string();
            println!("info string [SYZYGY DTZ] Perfect Black move: {} (DTZ {:?})", uci, dtz);
            return Some(uci);
        }
        None
    }

    pub fn probe_search_wdl(
        &self,
        fen_str: &str,
        piece_count: usize,
        castling: u8,
        halfmove: u8,
        ply: i32,
        black_contempt: i32,
        is_black_turn: bool,
    ) -> Option<i32> {
        use shakmaty::{fen::Fen, CastlingMode, Chess};
        use shakmaty_syzygy::Wdl;
        if piece_count > self.max_pieces || castling != 0 || halfmove != 0 || self.max_pieces == 0 {
            return None;
        }
        let fen: Fen = fen_str.parse().ok()?;
        let pos: Chess = fen.into_position(CastlingMode::Standard).ok()?;
        let wdl = self.tb.probe_wdl_after_zeroing(&pos).ok()?;
        let score = match wdl {
            Wdl::Win => TB_WIN_SCORE - ply,
            Wdl::Loss => -TB_WIN_SCORE + ply,
            Wdl::Draw | Wdl::CursedWin | Wdl::BlessedLoss => {
                if is_black_turn { black_contempt } else { -black_contempt }
            }
        };
        Some(score)
    }
}

#[cfg(not(feature = "syzygy"))]
pub struct SyzygyProber;

#[cfg(not(feature = "syzygy"))]
impl SyzygyProber {
    pub fn load_directory<P: AsRef<Path>>(_path: P) -> Result<Self, String> {
        Err("Binary compiled without `--features syzygy`".to_string())
    }

    pub fn probe_root_black(&self, _fen_str: &str, _piece_count: usize) -> Option<String> {
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub fn probe_search_wdl(
        &self,
        _fen_str: &str,
        _piece_count: usize,
        _castling: u8,
        _halfmove: u8,
        _ply: i32,
        _black_contempt: i32,
        _is_black_turn: bool,
    ) -> Option<i32> {
        None
    }
}
