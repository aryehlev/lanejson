//! The queue of scalars waiting to be converted.
//!
//! They are written down in the order in which they come, so that it is known in advance where the next
//! one goes. (With one queue per type that depends on its key. As long as the CPU doesn't know the
//! address of a store, it holds back every later load from an address that has the same lowest twelve
//! bits, and with a dozen queues there was nearly always one of those.) Only when they are converted
//! are those of one type picked out, 64 at a time. That takes AVX-512. Without it each one knows which was the last of
//! its type before it.

use crate::arch::WIDE;
use crate::de::Cx;

/// Types that can be queued: their number has to fit in a byte. Scalars of any further types are converted
/// on the spot.
pub(crate) const LANES: usize = 239;

/// Index entries that may be consumed between two calls of `Cx::settle`. No entry
/// yields more than one token, so this also limits how many are queued.
pub(crate) const BATCH: usize = 1024;
/// What can be added after the last check: a struct's worth of members, a list,
/// and what is written past the end of one.
pub(crate) const MARGIN: usize = MEMBERS + ROW / 2 + 2 + LIST + 16;
/// Members of a struct that can be read before the queue is checked or emptied again.
pub(crate) const MEMBERS: usize = 112;
/// Index entries that `walk.rs` looks at together, before it finds out about that.
pub(crate) const ROW: usize = 32;
/// Elements a list can have and still be queued.
pub(crate) const LIST: usize = 64;
/// Tokens there is room for.
pub(crate) const ROOM: usize = 1280;
const _: () = assert!(ROOM >= BATCH + MARGIN && ROOM % CHUNK == 0);
/// How many are looked at together when they are converted.
pub(crate) const CHUNK: usize = 64;
/// If there are no more than this, they are converted one by one instead.
pub(crate) const SINGLE: usize = 20;

/// The queue. Each scalar has the same place in all three.
#[repr(C, align(64))]
pub(crate) struct Queue {
    /// Its type.
    pub lanes: [u8; ROOM + CHUNK],
    /// The position of the delimiter before its text (in the lower half), and the one just after the text.
    /// These are two neighboring entries of the index.
    pub spans: [u64; ROOM],
    /// Where its value goes.
    pub dsts: [*mut u8; ROOM],
    /// Which of them are of one type, while those are being converted.
    pub order: [u16; ROOM + 64],
    /// Without AVX-512: the last one of each type so far, and for each the one of the same type before it, or [`END`].
    pub last: [u16; 256],
    pub before: [u16; ROOM + 64],
    /// And, if that is the one of values that nobody wants, which of those are strings (from the front) and which
    /// aren't (from the back).
    pub split: [u16; ROOM],
    /// The same as `order` for the families of types in `many.rs`, and what else there is to know about each.
    pub places: [[u16; ROOM + 64]; 2],
    pub kinds: [[u8; ROOM + 64]; 2],
    /// For `flow.rs`.
    /// By level: what kind of struct members at that level are in, and the number of its first member.
    pub structs: [*const crate::schema::Struct; DEEPEST + 3],
    pub owner_at: [u32; DEEPEST + 3],
    /// By member: the entry of its colon, how deep in brackets it is, what comes before its key, the type of its
    /// value, its descriptor, and the number of the first member of the struct it is in.
    pub colons: [u16; ROOM + 64],
    pub levels: [u8; ROOM + 64],
    pub befores: [u8; ROOM + 64],
    pub types: [u8; ROOM + 64],
    pub descs: [*const crate::schema::Flow; ROOM + 64],
    pub owners: [u16; ROOM + 64],
    /// By the first member of a struct: the sum of the marks of all, and where the struct is.
    /// And after those of this part one for each level, for structs from earlier parts.
    pub sums: [u64; ROOM + 64 + DEEPEST + 3],
    pub bases: [*mut u8; ROOM + 64 + DEEPEST + 3],
    /// Which fields it has to have.
    pub needs: [u64; ROOM + 64 + DEEPEST + 3],
    /// By list of structs: where it is, and how many there are in it.
    pub lists: [(*mut u8, usize); ROOM + 64],
    /// By struct in such a list: its first member, where it goes, and what it is.
    pub elements: [u16; ROOM + 64],
    pub element_at: [*mut u8; ROOM + 64],
    pub element_make: [*const crate::schema::Make; ROOM + 64],
}
/// How deep in brackets members can be there.
pub(crate) const DEEPEST: usize = 62;

impl Queue {
    /// An empty one.
    pub fn new() -> Box<std::mem::MaybeUninit<Queue>> {
        let mut q: Box<std::mem::MaybeUninit<Queue>> = Box::new_uninit();
        // Safety: everything else in it is written before it is read.
        unsafe { std::ptr::addr_of_mut!((*q.as_mut_ptr()).last).write([END; 256]) };
        q
    }
    #[inline(always)]
    pub unsafe fn write(q: *mut Queue, i: usize, lane: u8, dst: *mut u8, span: u64) {
        debug_assert!(i < ROOM);
        *std::ptr::addr_of_mut!((*q).lanes).cast::<u8>().add(i) = lane;
        *std::ptr::addr_of_mut!((*q).spans).cast::<u64>().add(i) = span;
        *std::ptr::addr_of_mut!((*q).dsts).cast::<*mut u8>().add(i) = dst;
        if !WIDE {
            let last = Queue::last(q, lane);
            *std::ptr::addr_of_mut!((*q).before).cast::<u16>().add(i) = *last;
            *last = i as u16;
        }
    }
    /// Where the last one of a type is noted.
    #[inline(always)]
    pub unsafe fn last(q: *mut Queue, lane: u8) -> *mut u16 {
        std::ptr::addr_of_mut!((*q).last).cast::<u16>().add(lane as usize)
    }
    /// Those of a type, which aren't in the queue any more then. Only without AVX-512.
    #[inline(always)]
    pub unsafe fn take(q: *mut Queue, lane: u8) -> Tokens {
        Tokens { order: std::ptr::addr_of!((*q).before).cast(), n: Queue::last(q, lane).replace(END) as usize }
    }
}
/// Comes before the first one of a type.
pub(crate) const END: u16 = 0xFFFF;

/// Some of the tokens in the queue: their places in it. After them the last one is repeated at least seven
/// times, or there is only one. (Without AVX-512 these are the places of those before each, and that of the first one here.)
#[derive(Clone, Copy)]
pub(crate) struct Tokens {
    pub order: *const u16,
    pub n: usize,
}
impl Tokens {
    /// Only one.
    #[inline(always)]
    pub fn one(i: &u16) -> Tokens {
        static LAST: u16 = END;
        if WIDE {
            Tokens { order: i, n: 1 }
        } else {
            Tokens { order: std::ptr::from_ref(&LAST).wrapping_sub(*i as usize), n: *i as usize }
        }
    }
    #[inline(always)]
    pub fn is_empty(self) -> bool {
        self.n == if WIDE { 0 } else { END as usize }
    }
}
impl Iterator for Tokens {
    type Item = usize;
    #[inline(always)]
    fn next(&mut self) -> Option<usize> {
        if self.is_empty() {
            return None;
        }
        // Safety: there are that many.
        unsafe {
            if WIDE {
                let i = *self.order as usize;
                *self = Tokens { order: self.order.add(1), n: self.n - 1 };
                Some(i)
            } else {
                let i = self.n;
                self.n = *self.order.wrapping_add(i) as usize;
                Some(i)
            }
        }
    }
}

/// Lists those of the first `n` tokens (at least one) that are of a type.
#[cfg(all(target_arch = "x86_64", target_feature = "avx512bw", target_feature = "avx512vbmi2"))]
#[inline(always)]
pub(crate) unsafe fn pick(q: *mut Queue, n: usize, lane: u8) -> Tokens {
    use core::arch::x86_64::*;
    let lanes = std::ptr::addr_of!((*q).lanes).cast::<u8>();
    let order = std::ptr::addr_of_mut!((*q).order).cast::<u16>();
    let (mut count, mut at) = (0, 0);
    loop {
        let set = _mm512_cmpeq_epi8_mask(_mm512_loadu_si512(lanes.add(at) as *const _), _mm512_set1_epi8(lane as i8));
        let all = _mm512_maskz_compress_epi8(set, _mm512_loadu_si512(IDENT.as_ptr() as *const _));
        let base = _mm512_set1_epi16(at as i16);
        let part = |x| _mm512_add_epi16(_mm512_cvtepu8_epi16(x), base);
        _mm512_storeu_si512(order.add(count) as *mut _, part(_mm512_castsi512_si256(all)));
        if crate::de::unlikely(set.count_ones() > 32) {
            _mm512_storeu_si512(order.add(count + 32) as *mut _, part(_mm512_extracti64x4_epi64::<1>(all)));
        }
        count += set.count_ones() as usize;
        at += CHUNK;
        if at >= n {
            break;
        }
    }
    if count != 0 {
        (order.add(count) as *mut [u16; 8]).write_unaligned([*order.add(count - 1); 8]);
    }
    Tokens { order, n: count }
}
#[cfg(not(all(target_arch = "x86_64", target_feature = "avx512bw", target_feature = "avx512vbmi2")))]
pub(crate) unsafe fn pick(_: *mut Queue, _: usize, _: u8) -> Tokens {
    unreachable!()
}
#[cfg(all(target_arch = "x86_64", target_feature = "avx512bw", target_feature = "avx512vbmi2"))]
pub(crate) static IDENT: [u8; 64] = {
    let mut a = [0; 64];
    let mut i = 0;
    while i < 64 {
        a[i] = i as u8;
        i += 1;
    }
    a
};
/// Makes sure that nothing is found after the first `n`.
#[inline(always)]
pub(crate) unsafe fn end(q: *mut Queue, n: usize) {
    (std::ptr::addr_of_mut!((*q).lanes).cast::<u8>().add(n) as *mut [u8; CHUNK]).write([NO_LANE; CHUNK]);
}
/// This is never the number of a type.
const NO_LANE: u8 = 0xF0;

/// The first and the last position of a span.
#[inline(always)]
pub(crate) fn ends(span: u64) -> (usize, usize) {
    ((span as u32) as usize, (span >> 32) as usize)
}
/// Two neighboring entries of the index.
#[inline(always)]
pub(crate) unsafe fn span(kp: *const u32) -> u64 {
    (kp as *const u64).read_unaligned()
}

impl Cx<'_> {
    /// How much is queued. The hot loop has this in a register, and tells everyone else with `queued.set`.
    #[inline(always)]
    pub(crate) fn cursor(&self) -> usize {
        self.queued.get()
    }
}
