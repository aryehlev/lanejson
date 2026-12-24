//! Memory that a parse is going to need, fetched before it does.
//!
//! In a program that does other things between two messages, tables, buffers and code have left the
//! nearest caches each time. A parse would spend most of its time waiting for them, one line after the
//! other. But which lines are needed hardly changes from one message to the next. So every now and
//! then this is noted for some messages. The tables are then put into the order in which they are
//! used. From then on, if the last message was some time ago, what most messages need is fetched while
//! this one is being scanned, many lines at once.
use crate::schema::Registry;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

/// Messages for which it is noted, each time. The first time these are the first ones there are, and only a few.
const SAMPLE: u32 = 32;
const FIRST: u32 = 4;
/// Lines that are fetched, at most.
const MOST: usize = 1024;

/// Messages between two looks at the clock, which takes as long as reading a few members.
const EVERY: u32 = 8;
/// Messages longer than this do without: for them it makes no difference.
const LONG: usize = 1 << 14;

/// What memory is used for: tables, buffers and code.
pub(crate) const TABLE: u8 = 0;
pub(crate) const OTHER: u8 = 1;
/// Addresses that a message has used, in order.
pub(crate) type Notes = Vec<(usize, u8)>;

/// Hashes the address of a line. (The usual way takes ten times as long, and the messages for which all
/// this is noted have to wait for it.)
#[derive(Default)]
struct LineHash(u64);
impl Hasher for LineHash {
    fn write(&mut self, _: &[u8]) {
        unreachable!()
    }
    fn write_usize(&mut self, line: usize) {
        self.0 = (line as u64 >> 6).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 ^= self.0 >> 32;
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

/// In how many messages of the last sample something was used, and the sum of when that was.
#[derive(Clone, Copy, Default)]
pub(crate) struct Uses(u32, u32);
impl Uses {
    pub fn add(&mut self, when: usize) {
        self.0 += 1;
        self.1 = self.1.saturating_add(when as u32);
    }
    /// Whether it is likely enough to be used the next time, if there were `all` messages. (Fetching a line for
    /// nothing costs little next to waiting for one.)
    pub fn often(self, all: u32) -> bool {
        self.0 >= (all / 16).max(1)
    }
    /// What is used often comes first, in the order in which it is.
    pub fn rank(self, all: u32) -> (bool, u32) {
        (!self.often(all), if self.often(all) { self.1 / self.0 } else { 0 })
    }
}

/// Up to [`PIECE`] lines in a row: the address of the first, and how many more in the lowest bits.
#[derive(Clone, Copy)]
pub(crate) struct Piece(usize);
const PIECE: usize = 8;
impl Piece {
    #[inline(always)]
    pub fn fetch(self) {
        // Always as many, so that there is nothing to predict. Another time for the last one costs little.
        for i in 0..PIECE {
            crate::scan::prefetch((self.0 & !63).wrapping_add(64 * i.min(self.0 & 63)) as *const u8);
        }
    }
}

pub(crate) struct Ahead {
    /// Messages until the clock is read, or something else has to be done.
    wait: u32,
    /// Whether there is a lot of time between messages at the moment.
    idle: bool,
    /// When the clock was read last, and how much later things are likely to have left the caches.
    last: u64,
    long: u64,
    /// How many more times it is read until the next sample. How many messages there are between the
    /// last sample and that one.
    until: u32,
    pause: u32,
    /// Messages left in the current one, and how many there have been.
    left: u32,
    size: u32,
    /// How many there have been in all.
    message: u32,
    notes: Notes,
    /// The lines that were used, and by which message last. (The uses of tables are counted elsewhere.)
    counts: HashMap<usize, (Uses, u32), BuildHasherDefault<LineHash>>,
    others: Vec<usize>,
    /// What to fetch.
    pieces: Vec<Piece>,
}

impl Ahead {
    pub fn new() -> Ahead {
        Ahead {
            wait: 1,
            idle: false,
            last: 0,
            long: EVERY as u64 * ticks_in_20_us(),
            until: 0,
            pause: 0,
            left: FIRST,
            size: 0,
            message: 0,
            notes: vec![],
            counts: HashMap::default(),
            others: vec![],
            pieces: vec![],
        }
    }
    /// Before a message of `len` bytes is read. Returns what should be fetched for it, if it is likely that
    /// this is necessary, and where to note what it does need, or null.
    #[inline(always)]
    pub unsafe fn begin(&mut self, len: usize, reg: &mut Registry) -> (*const [Piece], *mut Notes) {
        self.wait -= 1;
        let notes = if crate::de::unlikely(self.wait == 0) { self.next(len, reg) } else { std::ptr::null_mut() };
        (if self.idle & (len <= LONG) { &self.pieces[..] } else { &[] }, notes)
    }
    /// Whether there is a lot of time between messages at the moment, or it has to be noted for the next one what it needs.
    #[inline(always)]
    pub fn idle(&self) -> bool {
        self.idle || self.wait == 1 && self.until == 0
    }
    /// From now on nothing is noted, nor when messages come.
    pub fn never(&mut self) {
        (self.wait, self.until, self.idle) = (u32::MAX, u32::MAX, false);
    }
    /// The same as `begin` for ways to read a message for which nothing is fetched. Not to be called if [`idle`](Self::idle).
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    #[inline(always)]
    pub unsafe fn quickly(&mut self, reg: &mut Registry) {
        self.wait -= 1;
        if crate::de::unlikely(self.wait == 0) {
            self.next(0, reg);
        }
    }
    #[cold]
    #[inline(never)]
    unsafe fn next(&mut self, len: usize, reg: &mut Registry) -> *mut Notes {
        if self.until == 0 {
            return self.sample(len, reg);
        }
        let now = now();
        self.idle = now.wrapping_sub(self.last) > self.long;
        self.last = now;
        self.wait = EVERY;
        self.until -= 1;
        std::ptr::null_mut()
    }
    unsafe fn sample(&mut self, len: usize, reg: &mut Registry) -> *mut Notes {
        // First what was noted for the last message.
        let mut tables = vec![];
        for (i, (a, kind)) in self.notes.drain(..).enumerate() {
            let line = a & !63;
            let (uses, last) = self.counts.entry(line).or_default();
            // Only once per message.
            if std::mem::replace(last, self.message) != self.message {
                if kind == TABLE {
                    tables.push((line, i));
                } else {
                    uses.add(i);
                }
            }
        }
        reg.count_uses(&tables);
        if self.size == 0 {
            reg.begin_sample();
        }
        self.idle = false;
        if self.left != 0 {
            // (Long ones are worth more, but take longer as well.)
            self.left = self.left.saturating_sub(1 + (len / LONG) as u32);
            self.size += 1;
            self.message = self.message.wrapping_add(1);
            self.wait = 1;
            return &mut self.notes;
        }
        // The sample is complete.
        let all = std::mem::take(&mut self.size);
        self.others = self.counts.drain().filter(|(_, (n, _))| n.often(all)).map(|(a, _)| a).collect();
        // The tables get a new order.
        reg.stale = true;
        reg.sampled = all;
        // There is less and less to be learned.
        self.pause = (self.pause * 8).clamp(128, 1 << 20);
        self.until = self.pause / EVERY;
        self.wait = EVERY;
        self.last = now();
        self.left = SAMPLE;
        std::ptr::null_mut()
    }
    /// The number of this message, if it is one of those for which it is noted.
    pub fn message(&self) -> u32 {
        self.message
    }
    /// To be called when the tables have changed.
    #[cold]
    pub fn plan(&mut self, reg: &Registry) {
        let mut others = self.others.clone();
        others.sort_unstable();
        // The tables come first, as they are needed first.
        self.pieces.clear();
        for a in reg.hot().chain(others).take(MOST) {
            match self.pieces.last_mut() {
                Some(p) if a == (p.0 & !63) + 64 * ((p.0 & 63) + 1) && (p.0 & 63) + 1 < PIECE => p.0 += 1,
                _ => self.pieces.push(Piece(a)),
            }
        }
    }
}

/// Which of two ways to read messages of one kind takes less time. That depends on what they are like and on the processor, so now and
/// then both are tried in turns.
#[derive(Default)]
pub(crate) struct Choice {
    /// Whether it is the second one.
    second: bool,
    /// Messages until they are tried again, and how many there were the last time.
    left: u32,
    pause: u32,
    /// How far this has got, how long the messages took that were read in the first way, and how many more were quicker in the
    /// second one than were not.
    step: u32,
    first: [u64; HALF as usize],
    votes: i32,
}
/// So many messages in a row are read in the same way when both are tried. Only the second half of them counts, as it takes some
/// for the processor to get used to it.
const TURN: u32 = 2 * HALF;
const HALF: u32 = 4;
const TURNS: u32 = 8;
#[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
impl Choice {
    #[inline(always)]
    pub fn second(&self) -> bool {
        self.second
    }
    /// Whether to take the second one for the next message, and when it began if [`took`](Self::took) wants to know how long
    /// that takes.
    #[inline(always)]
    pub fn next(&mut self) -> (bool, Option<u64>) {
        if crate::de::likely(self.left != 0) {
            self.left -= 1;
            return (self.second, None);
        }
        (self.step / TURN % 2 != 0, Some(now()))
    }
    /// Takes note of how long it took to read a message of `bytes`. (There are few long ones, so that has to be decided sooner.)
    #[cold]
    #[inline(never)]
    pub fn took(&mut self, begin: u64, bytes: usize) {
        let cost = now().wrapping_sub(begin).saturating_mul(1024) / bytes.max(1) as u64;
        let (turn, i) = (self.step / TURN, self.step % TURN);
        if i >= HALF {
            let first = &mut self.first[(i - HALF) as usize];
            if turn % 2 == 0 {
                *first = cost;
            } else {
                self.votes += if cost < *first { 1 } else { -1 };
            }
        }
        self.step += 1;
        if bytes > 1 << 16 && self.step % HALF == 1 {
            // One to get used to it and one that counts.
            self.step += HALF - 1;
        }
        if self.step >= TURN * TURNS {
            let votes = self.votes;
            self.decide(if votes.abs() > 1 { votes > 0 } else { self.second });
        }
    }
    /// To be called when a message couldn't be read in the second way. Most of them are like the last one, so that is what
    /// is expected of the next ones.
    #[cold]
    #[inline(never)]
    pub fn failed(&mut self) {
        self.decide(false);
    }
    fn decide(&mut self, second: bool) {
        (self.second, self.step, self.votes) = (second, 0, 0);
        self.pause = (4 * self.pause).clamp(256, 1 << 16);
        self.left = self.pause;
    }
}

/// A clock that is quick to read. What it counts depends on the machine.
#[inline(always)]
fn now() -> u64 {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::x86_64::_rdtsc()
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        let t: u64;
        core::arch::asm!("mrs {}, cntvct_el0", out(reg) t, options(nomem, nostack, preserves_flags));
        t
    }
}
fn ticks_in_20_us() -> u64 {
    // Between 1 and 5 GHz, so this is anywhere from 8 to 40 µs.
    #[cfg(target_arch = "x86_64")]
    return 40_000;
    #[cfg(target_arch = "aarch64")]
    unsafe {
        let hz: u64;
        core::arch::asm!("mrs {}, cntfrq_el0", out(reg) hz, options(nomem, nostack, preserves_flags));
        hz / 50_000
    }
}
