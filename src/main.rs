mod board;
mod book_tb;
mod nnue;
mod pext;
mod search;
mod smp;

use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use board::{tables, Board, Color, Move};
use book_tb::{BlackBook, SyzygyProber};
use nnue::NnueNetwork;
use search::Worker;
use smp::{run_black_lazy_smp, LockFreeTT};

fn apply_uci_move(board: &Board, uci: &str) -> Option<Board> {
    for mv in board.generate_pseudo_moves(false) {
        if mv.to_uci() == uci {
            if let Some(next) = board.make_move(mv) {
                return Some(next);
            }
        }
    }
    None
}

fn default_threads() -> usize {
    thread::available_parallelism()
        .map(|n| n.get().clamp(1, 16))
        .unwrap_or(4)
}

fn main() {
    let _ = tables();
    pext::init();

    let mut num_threads = default_threads();
    let mut tt = Arc::new(LockFreeTT::new_mb(64));
    let mut nnue: Option<Arc<NnueNetwork>> = None;
    let mut book = Arc::new(BlackBook::new());
    let mut syzygy: Option<Arc<SyzygyProber>> = None;

    let stop_flag = Arc::new(AtomicBool::new(false));
    let mut search_handle: Option<JoinHandle<()>> = None;

    let mut board = Board::startpos();
    let mut move_history: Vec<String> = Vec::new();
    let mut game_hashes: Vec<u64> = vec![board.hash];

    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line in stdin.lock().lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();

        match tokens[0] {
            "uci" => {
                println!("id name ObsidianBlack 2.0 (Black-Only Specialist)");
                println!("id author Rust Chess Architecture");
                println!("option name Threads type spin default {} min 1 max 128", num_threads);
                println!("option name Hash type spin default 64 min 1 max 4096");
                println!("option name EvalFile type string default <empty>");
                println!("option name BookPath type string default <empty>");
                println!("option name SyzygyPath type string default <empty>");
                println!("option name BlackOnly type check default true");
                println!("uciok");
            }
            "isready" => {
                println!("readyok");
            }
            "setoption" => {
                // Parse: setoption name <Name> value <Value...>
                if let Some(name_pos) = tokens.iter().position(|&t| t.eq_ignore_ascii_case("name")) {
                    let val_pos = tokens.iter().position(|&t| t.eq_ignore_ascii_case("value"));
                    let name = match val_pos {
                        Some(vp) if vp > name_pos + 1 => tokens[name_pos + 1..vp].join(" "),
                        None if name_pos + 1 < tokens.len() => tokens[name_pos + 1..].join(" "),
                        _ => String::new(),
                    };
                    let val = match val_pos {
                        Some(vp) if vp + 1 < tokens.len() => tokens[vp + 1..].join(" "),
                        _ => String::new(),
                    };

                    match name.to_ascii_lowercase().as_str() {
                        "threads" => {
                            if let Ok(n) = val.parse::<usize>() {
                                num_threads = n.clamp(1, 128);
                                println!("info string Threads set to {}", num_threads);
                            }
                        }
                        "hash" => {
                            if let Ok(mb) = val.parse::<usize>() {
                                stop_flag.store(true, Ordering::SeqCst);
                                if let Some(h) = search_handle.take() {
                                    let _ = h.join();
                                }
                                tt = Arc::new(LockFreeTT::new_mb(mb.clamp(1, 4096)));
                                println!("info string Hash set to {} MB", mb.clamp(1, 4096));
                            }
                        }
                        "evalfile" => {
                            if val.is_empty() || val == "<empty>" {
                                nnue = None;
                                println!("info string EvalFile cleared (using built-in Black Tapered Eval)");
                            } else {
                                match NnueNetwork::load_from_file(&val) {
                                    Ok(net) => {
                                        nnue = Some(Arc::new(net));
                                        println!("info string Loaded Black NNUE network: {}", val);
                                    }
                                    Err(e) => {
                                        println!("info string Failed to load EvalFile '{}': {}", val, e);
                                    }
                                }
                            }
                        }
                        "bookpath" => {
                            if !val.is_empty() && val != "<empty>" {
                                let mut new_book = BlackBook::new();
                                match new_book.load_file(&val) {
                                    Ok(cnt) => {
                                        book = Arc::new(new_book);
                                        println!("info string Loaded {} custom Black book lines from {}", cnt, val);
                                    }
                                    Err(e) => {
                                        println!("info string Failed to load BookPath '{}': {}", val, e);
                                    }
                                }
                            }
                        }
                        "syzygypath" => {
                            if !val.is_empty() && val != "<empty>" {
                                match SyzygyProber::load_directory(&val) {
                                    Ok(tb) => {
                                        syzygy = Some(Arc::new(tb));
                                        println!("info string Loaded Syzygy tablebases from {}", val);
                                    }
                                    Err(e) => {
                                        println!("info string SyzygyPath note: {}", e);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            "ucinewgame" => {
                stop_flag.store(true, Ordering::SeqCst);
                if let Some(h) = search_handle.take() {
                    let _ = h.join();
                }
                tt.clear();
                board = Board::startpos();
                move_history.clear();
                game_hashes.clear();
                game_hashes.push(board.hash);
            }
            "position" => {
                move_history.clear();
                game_hashes.clear();
                let mut idx = 1;
                if tokens.get(idx) == Some(&"startpos") {
                    board = Board::startpos();
                    idx += 1;
                } else if tokens.get(idx) == Some(&"fen") {
                    idx += 1;
                    let mut fen_parts = Vec::new();
                    while idx < tokens.len() && tokens[idx] != "moves" {
                        fen_parts.push(tokens[idx]);
                        idx += 1;
                    }
                    board = Board::from_fen(&fen_parts.join(" "));
                }
                game_hashes.push(board.hash);

                if tokens.get(idx) == Some(&"moves") {
                    idx += 1;
                    while idx < tokens.len() {
                        if let Some(next) = apply_uci_move(&board, tokens[idx]) {
                            board = next;
                            move_history.push(tokens[idx].to_string());
                            game_hashes.push(board.hash);
                        }
                        idx += 1;
                    }
                }
            }
            "stop" => {
                stop_flag.store(true, Ordering::SeqCst);
                if let Some(h) = search_handle.take() {
                    let _ = h.join();
                }
            }
            "go" => {
                // Stop any ongoing search first
                stop_flag.store(true, Ordering::SeqCst);
                if let Some(h) = search_handle.take() {
                    let _ = h.join();
                }

                // STRICT BLACK-ONLY ENFORCEMENT
                if board.side != Color::Black {
                    println!("info string [REJECTED] ObsidianBlack plays strictly as BLACK only. Current turn is WHITE.");
                    println!("bestmove 0000");
                    let _ = stdout.flush();
                    continue;
                }

                let mut max_depth = 32i32;
                let mut movetime: Option<u64> = None;
                let mut btime: Option<u64> = None;
                let mut binc: u64 = 0;
                let mut infinite = false;

                let mut i = 1;
                while i < tokens.len() {
                    match tokens[i] {
                        "depth" if i + 1 < tokens.len() => {
                            max_depth = tokens[i + 1].parse().unwrap_or(16).clamp(1, 60);
                            movetime = Some(3_600_000);
                            i += 2;
                        }
                        "movetime" if i + 1 < tokens.len() => {
                            movetime = Some(tokens[i + 1].parse().unwrap_or(2_000).max(20));
                            i += 2;
                        }
                        "btime" if i + 1 < tokens.len() => {
                            btime = tokens[i + 1].parse().ok();
                            i += 2;
                        }
                        "binc" if i + 1 < tokens.len() => {
                            binc = tokens[i + 1].parse().unwrap_or(0);
                            i += 2;
                        }
                        "infinite" => {
                            infinite = true;
                            i += 1;
                        }
                        _ => i += 1,
                    }
                }

                let alloc_ms = if infinite {
                    3_600_000
                } else if let Some(mt) = movetime {
                    mt
                } else if let Some(bt) = btime {
                    let budget = (bt / 25) + (binc * 3 / 4);
                    budget.clamp(50, bt.saturating_sub(50).max(50))
                } else {
                    2_000
                };

                // Clone state into background search coordinator thread so `stop` remains responsive
                let tt_c = Arc::clone(&tt);
                let stop_c = Arc::clone(&stop_flag);
                let nnue_c = nnue.clone();
                let book_c = Arc::clone(&book);
                let syzygy_c = syzygy.clone();
                let board_c = board;
                let hist_c = move_history.clone();
                let hashes_c = game_hashes.clone();
                let threads_c = num_threads;

                search_handle = Some(thread::spawn(move || {
                    // 1. Check Black Opening Book (skip during infinite analysis)
                    if !infinite {
                        if let Some(book_mv) = book_c.probe_black(&hist_c) {
                            println!("info string [BLACK GM BOOK] {}", book_mv);
                            println!("bestmove {}", book_mv);
                            let _ = io::stdout().flush();
                            return;
                        }
                    }

                    // 2. Check Syzygy Root DTZ (if enabled and loaded)
                    if let Some(ref tb) = syzygy_c {
                        if let Some(tb_mv) = tb.probe_root_black(&board_c.to_fen(), board_c.piece_count()) {
                            println!("bestmove {}", tb_mv);
                            let _ = io::stdout().flush();
                            return;
                        }
                    }

                    // 3. Multi-Threaded Lazy SMP Search
                    let best = run_black_lazy_smp(&tt_c, &stop_c, threads_c, alloc_ms, |tid, tt_ref, stop_ref, nodes_ref, deadline| {
                        let mut worker = Worker::new(
                            tid,
                            tt_ref,
                            stop_ref,
                            nodes_ref,
                            nnue_c.as_deref(),
                            syzygy_c.as_deref(),
                            &hashes_c,
                            &board_c,
                            deadline,
                        );
                        worker.iterative_deepening(&board_c, max_depth)
                    });

                    match best {
                        Some(raw) => println!("bestmove {}", Move(raw).to_uci()),
                        None => println!("bestmove 0000"),
                    }
                    let _ = io::stdout().flush();
                }));
            }
            "quit" => {
                stop_flag.store(true, Ordering::SeqCst);
                if let Some(h) = search_handle.take() {
                    let _ = h.join();
                }
                break;
            }
            _ => {}
        }
        let _ = stdout.flush();
    }
}
