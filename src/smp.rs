use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Copy, Clone, Debug)]
pub struct PackedTTData {
    pub best_move: u16,
    pub score: i16,
    pub static_eval: i16,
    pub depth: u8,
    pub flag: u8, // 1: Exact, 2: LowerBound (Beta), 3: UpperBound (Alpha)
    pub age: u8,  // 6-bit generation
}

impl PackedTTData {
    #[inline(always)]
    pub fn pack(self) -> u64 {
        (self.best_move as u64)
            | (((self.score as u16) as u64) << 16)
            | (((self.static_eval as u16) as u64) << 32)
            | ((self.depth as u64) << 48)
            | (((self.flag & 0x3) as u64) << 56)
            | (((self.age & 0x3F) as u64) << 58)
    }

    #[inline(always)]
    pub fn unpack(raw: u64) -> Self {
        Self {
            best_move: (raw & 0xFFFF) as u16,
            score: ((raw >> 16) & 0xFFFF) as u16 as i16,
            static_eval: ((raw >> 32) & 0xFFFF) as u16 as i16,
            depth: ((raw >> 48) & 0xFF) as u8,
            flag: ((raw >> 56) & 0x3) as u8,
            age: ((raw >> 58) & 0x3F) as u8,
        }
    }
}

struct AtomicTTEntry {
    key_xor_data: AtomicU64,
    data: AtomicU64,
}

pub struct LockFreeTT {
    entries: Vec<AtomicTTEntry>,
    mask: usize,
    generation: AtomicU8,
}

impl LockFreeTT {
    pub fn new_mb(mb: usize) -> Self {
        let bytes = mb.max(1) * 1024 * 1024;
        let raw_count = bytes / std::mem::size_of::<AtomicTTEntry>();
        let mut count = raw_count.next_power_of_two();
        if count > raw_count {
            count >>= 1;
        }
        let count = count.max(1024);
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            entries.push(AtomicTTEntry {
                key_xor_data: AtomicU64::new(0),
                data: AtomicU64::new(0),
            });
        }
        Self {
            entries,
            mask: count - 1,
            generation: AtomicU8::new(0),
        }
    }

    pub fn next_generation(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }

    pub fn clear(&self) {
        for e in &self.entries {
            e.key_xor_data.store(0, Ordering::Relaxed);
            e.data.store(0, Ordering::Relaxed);
        }
    }

    #[inline(always)]
    pub fn probe(&self, hash: u64) -> Option<PackedTTData> {
        let e = &self.entries[(hash as usize) & self.mask];
        let k = e.key_xor_data.load(Ordering::Relaxed);
        let d = e.data.load(Ordering::Relaxed);
        if d != 0 && (k ^ d) == hash {
            Some(PackedTTData::unpack(d))
        } else {
            None
        }
    }

    #[inline(always)]
    pub fn store(&self, hash: u64, mut item: PackedTTData) {
        let gen = self.generation.load(Ordering::Relaxed) & 0x3F;
        item.age = gen;

        let e = &self.entries[(hash as usize) & self.mask];
        let old_d = e.data.load(Ordering::Relaxed);
        let old_k = e.key_xor_data.load(Ordering::Relaxed);

        let replace = if old_d == 0 || (old_k ^ old_d) != hash {
            true
        } else {
            let old = PackedTTData::unpack(old_d);
            old.age != gen || item.flag == 1 || item.depth + 2 >= old.depth
        };

        if replace {
            let packed = item.pack();
            e.key_xor_data.store(hash ^ packed, Ordering::Relaxed);
            e.data.store(packed, Ordering::Relaxed);
        }
    }
}

pub fn run_black_lazy_smp<F>(
    tt: &Arc<LockFreeTT>,
    stop: &Arc<AtomicBool>,
    num_threads: usize,
    movetime_ms: u64,
    worker_fn: F,
) -> Option<u16>
where
    F: Fn(usize, &LockFreeTT, &AtomicBool, &AtomicU64, Instant) -> (u16, i32) + Sync,
{
    tt.next_generation();
    stop.store(false, Ordering::SeqCst);
    let total_nodes = AtomicU64::new(0);
    let deadline = Instant::now() + Duration::from_millis(movetime_ms);
    let threads = num_threads.max(1);
    let mut main_best_move = 0u16;

    thread::scope(|s| {
        for tid in 1..threads {
            let tt_ref = &**tt;
            let stop_ref = &**stop;
            let nodes_ref = &total_nodes;
            let f = &worker_fn;
            s.spawn(move || {
                let _ = f(tid, tt_ref, stop_ref, nodes_ref, deadline);
            });
        }

        let (bm, _score) = worker_fn(0, &**tt, &**stop, &total_nodes, deadline);
        main_best_move = bm;
        stop.store(true, Ordering::SeqCst);
    });

    if main_best_move != 0 {
        Some(main_best_move)
    } else {
        None
    }
}
