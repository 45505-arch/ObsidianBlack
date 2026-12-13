use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use crate::board::{evaluate_classical, Board, Color, Move, FLAG_EP};
use crate::book_tb::SyzygyProber;
use crate::nnue::{Accumulator, NnueNetwork};
use crate::smp::{LockFreeTT, PackedTTData};

pub const INF: i32 = 30_000;
pub const MATE: i32 = 29_000;
pub const MAX_PLY: usize = 64;
pub const BLACK_CONTEMPT: i32 = -15;

pub struct Worker<'a> {
    tid: usize,
    tt: &'a LockFreeTT,
    stop: &'a AtomicBool,
    total_nodes: &'a AtomicU64,
    nnue: Option<&'a NnueNetwork>,
    syzygy: Option<&'a SyzygyProber>,
    acc_stack: Vec<Accumulator>, // Heap-allocated so Windows thread stack never overflows
    killers: [[Move; 2]; MAX_PLY],
    history: [[i32; 64]; 12],
    game_hashes: Vec<u64>,
    local_nodes: u64,
    deadline: Instant,
    aborted: bool,
}

impl<'a> Worker<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        tid: usize,
        tt: &'a LockFreeTT,
        stop: &'a AtomicBool,
        total_nodes: &'a AtomicU64,
        nnue: Option<&'a NnueNetwork>,
        syzygy: Option<&'a SyzygyProber>,
        base_hashes: &[u64],
        root_board: &Board,
        deadline: Instant,
    ) -> Self {
        let mut acc_stack = vec![Accumulator::zeroed(); MAX_PLY + 2];
        if let Some(net) = nnue {
            acc_stack[0].refresh(net, &root_board.mailbox);
        }
        Self {
            tid,
            tt,
            stop,
            total_nodes,
            nnue,
            syzygy,
            acc_stack,
            killers: [[Move::default(); 2]; MAX_PLY],
            history: [[0; 64]; 12],
            game_hashes: base_hashes.to_vec(),
            local_nodes: 0,
            deadline,
            aborted: false,
        }
    }

    #[inline(always)]
    fn check_limits(&mut self) {
        self.local_nodes += 1;
        if (self.local_nodes & 2047) == 0 {
            self.total_nodes.fetch_add(2048, Ordering::Relaxed);
            if self.stop.load(Ordering::Relaxed)
                || (self.tid == 0 && Instant::now() >= self.deadline)
            {
                self.aborted = true;
                if self.tid == 0 {
                    self.stop.store(true, Ordering::Relaxed);
                }
            }
        }
    }

    #[inline(always)]
    fn eval_node(&self, board: &Board, ply: usize) -> i32 {
        if let Some(net) = self.nnue {
            self.acc_stack[ply].evaluate(net, board.side as usize)
        } else {
            evaluate_classical(board)
        }
    }

    fn score_move(&self, board: &Board, mv: Move, tt_move: Move, ply: usize) -> i32 {
        if mv == tt_move {
            return 1_000_000;
        }
        if mv.is_capture() {
            let attacker = (board.mailbox[mv.from()] % 6) as i32;
            let victim = if mv.flag() == FLAG_EP {
                0
            } else {
                (board.mailbox[mv.to()] % 6) as i32
            };
            return 500_000 + victim * 10 - attacker;
        }
        if mv.is_promo() {
            return 450_000 + (mv.flag() & 3) as i32;
        }
        if ply < MAX_PLY {
            if mv == self.killers[ply][0] { return 300_000; }
            if mv == self.killers[ply][1] { return 290_000; }
        }
        let p = board.mailbox[mv.from()] as usize;
        if p < 12 {
            self.history[p][mv.to()]
        } else {
            0
        }
    }

    fn quiescence(&mut self, board: &Board, mut alpha: i32, beta: i32, ply: usize) -> i32 {
        self.check_limits();
        if self.aborted {
            return 0;
        }

        let stand_pat = self.eval_node(board, ply);
        if ply >= MAX_PLY - 1 {
            return stand_pat;
        }
        if stand_pat >= beta {
            return beta;
        }
        if stand_pat > alpha {
            alpha = stand_pat;
        }

        let mut moves = board.generate_pseudo_moves(true);
        let mut scored: Vec<(i32, Move)> = moves
            .drain(..)
            .map(|m| (self.score_move(board, m, Move::default(), ply), m))
            .collect();
        scored.sort_unstable_by(|a, b| b.0.cmp(&a.0));

        for (_, mv) in scored {
            let next_opt = if let Some(net) = self.nnue {
                self.acc_stack[ply + 1] = self.acc_stack[ply];
                board.make_move_nnue(mv, Some(net), Some(&mut self.acc_stack[ply + 1]))
            } else {
                board.make_move(mv)
            };

            if let Some(next) = next_opt {
                let score = -self.quiescence(&next, -beta, -alpha, ply + 1);
                if self.aborted {
                    return 0;
                }
                if score >= beta {
                    return beta;
                }
                if score > alpha {
                    alpha = score;
                }
            }
        }
        alpha
    }

    fn negamax(
        &mut self,
        board: &Board,
        mut depth: i32,
        mut alpha: i32,
        beta: i32,
        ply: usize,
        allow_null: bool,
    ) -> i32 {
        self.check_limits();
        if self.aborted {
            return 0;
        }

        if ply > 0 {
            if board.halfmove >= 100
                || self.game_hashes.iter().rev().take(board.halfmove as usize + 1).any(|&h| h == board.hash)
            {
                return if board.side == Color::Black {
                    BLACK_CONTEMPT
                } else {
                    -BLACK_CONTEMPT
                };
            }

            // Optional In-Search Syzygy WDL Probe
            if let Some(tb) = self.syzygy {
                if let Some(tb_score) = tb.probe_search_wdl(
                    &board.to_fen(),
                    board.piece_count(),
                    board.castling,
                    board.halfmove,
                    ply as i32,
                    BLACK_CONTEMPT,
                    board.side == Color::Black,
                ) {
                    return tb_score;
                }
            }
        }

        let in_check = board.in_check(board.side);
        if in_check {
            depth += 1;
        }
        if depth <= 0 || ply >= MAX_PLY - 1 {
            return self.quiescence(board, alpha, beta, ply);
        }

        let is_pv = beta - alpha > 1;
        let orig_alpha = alpha;

        // Lock-Free TT Probe
        let mut tt_move = Move::default();
        if let Some(entry) = self.tt.probe(board.hash) {
            tt_move = Move(entry.best_move);
            if !is_pv && (entry.depth as i32) >= depth && ply > 0 {
                let mut tt_score = entry.score as i32;
                if tt_score > MATE - 100 {
                    tt_score -= ply as i32;
                } else if tt_score < -MATE + 100 {
                    tt_score += ply as i32;
                }
                if entry.flag == 1 { return tt_score; }
                if entry.flag == 2 && tt_score >= beta { return tt_score; }
                if entry.flag == 3 && tt_score <= alpha { return tt_score; }
            }
        }

        let static_eval = if !in_check {
            self.eval_node(board, ply)
        } else {
            -INF
        };

        // Reverse Futility Pruning (Static Null Move Pruning)
        if !is_pv && !in_check && depth <= 6 && static_eval - 85 * depth >= beta {
            return static_eval;
        }

        // Null Move Pruning
        if allow_null
            && !is_pv
            && !in_check
            && depth >= 3
            && static_eval >= beta
            && board.has_non_pawn_material(board.side)
        {
            let null_board = board.make_null_move();
            if self.nnue.is_some() {
                self.acc_stack[ply + 1] = self.acc_stack[ply];
            }
            let r = 2 + (depth / 6);
            let score = -self.negamax(&null_board, depth - 1 - r, -beta, -beta + 1, ply + 1, false);
            if self.aborted {
                return 0;
            }
            if score >= beta {
                return beta;
            }
        }

        let mut moves = board.generate_pseudo_moves(false);
        let mut scored: Vec<(i32, Move)> = moves
            .drain(..)
            .map(|m| (self.score_move(board, m, tt_move, ply), m))
            .collect();
        scored.sort_unstable_by(|a, b| b.0.cmp(&a.0));

        let mut best_score = -INF;
        let mut best_move = Move::default();
        let mut legal_count = 0;

        self.game_hashes.push(board.hash);

        for (_, mv) in scored {
            let next_opt = if let Some(net) = self.nnue {
                self.acc_stack[ply + 1] = self.acc_stack[ply];
                board.make_move_nnue(mv, Some(net), Some(&mut self.acc_stack[ply + 1]))
            } else {
                board.make_move(mv)
            };
            let Some(next) = next_opt else { continue; };
            legal_count += 1;

            let mut score;
            if legal_count == 1 {
                score = -self.negamax(&next, depth - 1, -beta, -alpha, ply + 1, true);
            } else {
                let mut reduction = 0;
                if depth >= 3 && legal_count >= 4 && !mv.is_capture() && !mv.is_promo() && !in_check {
                    reduction = 1 + (depth / 6);
                    if legal_count >= 12 { reduction += 1; }
                }

                score = -self.negamax(&next, depth - 1 - reduction, -alpha - 1, -alpha, ply + 1, true);
                if score > alpha && reduction > 0 {
                    score = -self.negamax(&next, depth - 1, -alpha - 1, -alpha, ply + 1, true);
                }
                if score > alpha && score < beta {
                    score = -self.negamax(&next, depth - 1, -beta, -alpha, ply + 1, true);
                }
            }

            if self.aborted {
                self.game_hashes.pop();
                return 0;
            }

            if score > best_score {
                best_score = score;
                best_move = mv;
                if score > alpha {
                    alpha = score;
                    if alpha >= beta {
                        if !mv.is_capture() && ply < MAX_PLY {
                            self.killers[ply][1] = self.killers[ply][0];
                            self.killers[ply][0] = mv;
                            let p = board.mailbox[mv.from()] as usize;
                            if p < 12 {
                                self.history[p][mv.to()] =
                                    (self.history[p][mv.to()] + depth * depth).min(200_000);
                            }
                        }
                        break;
                    }
                }
            }
        }

        self.game_hashes.pop();

        if legal_count == 0 {
            return if in_check {
                -MATE + (ply as i32)
            } else if board.side == Color::Black {
                BLACK_CONTEMPT
            } else {
                -BLACK_CONTEMPT
            };
        }

        let flag = if best_score <= orig_alpha {
            3
        } else if best_score >= beta {
            2
        } else {
            1
        };

        let mut store_score = best_score;
        if store_score > MATE - 100 {
            store_score += ply as i32;
        } else if store_score < -MATE + 100 {
            store_score -= ply as i32;
        }

        self.tt.store(
            board.hash,
            PackedTTData {
                best_move: best_move.0,
                score: store_score.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                static_eval: static_eval.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                depth: depth.clamp(0, 255) as u8,
                flag,
                age: 0,
            },
        );

        best_score
    }

    pub fn iterative_deepening(&mut self, board: &Board, max_depth: i32) -> (u16, i32) {
        let start = Instant::now();
        let mut best_move = 0u16;
        let mut best_score = 0i32;

        // Slight Lazy SMP depth offset for helper threads
        let start_depth = if self.tid == 0 { 1 } else { 1 + (self.tid % 2) as i32 };

        for d in start_depth..=max_depth {
            let mut alpha = -INF;
            let mut beta = INF;
            let mut delta = 25 + (self.tid as i32 % 4) * 8;

            if d >= 5 {
                alpha = (best_score - delta).max(-INF);
                beta = (best_score + delta).min(INF);
            }

            let score = loop {
                let s = self.negamax(board, d, alpha, beta, 0, true);
                if self.aborted {
                    break s;
                }
                if s <= alpha {
                    alpha = (alpha - delta).max(-INF);
                    delta *= 2;
                } else if s >= beta {
                    beta = (beta + delta).min(INF);
                    delta *= 2;
                } else {
                    break s;
                }
            };

            if self.aborted && d > 1 {
                break;
            }

            best_score = score;
            if let Some(entry) = self.tt.probe(board.hash) {
                if entry.best_move != 0 {
                    best_move = entry.best_move;
                }
            }

            if self.tid == 0 && best_move != 0 {
                let elapsed = start.elapsed().as_millis().max(1);
                let nodes = self.total_nodes.load(Ordering::Relaxed) + (self.local_nodes & 2047);
                let nps = (nodes as u128 * 1000) / elapsed;
                let score_str = if best_score.abs() > MATE - 100 {
                    let plies = MATE - best_score.abs();
                    let mate_in = (plies + 1) / 2;
                    if best_score > 0 {
                        format!("mate {}", mate_in)
                    } else {
                        format!("mate -{}", mate_in)
                    }
                } else {
                    format!("cp {}", best_score)
                };
                println!(
                    "info depth {} score {} nodes {} nps {} time {} pv {}",
                    d,
                    score_str,
                    nodes,
                    nps,
                    elapsed,
                    Move(best_move).to_uci()
                );
                let _ = io::stdout().flush();
            }

            if best_score.abs() > MATE - 100 {
                break;
            }
        }

        if best_move == 0 && self.tid == 0 {
            for m in board.generate_pseudo_moves(false) {
                if board.make_move(m).is_some() {
                    best_move = m.0;
                    break;
                }
            }
        }

        (best_move, best_score)
    }
}
