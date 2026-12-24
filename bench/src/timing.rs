//! Timing on a noisy shared machine.
//!
//! The VM shares its physical cores with other tenants, whose activity slows
//! everything down by a third for a second or two at a time. A short loop whose
//! speed depends on having the core to itself tells when that is happening:
//! documents are timed in small blocks, only while the core is quiet, and a block
//! is thrown away if the core wasn't quiet at the end of it.
//!
//! Every document is timed on every pass over the corpus and the median is kept.
//! Each pass visits thousands of different documents, so caches and branch
//! predictors see realistic traffic.
//!
//! With `COLD=1` in the environment the caches are filled with something else before each
//! document. See [`other_work`].

use std::cell::Cell;

/// A constant-rate clock in arbitrary ticks.
#[inline(always)]
pub fn ticks() -> u64 {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        std::arch::x86_64::_rdtsc()
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        use std::sync::OnceLock;
        static START: OnceLock<std::time::Instant> = OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
    }
}

/// Nanoseconds per tick.
pub fn ns_per_tick() -> f64 {
    use std::sync::OnceLock;
    static V: OnceLock<f64> = OnceLock::new();
    *V.get_or_init(|| {
        let (i, t) = (std::time::Instant::now(), ticks());
        while i.elapsed().as_millis() < 50 {}
        i.elapsed().as_nanos() as f64 / (ticks() - t) as f64
    })
}

/// Throughput of a loop that keeps most of the core's execution units busy.
#[inline(never)]
fn throughput() -> f64 {
    let (mut a, mut b, mut c, mut d, mut e) = (1u64, 1u64, 1u64, 1u64, 1u64);
    let t = ticks();
    for _ in 0..500 {
        unsafe {
            #[cfg(target_arch = "x86_64")]
            std::arch::asm!(
                "lea {0}, [{0}+{0}+1]", "lea {1}, [{1}+{1}+1]", "ror {2}, 3", "ror {3}, 3", "xor {4}, {3}",
                "lea {0}, [{0}+{0}+1]", "lea {1}, [{1}+{1}+1]", "ror {2}, 3", "ror {3}, 3", "xor {4}, {2}",
                inout(reg) a, inout(reg) b, inout(reg) c, inout(reg) d, inout(reg) e, options(nomem, nostack));
            #[cfg(target_arch = "aarch64")]
            std::arch::asm!(
                "add {0}, {0}, #1", "ror {1}, {1}, #3", "add {2}, {2}, #1", "eor {4}, {4}, {3}",
                "add {0}, {0}, #1", "ror {1}, {1}, #3", "add {2}, {2}, #1", "eor {4}, {4}, {1}",
                inout(reg) a, inout(reg) b, inout(reg) c, in(reg) d, inout(reg) e, options(nomem, nostack));
        }
    }
    let t = ticks() - t;
    std::hint::black_box((a, b, c, &mut d, e));
    1e6 / t as f64
}

/// Whether each document is to find what [`other_work`] has left behind.
pub fn cold() -> bool {
    use std::sync::OnceLock;
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| std::env::var("COLD").is_ok_and(|v| v != "0"))
}

// 24,576 pieces of 16 bytes with a conditional jump each.
#[cfg(target_arch = "x86_64")]
std::arch::global_asm!(
    ".text",
    ".p2align 12",
    "bench_other_code:",
    ".rept 24576",
    "ror rdi, 1",
    "test dil, 1",
    "jz 1f",
    "add rax, 1",
    "nop",
    "1:",
    ".p2align 4",
    ".endr",
    "ret"
);
#[cfg(target_arch = "aarch64")]
std::arch::global_asm!(
    ".text",
    ".p2align 12",
    "bench_other_code:",
    ".rept 24576",
    "ror x0, x0, #1",
    "tbz x0, #0, 1f",
    "add x1, x1, #1",
    "nop",
    "1:",
    ".p2align 4",
    ".endr",
    "ret"
);
extern "C" {
    fn bench_other_code(bits: u64);
}

/// What a server does between two messages, as far as caches and branch predictors can tell: it reads a
/// few megabytes, and runs a lot of other code (384 KB) with a lot of branches.
pub fn other_work() {
    const SIZE: usize = 6 << 20;
    thread_local!(static AREA: Vec<u64> = vec![1; SIZE / 8]);
    static BITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(88172645463325252);
    use std::sync::atomic::Ordering::Relaxed;
    AREA.with(|a| {
        let mut sum = 0u64;
        // Twice, in different orders, so that nothing survives by being lucky.
        for i in (0..a.len()).step_by(8) {
            sum = sum.wrapping_add(a[i]);
        }
        for page in a.chunks_exact(512).rev() {
            for i in (0..512).step_by(8) {
                sum = sum.wrapping_add(page[i]);
            }
        }
        std::hint::black_box(sum);
    });
    let mut x = BITS.load(Relaxed);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    BITS.store(x, Relaxed);
    // Safety: it only does arithmetic.
    unsafe { bench_other_code(x) }
}

/// Prepares for a document that has just been received.
pub fn before(doc: &[u8]) {
    if cold() {
        other_work();
        std::hint::black_box(doc.iter().step_by(64).fold(0u8, |a, b| a ^ b));
    }
}

thread_local!(static QUIET: Cell<f64> = const { Cell::new(0.0) });

/// Watches the core for a few seconds to learn what quiet looks like: the busy and
/// quiet readings form two clusters, and the 85th percentile is in the upper one.
///
/// Prints the result, so that the next run can be told (as `QUIET`) and needn't find out by itself.
fn calibrate() {
    if let Some(level) = std::env::var("QUIET").ok().and_then(|v| v.parse().ok()) {
        QUIET.set(level);
        return;
    }
    let start = std::time::Instant::now();
    let mut v = vec![];
    while start.elapsed().as_millis() < 4000 {
        v.push(throughput());
        std::thread::sleep(std::time::Duration::from_micros(200));
        // Coming back from sleep is slow in itself.
        for _ in 0..20 {
            v.push(throughput());
        }
    }
    v.sort_by(|a, b| a.total_cmp(b));
    QUIET.set(v[v.len() * 85 / 100] * 0.96);
    println!("QUIET {}", QUIET.get());
}

fn quiet() -> bool {
    // (With cold caches it is memory that matters most. This loop can't tell how fast that is.)
    cold() || throughput() > QUIET.get()
}

/// Documents per block.
const BLOCK: usize = 24;

/// Ticks per document, for every pass.
pub struct Samples {
    docs: Vec<Vec<f32>>,
}

impl Samples {
    pub fn new(docs: usize) -> Samples {
        if QUIET.get() == 0.0 && !cold() {
            calibrate();
        }
        Samples { docs: vec![Vec::with_capacity(256); docs] }
    }
    pub fn is_empty(&self) -> bool {
        self.docs.iter().all(|d| d.is_empty())
    }
    /// Runs `f` for every document; it fills in the ticks to record in each group.
    #[inline(always)]
    pub fn pass_with(groups: &mut [&mut Samples], n: usize, mut f: impl FnMut(usize, &mut [u64])) {
        let g = groups.len();
        let mut t = vec![0u64; BLOCK * g];
        let mut i = 0;
        while i < n {
            let k = BLOCK.min(n - i);
            let mut waited = 0;
            while !quiet() && waited < 20_000 {
                std::hint::spin_loop();
                waited += 1;
                if waited % 100 == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
            if waited >= 100 {
                // Warm up again on other documents.
                for j in 0..BLOCK.min(n) {
                    f((i + n / 2 + j) % n, &mut t[..g]);
                }
            }
            for j in 0..k {
                f(i + j, &mut t[j * g..(j + 1) * g]);
            }
            if quiet() {
                for j in 0..k {
                    for (x, v) in groups.iter_mut().zip(&t[j * g..(j + 1) * g]) {
                        x.docs[i + j].push(*v as f32);
                    }
                }
            }
            i += k;
        }
    }
    /// Times `f` once for every document.
    #[inline(always)]
    pub fn pass(&mut self, f: impl FnMut(usize)) {
        self.pass_after(|_| {}, f)
    }
    /// The same, and calls `before` each time before the clock starts.
    #[inline(always)]
    pub fn pass_after(&mut self, mut before: impl FnMut(usize), mut f: impl FnMut(usize)) {
        let n = self.docs.len();
        Samples::pass_with(&mut [self], n, |i, t| {
            before(i);
            let a = ticks();
            f(i);
            t[0] = ticks() - a;
        });
    }
    fn raw(&mut self) -> f64 {
        let (mut sum, mut n) = (0.0, 0);
        for d in self.docs.iter_mut().filter(|d| !d.is_empty()) {
            let m = d.len() / 2;
            sum += *d.select_nth_unstable_by(m, |a, b| a.total_cmp(b)).1 as f64;
            n += 1;
        }
        sum / n as f64
    }
    /// Mean nanoseconds per document, without the cost of reading the clock.
    pub fn ns(&mut self) -> f64 {
        let mut empty = Samples::new(1000);
        for _ in 0..10 {
            empty.pass(|_| {});
        }
        (self.raw() - empty.raw()) * ns_per_tick()
    }
}
