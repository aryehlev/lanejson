//! Values that nobody wants: skipping them, and checking them all the same.
//!
//! Skipping is a matter of finding the bracket that closes the first one. What is in between can be
//! checked later, up to 64 brackets, commas and colons at a time.
//!
//! What is right in JSON is mostly a matter of neighbors: after `{` comes a key or `}`, after a key a
//! colon, and so on. What can't be seen that way is what a bracket has to do with the one that closes
//! it: whether both are of the same kind, and whether what comes after the closing one fits what was
//! before the opening one. But among the brackets at one level opening and closing ones take turns. So
//! when those of one level are packed together, those of each pair are side by side.
//!
//! What is left are numbers, `true`, `false` and `null`. They are listed, and checked eight at a time.

use crate::de::{escapes_ok, likely, unlikely, Cx};
use crate::{num, scan};
use core::arch::x86_64::*;

/// By a delimiter (its lowest six bits): a bit for itself, and those of the delimiters that can come
/// next, if there is a string or number in between and if there isn't. Zero stands for the beginning
/// and the end of the message.
pub(crate) struct Follow {
    pub bit: [u8; 64],
    pub text: [u8; 64],
    pub blank: [u8; 64],
}
/// In place of the number of quotes, if the scan has already made sure that each string is all there is between two
/// delimiters.
pub(crate) const JOINED: usize = usize::MAX;
pub(crate) static FOLLOW: Follow = {
    const fn i(c: u8) -> usize {
        (c & 63) as usize
    }
    const CURLY: u8 = 1;
    const SQUARE: u8 = 2;
    const END_CURLY: u8 = 4;
    const END_SQUARE: u8 = 8;
    const COMMA: u8 = 16;
    const COLON: u8 = 32;
    const END: u8 = 64;
    let mut f = Follow { bit: [0; 64], text: [0; 64], blank: [0; 64] };
    f.bit[i(b'{')] = CURLY;
    f.bit[i(b'[')] = SQUARE;
    f.bit[i(b'}')] = END_CURLY;
    f.bit[i(b']')] = END_SQUARE;
    f.bit[i(b',')] = COMMA;
    f.bit[i(b':')] = COLON;
    f.bit[0] = END;
    f.text[i(b'{')] = COLON;
    f.text[i(b'[')] = COMMA | END_SQUARE;
    f.text[i(b',')] = COMMA | END_SQUARE | COLON;
    f.text[i(b':')] = COMMA | END_CURLY;
    f.blank[0] = CURLY | SQUARE;
    f.blank[i(b'{')] = END_CURLY;
    f.blank[i(b'[')] = CURLY | SQUARE | END_SQUARE;
    f.blank[i(b',')] = CURLY | SQUARE;
    f.blank[i(b':')] = CURLY | SQUARE;
    f.blank[i(b'}')] = END_CURLY | END_SQUARE | COMMA | END;
    f.blank[i(b']')] = END_CURLY | END_SQUARE | COMMA | END;
    f
};

#[inline(always)]
unsafe fn load(p: *const u8) -> __m512i {
    _mm512_loadu_si512(p as *const _)
}
#[inline(always)]
unsafe fn splat(x: u8) -> __m512i {
    _mm512_set1_epi8(x as i8)
}
/// The lowest `n` bits, or all if there are no more than 64.
#[inline(always)]
unsafe fn low(n: usize) -> u64 {
    _bzhi_u64(!0, n.min(64) as u32)
}

/// How deep in brackets each of 64 delimiters leaves off, and which of them are opening and closing
/// ones. `depth` is that of the one before, and becomes that of the last.
#[inline(always)]
pub(crate) unsafe fn depths(v: __m512i, depth: &mut __m512i) -> (__m512i, u64, u64) {
    let (one, last) = (splat(1), splat(15));
    let bracket = _mm512_test_epi8_mask(v, splat(0x40));
    let open = _mm512_mask_test_epi8_mask(bracket, v, splat(2));
    let close = bracket & !open;
    let x = _mm512_mask_sub_epi8(_mm512_maskz_mov_epi8(open, one), close, _mm512_setzero_si512(), one);
    // Sums of the first byte, the first two, and so on.
    let x = _mm512_add_epi8(x, _mm512_bslli_epi128::<1>(x));
    let x = _mm512_add_epi8(x, _mm512_bslli_epi128::<2>(x));
    let x = _mm512_add_epi8(x, _mm512_bslli_epi128::<4>(x));
    let x = _mm512_add_epi8(x, _mm512_bslli_epi128::<8>(x));
    // From here on by quarters.
    let t = _mm512_shuffle_epi8(x, last);
    let x = _mm512_add_epi8(x, _mm512_maskz_shuffle_i64x2::<0b10_01_00_00>(0b1111_1100, t, t));
    let t = _mm512_shuffle_epi8(x, last);
    let x = _mm512_add_epi8(x, _mm512_maskz_shuffle_i64x2::<0b01_00_00_00>(0b1111_0000, t, t));
    let x = _mm512_add_epi8(x, *depth);
    *depth = _mm512_permutexvar_epi8(splat(63), x);
    (x, open, close)
}

/// In messages with no more delimiters than this, values are checked one bracket at a time.
pub(crate) const FEW: usize = 128;

/// The bits that opening brackets have and other delimiters don't.
const OPEN: u8 = 0x42;

/// Returns the entry after the object or array that begins at entry `kp`, and takes note of it so that
/// it can be checked later. Null if there is none, if it isn't closed (or too deep), or if this isn't
/// the way to do it for this message.
#[inline(always)]
pub(crate) unsafe fn skip(cx: &Cx, kp: *const u32) -> *const u32 {
    if !cx.defer {
        return std::ptr::null();
    }
    let mut i = kp.offset_from(cx.idx) as usize;
    if unlikely(*cx.kinds.add(i) & OPEN != OPEN) {
        return std::ptr::null();
    }
    let to = cx.skipped.get();
    to.write(i as u32);
    cx.skipped.set(to.add(cx.strict as usize));
    // Most have no brackets inside.
    let mut v = load(cx.kinds.add(i));
    let end = (_mm512_test_epi8_mask(v, splat(0x40)) & !1).trailing_zeros() as usize;
    // (And nothing comes after its last bracket but another delimiter.)
    let alone = |end: *const u32| *end.add(1) == *end + 1;
    let short = |end: u32| if end - *kp < 64 { SHORT } else { 0 };
    if likely(end < 64 && *cx.kinds.add(i + end) & 2 == 0 && alone(kp.add(end))) {
        to.write(i as u32 | short(*kp.add(end)));
        return kp.add(end + 1);
    }
    let mut depth = _mm512_setzero_si512();
    loop {
        let (x, _, _) = depths(v, &mut depth);
        // (Deeper than 127 is negative.)
        let end = _mm512_cmple_epi8_mask(x, _mm512_setzero_si512());
        i += 64;
        if likely(end != 0) {
            i = i - 64 + end.trailing_zeros() as usize;
            // (What comes after the last entry is left over from other messages.)
            if unlikely(i > cx.entries || *cx.kinds.add(i) & 2 != 0 || !alone(cx.idx.add(i))) {
                return std::ptr::null();
            }
            to.write(to.read() | short(*cx.idx.add(i)));
            return cx.idx.add(i + 1);
        }
        if unlikely(i > cx.entries) {
            return std::ptr::null();
        }
        v = load(cx.kinds.add(i));
    }
}

/// Added to the note of a value that has no more than 64 bytes.
const SHORT: u32 = 1 << 31;

/// Memory for checking.
#[derive(Default)]
pub(crate) struct Notes {
    /// Entries at which something begins that was skipped.
    skipped: Vec<u32>,
    /// Entries before which there is something that has to be a number, `true`, `false` or `null`.
    plain: Vec<u32>,
    /// The brackets: how deep, and what has to be the same for both of a pair. And the latter in order.
    levels: Vec<u8>,
    sides: Vec<u8>,
    sorted: Vec<u8>,
}

impl Notes {
    pub fn skipped(&mut self) -> *mut u32 {
        self.skipped.as_mut_ptr()
    }
    /// Makes room for `n` entries.
    pub fn grow(&mut self, n: usize) {
        self.skipped = Vec::with_capacity(n);
        self.plain = Vec::with_capacity(n);
        for v in [&mut self.levels, &mut self.sides, &mut self.sorted] {
            *v = Vec::with_capacity(n);
        }
    }

    /// Whether to check the whole message, which is faster if many values were skipped, or if `nothing`
    /// else was done with it.
    #[inline(always)]
    pub unsafe fn all(&self, cx: &Cx, nothing: bool) -> bool {
        let n = cx.skipped.get().offset_from(self.skipped.as_ptr()) as usize;
        n * 40 > cx.entries + 60 || nothing && n != 0
    }
    /// Checks everything that was skipped, or `all` there is, which has so many `quotes`, unless it is known that all strings are
    /// complete ([`JOINED`]). If this is false something is wrong, or at least unusual.
    #[inline(always)]
    pub unsafe fn check(&mut self, cx: &Cx, all: bool, quotes: usize) -> bool {
        let n = cx.skipped.get().offset_from(self.skipped.as_ptr()) as usize;
        if likely(n == 0) {
            return true;
        }
        self.check_some(cx, n, all, quotes)
    }
    #[inline(never)]
    unsafe fn check_some(&mut self, cx: &Cx, n: usize, all: bool, quotes: usize) -> bool {
        if *cx.idx.add(cx.entries + 1) > i32::MAX as u32 {
            // (Positions have to fit into this type.)
            return false;
        }
        let first = self.plain.as_mut_ptr();
        let mut plain = first;
        if all {
            if !self.whole(cx, &mut plain, quotes) || cx.any_backslash && !all_escapes_ok(cx) {
                return false;
            }
        } else {
            for k in 0..n {
                let note = *self.skipped.as_ptr().add(k);
                let first = (note & !SHORT) as usize;
                let from = *cx.idx.add(first) as usize;
                let short = note & SHORT != 0 && !(cx.any_backslash && scan::maybe_escaped(cx.escapes, from, from + 63));
                let ok = if short { value::<true>(cx, first, &mut plain) } else { value::<false>(cx, first, &mut plain) };
                if unlikely(!ok) {
                    return false;
                }
            }
        }
        numbers(cx, first, plain)
    }

    /// Checks the structure of a message.
    #[inline(always)]
    unsafe fn whole(&mut self, cx: &Cx, plain: &mut *mut u32, quotes: usize) -> bool {
        let (levels, sides) = (self.levels.as_mut_ptr(), self.sides.as_mut_ptr());
        let mut depth = _mm512_setzero_si512();
        let (mut bad, mut top) = (0, 0);
        let (mut i, mut n, mut strings) = (0, 0, 0);
        while i <= cx.entries {
            let valid = low(cx.entries + 1 - i);
            let b = Block::new(cx, i, valid);
            b.list_plain(i, valid, plain);
            bad |= b.wrong & valid;
            strings += (b.string & valid).count_ones() as usize;
            let (x, open, close) = depths(b.v, &mut depth);
            let (open, close) = (open & valid, close & valid);
            top += (_mm512_cmple_epi8_mask(x, _mm512_setzero_si512()) & valid).count_ones();
            let one = splat(1);
            let side = _mm512_and_si512(b.v, splat(0x20));
            let side = _mm512_mask_add_epi8(side, b.member(open, close), side, one);
            _mm512_storeu_si512(sides.add(n) as *mut _, _mm512_maskz_compress_epi8(open | close, side));
            _mm512_storeu_si512(levels.add(n) as *mut _, _mm512_maskz_compress_epi8(open | close, _mm512_mask_add_epi8(x, close, x, one)));
            n += (open | close).count_ones() as usize;
            i += 64;
        }
        // The depth is zero in the beginning and in the end only. (If it was earlier, what comes next
        // would either be wrong in itself or not get any deeper.)
        bad == 0 && top == 2 && (quotes == JOINED || quotes == 2 * strings) && self.pairs(n)
    }
    /// Checks that both of each pair of brackets are alike, given that all are closed.
    #[inline(always)]
    unsafe fn pairs(&mut self, count: usize) -> bool {
        let (levels, sides, out) = (self.levels.as_ptr(), self.sides.as_ptr(), self.sorted.as_mut_ptr());
        let (mut n, mut level) = (0, 1);
        while n < count {
            let mut i = 0;
            while i < count {
                let m = _mm512_cmpeq_epi8_mask(load(levels.add(i)), splat(level)) & low(count - i);
                _mm512_storeu_si512(out.add(n) as *mut _, _mm512_maskz_compress_epi8(m, load(sides.add(i))));
                n += m.count_ones() as usize;
                i += 64;
            }
            level += 1;
        }
        let (mut bad, mut i) = (0, 0);
        while i < count {
            let v = load(out.add(i));
            let d = _mm512_xor_si512(v, _mm512_srli_epi16::<8>(v));
            bad |= _mm512_test_epi16_mask(d, _mm512_set1_epi16(0xFF)) as u64 & low((count - i) / 2);
            i += 64;
        }
        bad == 0
    }
}

/// Up to 64 delimiters from one entry on, and what is between them and the next ones.
struct Block {
    v: __m512i,
    /// After which comes a string. (That there are no other quotes in it has to be checked by counting.)
    string: u64,
    /// After which comes a number, or something like it.
    plain: u64,
    /// After which comes something that can't be there, going by the neighbors.
    wrong: u64,
    /// That are colons.
    colon: u64,
    /// After which comes a comma and then a key, or a curly bracket that closes an object.
    to_member: u64,
    /// The delimiter before them. (There is none before the one that stands for the beginning.)
    before: *const u8,
}
impl Block {
    #[inline(always)]
    unsafe fn new(cx: &Cx, i: usize, valid: u64) -> Block {
        // Whether what comes after each delimiter begins with a quote, and what is before it ends in one.
        let (mut blank, mut string, mut ends) = (0u64, 0u64, 0u64);
        let mut j = 0;
        loop {
            let at = _mm512_loadu_si512(cx.idx.add(i + j) as *const _);
            let then = _mm512_loadu_si512(cx.idx.add(i + j + 1) as *const _);
            blank |= (_mm512_cmpeq_epi32_mask(_mm512_sub_epi32(then, at), _mm512_set1_epi32(1)) as u64) << j;
            // (Each with its neighbors.)
            let t = _mm512_i32gather_epi32::<1>(at, cx.buf.sub(1) as *const i32);
            let t = _mm512_xor_si512(t, _mm512_set1_epi32(0x22_0022));
            ends |= (_mm512_testn_epi32_mask(t, _mm512_set1_epi32(0xFF)) as u64) << j;
            string |= (_mm512_testn_epi32_mask(t, _mm512_set1_epi32(0xFF_0000)) as u64) << j;
            j += 16;
            if likely(j >= 64 || valid >> j == 0) {
                break;
            }
        }
        // The one after the last isn't among them.
        let last = 63 - valid.leading_zeros() as usize;
        let end = *cx.buf.add(*cx.idx.add(i + last + 1) as usize).sub(1) == b'"';
        let ends = ends >> 1 & valid >> 1 | (end as u64) << last;
        Block::with(cx, i, blank, string).and(string ^ ends)
    }
    /// The same for a value of at most 64 bytes whose last entry is `end`, and which has no escapes. This
    /// looks at the text itself, which is faster than looking up what is at each position.
    #[inline(always)]
    unsafe fn of_text(cx: &Cx, i: usize, end: usize) -> Block {
        let from = *cx.idx.add(i) as usize;
        let t = load(cx.buf.add(from));
        let quotes = _mm512_cmpeq_epi8_mask(t, splat(b'"'));
        let inside = super::scan::parity(quotes);
        let marks = super::scan::marks(t) & !inside;
        let (open, close) = (quotes & inside, quotes & !inside);
        // Every string has to be all there is between two delimiters.
        let within = low(*cx.idx.add(end) as usize + 1 - from);
        let joined = (open & !(marks << 1) | close << 1 & !marks) & within;
        let by_mark = |x: u64| _pext_u64(x >> 1, marks);
        Block::with(cx, i, by_mark(marks), by_mark(open)).and((joined != 0) as u64)
    }
    fn and(self, wrong: u64) -> Block {
        Block { wrong: self.wrong | wrong, ..self }
    }
    /// Given after which delimiters there is nothing or a string before the next one.
    #[inline(always)]
    unsafe fn with(cx: &Cx, i: usize, blank: u64, string: u64) -> Block {
        let k = cx.kinds.add(i);
        let (v, next, later) = (load(k), load(k.add(1)), load(k.add(2)));
        let table = |t: &'static [u8; 64]| load(t.as_ptr());
        let may = _mm512_mask_permutexvar_epi8(_mm512_permutexvar_epi8(v, table(&FOLLOW.text)), blank, v, table(&FOLLOW.blank));
        let wrong = _mm512_testn_epi8_mask(may, _mm512_permutexvar_epi8(next, table(&FOLLOW.bit)));
        let is = |v, c| _mm512_cmpeq_epi8_mask(v, splat(c));
        let (colon, comma) = (is(v, b':'), is(next, b','));
        // Whether that comma is followed by a key, and so in an object. What is before it has to be of the
        // same opinion. Here for commas after strings and numbers.
        let key = is(later, b':');
        let wrong = wrong | is(next, b':') & !string | comma & !blank & (colon ^ key);
        Block {
            v,
            string,
            plain: !(blank | string),
            wrong,
            colon,
            to_member: comma & key | is(next, b'}'),
            before: k.sub((i != 0) as usize),
        }
    }
    /// The same for brackets after brackets, and for commas after them: whether an opening one comes
    /// after a colon, and whether a closing one is followed by something that belongs in an object.
    #[inline(always)]
    unsafe fn member(&self, open: u64, close: u64) -> u64 {
        let before = self.colon << 1 | (*self.before == b':') as u64;
        open & before | close & self.to_member
    }
    /// Adds the entries after what has to be a number to a list.
    #[inline(always)]
    unsafe fn list_plain(&self, i: usize, valid: u64, to: &mut *mut u32) {
        let m = self.plain & valid;
        let mut j = 0;
        loop {
            let at = _mm512_add_epi32(
                _mm512_set1_epi32((i + j + 1) as i32),
                _mm512_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15),
            );
            let some = (m >> j) as u16;
            _mm512_storeu_si512(*to as *mut _, _mm512_maskz_compress_epi32(some, at));
            *to = to.add(some.count_ones() as usize);
            j += 16;
            if likely(j >= 64 || valid >> j == 0) {
                break;
            }
        }
    }
}

/// Checks one value, which begins at entry `first`. It is known to end somewhere, and to have no more
/// than 64 bytes if `SHORT`.
#[inline(always)]
unsafe fn value<const SHORT: bool>(cx: &Cx, first: usize, plain: &mut *mut u32) -> bool {
    // A pair of brackets whose first is in an earlier block, by level: whether there is one, and its two
    // bits. (Only used, and only cleared, if there is more than one block.)
    let mut half = [std::mem::MaybeUninit::<[u8; 3]>::uninit(); 128];
    let mut depth = _mm512_setzero_si512();
    let mut i = first;
    let end = loop {
        let v = load(cx.kinds.add(i));
        let (x, open, close) = depths(v, &mut depth);
        let end = _mm512_cmple_epi8_mask(x, _mm512_setzero_si512());
        // Up to the first of those, which closes it.
        let all = end ^ end.wrapping_sub(1);
        let last = if end != 0 { all ^ all >> 1 } else { 0 };
        let b = if SHORT { Block::of_text(cx, i, i + end.trailing_zeros() as usize) } else { Block::new(cx, i, all) };
        b.list_plain(i, all ^ last, plain);
        cx.count((b.string & (all ^ last)).count_ones() as usize);
        let mut bad = b.wrong & (all ^ last);
        // (What is around the value isn't part of it.)
        let outer = last | (i == first) as u64;
        let member = b.member(open, close) & !outer;
        let curly = _mm512_test_epi8_mask(v, splat(0x20));
        let level = _mm512_mask_add_epi8(x, close, x, splat(1));
        let mut left = (open | close) & all;
        let several = !SHORT && (end == 0 || i != first);
        if unlikely(several && i == first) {
            half.fill(std::mem::MaybeUninit::new([0; 3]));
        }
        let mut l = 1;
        while left != 0 {
            let m = _mm512_mask_cmpeq_epi8_mask(left, level, splat(l as u8));
            left ^= m;
            let (mut a, mut b) = (_pext_u64(curly, m), _pext_u64(member, m));
            if unlikely(several) {
                // The first may be the other half of a pair, and the last may wait for its own.
                let h = &mut *(half.as_mut_ptr().add(l & 127) as *mut [u8; 3]);
                a = a << h[0] | h[1] as u64;
                b = b << h[0] | h[2] as u64;
                let n = m.count_ones() + h[0] as u32;
                let odd = n & 1;
                *h = [odd as u8, (a >> (n - odd)) as u8 & odd as u8, (b >> (n - odd)) as u8 & odd as u8];
                a = _bzhi_u64(a, n - odd);
                b = _bzhi_u64(b, n - odd);
            }
            bad |= ((a ^ a >> 1) | (b ^ b >> 1)) & 0x5555_5555_5555_5555;
            l += 1;
            if unlikely(l > 128) {
                return false;
            }
        }
        if bad != 0 {
            return false;
        }
        if SHORT || likely(end != 0) {
            break i + end.trailing_zeros() as usize;
        }
        i += 64;
    };
    escapes_between(cx, first, end)
}

/// Checks the escapes between two entries.
#[inline(always)]
unsafe fn escapes_between(cx: &Cx, first: usize, end: usize) -> bool {
    let (from, to) = (*cx.idx.add(first) as usize, *cx.idx.add(end) as usize);
    !cx.any_backslash || !scan::maybe_escaped(cx.escapes, from, to) || escapes_ok(cx.buf.add(from), to - from)
}

/// Checks the escapes in the whole message.
#[inline(never)]
pub(crate) unsafe fn all_escapes_ok(cx: &Cx) -> bool {
    let blocks = (*cx.idx.add(cx.entries + 1) as usize).div_ceil(64);
    let marked = |b: usize| b < blocks && *cx.escapes.add(b / 64) >> (b % 64) & 1 != 0;
    let mut b = 0;
    while b < blocks {
        let word = *cx.escapes.add(b / 64) >> (b % 64);
        if word == 0 {
            b = (b | 63) + 1;
            continue;
        }
        b += word.trailing_zeros() as usize;
        // An escape that goes on in the next block has that one marked too. So none has begun before
        // the first of several in a row.
        let first = b;
        while marked(b) {
            b += 1;
        }
        if !escapes_ok(cx.buf.add(64 * first), 64 * (b - first)) {
            return false;
        }
    }
    true
}

/// Checks that before each of the entries from `p` to `end` there is a number, `true`, `false` or `null`.
#[inline(always)]
pub(crate) unsafe fn numbers(cx: &Cx, first: *mut u32, end: *mut u32) -> bool {
    if first == end {
        return true;
    }
    // Eight at a time, and in the last eight some can be there twice.
    let last = *end.sub(1);
    for i in 0..7 {
        end.add(i).write(last);
    }
    let mut p = first;
    let mut ok = true;
    while p < end {
        // The positions before and after each.
        let at = _mm512_i32gather_epi64::<4>(_mm256_loadu_si256(p as *const _), cx.idx.sub(1) as *const i64);
        let before = _mm512_cvtepi64_epi32(at);
        let after = _mm512_cvtepi64_epi32(_mm512_srli_epi64::<32>(at));
        if unlikely(!num::eight_plain(cx.buf, before, after)) {
            for i in 0..8 {
                let k = *p.add(i) as usize;
                let (from, to) = ((*cx.idx.add(k - 1)).wrapping_add(1) as usize, *cx.idx.add(k) as usize);
                ok &= num::is_plain(cx.buf.add(from), to - from);
            }
        }
        p = p.add(8);
    }
    ok
}
