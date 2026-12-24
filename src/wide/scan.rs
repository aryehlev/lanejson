//! The scan with AVX-512.
//!
//! All instructions that move bytes around or compare them, and those between the kinds of registers,
//! compete for one execution port, and everything else for the few registers there are for what is carried from
//! one block to the next. So this is written to need few of either: about 55 instructions for 64 bytes.

use crate::de::unlikely;
use crate::scan::*;
use core::arch::x86_64::*;

#[inline(always)]
unsafe fn splat(x: u8) -> __m512i {
    _mm512_set1_epi8(x as i8)
}
#[inline(always)]
unsafe fn load(p: *const u8) -> __m512i {
    _mm512_loadu_si512(p as *const _)
}
#[inline(always)]
unsafe fn equal(v: __m512i, x: u8) -> u64 {
    _mm512_cmpeq_epi8_mask(v, splat(x))
}
/// The brackets, commas and colons, also those in strings.
#[inline(always)]
pub unsafe fn marks(v: __m512i) -> u64 {
    // simdjson's classification: look up the one byte that is wanted for each
    // value of the low four bits, and compare. Setting bit 5 folds [ ] onto { }
    // and changes neither colon nor comma. The filler only equals itself if its
    // low bits are those of another entry.
    const MARKS: [u8; 16] = [0xF1, 0, 0, 0, 0, 0, 0, 0, 0, 0, b':', b'{', b',', b'}', 0, 0];
    let folded = _mm512_or_si512(v, _mm512_set1_epi8(0x20));
    _mm512_cmpeq_epi8_mask(folded, _mm512_shuffle_epi8(table(&MARKS), v))
}
/// The whitespace, also that in strings.
#[inline(always)]
pub(crate) unsafe fn blanks(v: __m512i) -> u64 {
    const BLANKS: [u8; 16] = [b' ', 16, 16, 16, 16, 16, 16, 16, 16, b'\t', b'\n', 16, 16, b'\r', 16, 16];
    let all = _mm512_broadcast_i32x4(_mm_loadu_si128(BLANKS.as_ptr() as *const _));
    _mm512_cmpeq_epi8_mask(v, _mm512_shuffle_epi8(all, v))
}
/// Bit i of the result is the parity of bits 0..=i.
#[inline(always)]
pub(crate) unsafe fn parity(x: u64) -> u64 {
    let v = _mm_clmulepi64_si128::<0>(_mm_cvtsi64_si128(x as i64), _mm_set1_epi8(-1));
    _mm_cvtsi128_si64(v) as u64
}
/// `x`, moved up by one, with what was cut off from the one before.
#[inline(always)]
fn up(x: u64, before: u64) -> u64 {
    x << 1 | before >> 63
}
static IDENT: [u8; 64] = {
    let mut a = [0; 64];
    let mut i = 0;
    while i < 64 {
        a[i] = i as u8;
        i += 1;
    }
    a
};

/// What is carried from one block to the next.
#[derive(Clone, Copy)]
struct State {
    /// Entries so far.
    n: usize,
    /// All ones while inside a string.
    inside: u64,
    /// The marks and the closing quotes in the last block. (Only the last bit counts.)
    marks: u64,
    close: u64,
    /// Not zero if there was a string that doesn't have a mark on both sides. Only for `JOIN`.
    joined: u64,
    /// Unescaped quotes. Only without `JOIN`.
    quotes: usize,
    /// The first byte of the next block is escaped.
    escaped: u64,
    /// The first bit says that the last block ended in a string that has a backslash in it, the last bit that
    /// it ended with one, and whitespace after it if any.
    dirty: u64,
    any_backslash: bool,
    odd_key: bool,
    /// The lowest value of any byte.
    min: __m512i,
    /// Whether the text is valid UTF-8 so far.
    utf8: Utf8,
}

impl State {
    /// Looks for strings with a backslash that are followed by a colon, maybe with whitespace in between.
    /// (As keys, those are only recognized by what they mean, not by what they look like.)
    #[inline(always)]
    fn find_odd_keys(&mut self, backslash: u64, strings: u64, quotes: u64, colons: u64, blank: u64) {
        // Every string is a run of ones. A one added somewhere in a run is carried to the first zero after
        // it, which is where the closing quote is. (A second one in the same run changes nothing about that.)
        let (sum, over) = strings.overflowing_add(backslash);
        let (sum, over2) = sum.overflowing_add(self.dirty & 1);
        let ends = sum & !strings & quotes;
        // Whitespace after that is skipped in the same way.
        let after = ends << 1 | self.dirty >> 63;
        let (sum, over3) = (after & blank).overflowing_add(blank);
        self.odd_key |= (sum | after) & !blank & colons != 0;
        self.dirty = (over | over2) as u64 | (ends >> 63 | over3 as u64) << 63;
    }
    /// Notes that there is a backslash between `from` and `to` in the copy, which are at most 64 bytes.
    #[inline(always)]
    unsafe fn note_escape(&mut self, to: &Output, from: usize, until: usize) {
        if !self.any_backslash {
            self.any_backslash = true;
            core::ptr::write_bytes(to.escapes, 0, to.words);
        }
        let (a, b) = (from / 64, until / 64);
        *to.escapes.add(a / 64) |= 1 << (a % 64);
        *to.escapes.add(b / 64) |= 1 << (b % 64);
    }
}

/// Writes the positions of the bits in `m`, counted from `at`, and what is at those in `v`. After them come
/// more of `end` and 0, so many that there are at least 16 if this is the last block.
#[inline(always)]
unsafe fn write(to: &Output, n: usize, at: __m512i, v: __m512i, m: u64, end: Option<usize>) {
    let ident = _mm512_loadu_si512(IDENT.as_ptr() as *const _);
    let (idx, count) = (to.idx.add(n), m.count_ones());
    let all = match end {
        Some(end) => _mm512_mask_compress_epi8(splat(end as u8), m, ident),
        None => _mm512_maskz_compress_epi8(m, ident),
    };
    _mm512_storeu_si512(to.kinds.add(n) as *mut _, _mm512_maskz_compress_epi8(m, v));
    let put = |i: usize, x: __m128i| _mm512_storeu_si512(idx.add(i) as *mut _, _mm512_add_epi32(_mm512_cvtepu8_epi32(x), at));
    put(0, _mm512_castsi512_si128(all));
    if count > 16 || end.is_some() {
        put(16, _mm512_extracti32x4_epi32::<1>(all));
        if unlikely(count > 32) || end.is_some() && count > 16 {
            put(32, _mm512_extracti32x4_epi32::<2>(all));
            put(48, _mm512_extracti32x4_epi32::<3>(all));
            if let Some(end) = end {
                _mm512_storeu_si512(idx.add(64) as *mut _, _mm512_add_epi32(_mm512_set1_epi32(end as i32), at));
            }
        }
    }
    if end.is_some() {
        _mm512_storeu_si512(to.kinds.add(n + 64) as *mut _, _mm512_setzero_si512());
    }
}

type Failed = (ScanError, usize);

/// What the later passes will need is fetched on the way, so many pieces per block.
struct Fetch<'a> {
    pieces: &'a [crate::ahead::Piece],
    next: usize,
    per_block: usize,
}
impl Fetch<'_> {
    #[inline(always)]
    fn until(&mut self, end: usize) {
        while self.next < end.min(self.pieces.len()) {
            self.pieces[self.next].fetch();
            self.next += 1;
        }
    }
    #[inline(always)]
    fn some(&mut self) {
        self.until(self.next + self.per_block);
    }
}

/// Goes over blocks in which there is nothing unusual: no backslash, only ASCII, no whitespace outside of strings
/// and not too many marks. In most messages that is so for nearly all. Returns where the first one starts
/// that is different or isn't complete.
///
/// (This is all by itself because the compiler has too many other things to keep in registers otherwise.)
#[inline(never)]
unsafe fn usual<const JOIN: bool, const FETCH: bool>(
    src: *const u8,
    len: usize,
    i: usize,
    state: &mut State,
    to: &Output,
    ahead: &mut Fetch,
) -> usize {
    if len - i < 64 {
        return i;
    }
    let ident = _mm512_loadu_si512(IDENT.as_ptr() as *const _);
    let mut at = _mm512_set1_epi32(i as i32);
    let step = _mm512_set1_epi32(64);
    let mut min = state.min;
    let mut p = src.add(i);
    // How far away the copy is.
    let copy = (to.text as usize).wrapping_sub(src as usize);
    let mut kinds = to.kinds.add(state.n);
    let mut idx = to.idx.add(state.n);
    let mut inside = state.inside;
    // Whether the last byte of the last block was a mark, or a closing quote.
    let (mut mark, mut close) = (state.marks >> 63, state.close >> 63);
    let mut joined = if JOIN { state.joined } else { state.quotes as u64 };
    let end = src.add(len - 63);
    while p < end {
        if FETCH {
            ahead.some();
        }
        prefetch(p.wrapping_add(AHEAD));
        let v = load(p);
        _mm512_storeu_si512((p as usize).wrapping_add(copy) as *mut _, v);
        let quotes = equal(v, b'"');
        let odd = _cvtmask64_u64(_kor_mask64(_mm512_cmpeq_epi8_mask(v, splat(b'\\')), _mm512_movepi8_mask(v)));
        let strings = parity(quotes) ^ inside;
        let low = _mm512_cmple_epu8_mask(v, splat(b' '));
        let m = marks(v) & !strings;
        let size = m.count_ones() as usize;
        if unlikely(odd | low & !strings != 0) || unlikely(size > 32) {
            break;
        }
        if JOIN {
            let closes = quotes & !strings;
            joined |= quotes & strings & !(m << 1 | mark) | (closes << 1 | close) & !m;
            (mark, close) = (m >> 63, closes >> 63);
        } else {
            joined += quotes.count_ones() as u64;
        }
        inside = (strings as i64 >> 63) as u64;
        min = _mm512_min_epu8(min, v);
        let all = _mm512_maskz_compress_epi8(m, ident);
        _mm512_storeu_si512(kinds as *mut _, _mm512_maskz_compress_epi8(m, v));
        _mm512_storeu_si512(idx as *mut _, _mm512_add_epi32(_mm512_cvtepu8_epi32(_mm512_castsi512_si128(all)), at));
        if size > 16 {
            _mm512_storeu_si512(idx.add(16) as *mut _, _mm512_add_epi32(_mm512_cvtepu8_epi32(_mm512_extracti32x4_epi32::<1>(all)), at));
        }
        kinds = kinds.add(size);
        idx = idx.add(size);
        at = _mm512_add_epi32(at, step);
        p = p.add(64);
    }
    state.min = min;
    state.n = kinds.offset_from(to.kinds) as usize;
    state.inside = inside;
    if JOIN {
        (state.marks, state.close, state.joined) = (mark << 63, close << 63, joined);
    } else {
        let next = p.offset_from(src) as usize;
        if next != i {
            // (This is only looked at if there is whitespace.)
            state.marks = ((*to.idx.add(state.n - 1) as usize + 1 == next) as u64) << 63;
        }
        state.quotes = joined as usize;
    }
    p.offset_from(src) as usize
}

/// The longest message for [`brief`].
pub(crate) const BRIEF: usize = 1 << 16;
/// Goes over a message of up to [`BRIEF`] bytes in which there is nothing unusual: no backslash, only ASCII, and no whitespace
/// outside of strings. If there is something else this returns 0, and if something is wrong as well. If not, it is the number of
/// entries. (That is also done with `JOIN`.)
///
/// That there is a space outside of strings only shows if it is next to one. Others end up in what should be a number or nothing at
/// all, and will be found there.
#[inline(always)]
pub(crate) unsafe fn brief(src: *const u8, len: usize, to: &Output) -> usize {
    let ident = load(IDENT.as_ptr());
    let zero = _mm512_setzero_si512();
    *to.idx = u32::MAX;
    *to.kinds = 0;
    let (mut n, mut i) = (1, 0);
    let (mut inside, mut mark, mut close, mut joined) = (0u64, 1u64, 0u64, 0u64);
    let (mut any, mut min, mut slash) = (zero, splat(0xFF), splat(0xFF));
    let mut at = zero;
    macro_rules! block {
        ($v:expr, $end:expr) => {{
            let v = $v;
            any = _mm512_or_si512(any, v);
            min = _mm512_min_epu8(min, v);
            slash = _mm512_min_epu8(slash, _mm512_xor_si512(v, splat(b'\\')));
            let quotes = equal(v, b'"');
            let strings = parity(quotes) ^ inside;
            let m = marks(v) & !strings | $end;
            let closes = quotes & !strings;
            joined |= quotes & strings & !(m << 1 | mark) | (closes << 1 | close) & !m;
            (mark, close) = (m >> 63, closes >> 63);
            inside = (strings as i64 >> 63) as u64;
            let size = m.count_ones() as usize;
            let all = _mm512_maskz_compress_epi8(m, ident);
            _mm512_storeu_si512(to.kinds.add(n) as *mut _, _mm512_maskz_compress_epi8(m, v));
            let put =
                |i: usize, x: __m128i| _mm512_storeu_si512(to.idx.add(n + i) as *mut _, _mm512_add_epi32(_mm512_cvtepu8_epi32(x), at));
            put(0, _mm512_castsi512_si128(all));
            if size > 16 {
                put(16, _mm512_extracti32x4_epi32::<1>(all));
                if unlikely(size > 32) {
                    put(32, _mm512_extracti32x4_epi32::<2>(all));
                    put(48, _mm512_extracti32x4_epi32::<3>(all));
                }
            }
            n += size;
        }};
    }
    while i + 64 <= len {
        let v = load(src.add(i));
        _mm512_storeu_si512(to.text.add(i) as *mut _, v);
        block!(v, 0);
        at = _mm512_add_epi32(at, _mm512_set1_epi32(64));
        i += 64;
    }
    // The rest, which may be nothing, and the end.
    let some = _bzhi_u64(!0, (len - i) as u32);
    let v = _mm512_maskz_loadu_epi8(some, src.add(i) as *const i8);
    _mm512_storeu_si512(to.text.add(i) as *mut _, v);
    let last = n;
    block!(_mm512_mask_mov_epi8(splat(b'x'), some, v), some + 1);
    let _ = (mark, close);
    // (See `write` and `run` for what comes after it.)
    *to.kinds.add(n - 1) = 0;
    _mm512_storeu_si512(to.idx.add(n) as *mut _, _mm512_set1_epi32(len as i32));
    _mm512_storeu_si512(to.kinds.add(last + 64) as *mut _, zero);
    for j in 1..4 {
        _mm512_storeu_si512(to.text.add(i + 64 * j) as *mut _, zero);
    }
    let odd = _mm512_cmplt_epu8_mask(min, splat(b' ')) | _mm512_testn_epi8_mask(slash, slash) | _mm512_movepi8_mask(any);
    if unlikely(odd | joined | inside != 0) {
        return 0;
    }
    n - 2
}

/// The longest message for [`brief`].

/// See [`Output`] for what this produces. With `JOIN` it also makes sure that every string is all
/// there is between two brackets, commas or colons. (There is a cheaper way to do that, but only if
/// all strings are looked at later.)
#[inline(always)]
pub(crate) unsafe fn scan<const JOIN: bool>(src: *const u8, len: usize, to: Output) -> Result<ScanInfo, Failed> {
    if crate::de::likely(to.fetch.len() == 0) {
        run::<JOIN, false>(src, len, &to)
    } else {
        run::<JOIN, true>(src, len, &to)
    }
}
#[inline(never)]
unsafe fn run<const JOIN: bool, const FETCH: bool>(src: *const u8, len: usize, to: &Output) -> Result<ScanInfo, Failed> {
    let zero = _mm512_setzero_si512();
    let mut st = State {
        n: 1,
        inside: 0,
        marks: 1 << 63,
        close: 0,
        joined: 0,
        quotes: 0,
        escaped: 0,
        dirty: 0,
        any_backslash: false,
        odd_key: false,
        min: splat(0xFF),
        utf8: Utf8::new(),
    };
    *to.idx = u32::MAX;
    *to.kinds = 0;

    // The input is often not in the nearest caches yet, and messages are too short
    // for the hardware to catch on before most of the misses have happened.
    let mut j = 0;
    while j < len.min(AHEAD) {
        prefetch(src.add(j));
        j += 64;
    }
    let pieces = &*to.fetch;
    let mut ahead = Fetch { pieces, next: 0, per_block: pieces.len().div_ceil((len / 64).max(1)) };

    let mut i = 0;
    let (mut length, mut spaced) = (len, false);
    // Where there is one block with something unusual in it there are often more.
    let mut calm = true;
    loop {
        if calm && st.escaped | st.dirty | st.utf8.high == 0 {
            i = usual::<JOIN, FETCH>(src, len, i, &mut st, to, &mut ahead);
        }
        if FETCH {
            ahead.some();
        }
        let left = len - i;
        let last = left < 64;
        // The end of the text counts as a mark. What comes after it is filled up with a letter.
        let (v, plain, end) = if !last {
            prefetch(src.wrapping_add(i + AHEAD));
            let v = load(src.add(i));
            (v, v, 0)
        } else {
            let some = _bzhi_u64(!0, left as u32);
            let v = _mm512_maskz_loadu_epi8(some, src.add(i) as *const i8);
            (_mm512_mask_mov_epi8(splat(b'x'), some, v), v, 1u64 << left)
        };
        _mm512_storeu_si512(to.text.add(i) as *mut _, plain);
        let mut quotes = equal(v, b'"');
        let backslash = equal(v, b'\\');
        let mut escaped = 0;
        let rough = backslash | st.escaped | st.dirty != 0;
        calm = !rough;
        if unlikely(rough) {
            escaped = st.escaped;
            quotes &= !escaped_mask(backslash, &mut escaped);
        }
        if quotes == 0 && st.inside != 0 && !last {
            // All of this is in a string.
            if rough {
                st.escaped = escaped;
                if backslash != 0 {
                    st.dirty = 1;
                    st.note_escape(to, i, i);
                }
            }
            (st.marks, st.close) = (0, 0);
        } else {
            // The bytes in strings, from their opening quotes up to, not including, their closing ones.
            let strings = parity(quotes) ^ st.inside;
            let low = _mm512_cmple_epu8_mask(v, splat(b' '));
            if unlikely(low & !strings != 0) {
                spaced = true;
                break;
            }
            let m = marks(v) & !strings | end;
            if unlikely(rough) {
                if backslash & !strings != 0 {
                    return Err((ScanError::Stray, i + (backslash & !strings).trailing_zeros() as usize));
                }
                st.escaped = escaped;
                st.find_odd_keys(backslash, strings, quotes, equal(v, b':'), 0);
                if backslash != 0 {
                    st.note_escape(to, i, i);
                }
            }
            let close = quotes & !strings;
            if JOIN {
                // Before every opening quote and after every closing one there is a mark, or the beginning or
                // end of the text. So every string is all there is between two marks, and what begins with a
                // quote is a string and nothing else.
                st.joined |= quotes & strings & !up(m, st.marks) | up(close, st.close) & !m;
            } else {
                st.quotes += quotes.count_ones() as usize;
            }
            (st.marks, st.close) = (m, close);
            st.inside = (strings as i64 >> 63) as u64;
            write(to, st.n, _mm512_set1_epi32(i as i32), plain, m, last.then_some(left));
            st.n += m.count_ones() as usize;
        }
        st.min = _mm512_min_epu8(st.min, v);
        st.utf8.add(src, len, i, v);
        if last {
            break;
        }
        i += 64;
    }
    if FETCH {
        ahead.until(pieces.len());
    }
    if unlikely(spaced) {
        length = if to.moved.is_null() {
            without_spaces::<false, JOIN>(src, len, i, &mut st, to)?
        } else {
            without_spaces::<true, JOIN>(src, len, i, &mut st, to)?
        };
        i = length & !63;
    }
    // NUL never matches a key and ends every run of digits. (After the last block of the text there is some
    // already.)
    for j in 1..4 {
        _mm512_storeu_si512(to.text.add(i + 64 * j) as *mut _, zero);
    }

    let back = |at: usize| if spaced { origin(core::slice::from_raw_parts(src, len), at) } else { at };
    if unlikely(st.inside != 0) {
        return Err((ScanError::Unterminated, back(length)));
    }
    if unlikely(JOIN && st.joined != 0) {
        return Err((ScanError::Stray, back(first_joint(core::slice::from_raw_parts(to.text, length)))));
    }
    if unlikely(_mm512_cmplt_epu8_mask(st.min, splat(0x20)) != 0) {
        // Nothing below 0x21 was outside strings, so it is inside one.
        let at = core::slice::from_raw_parts(to.text, length).iter().position(|&c| c < 0x20);
        return Err((ScanError::ControlCharacter, back(at.unwrap_or(length))));
    }
    let suspicious = unlikely(!st.utf8.good());
    Ok(ScanInfo {
        len: length,
        // The end of the input is an entry already, the first sentinel.
        entries: st.n - 2,
        quotes: st.quotes,
        any_backslash: st.any_backslash,
        odd_key: st.odd_key,
        suspicious,
        spaced,
    })
}

/// UTF-8 validation by the method of Keiser and Lemire, for blocks that need it.
#[derive(Clone, Copy)]
struct Utf8 {
    /// Not zero if anything was wrong.
    bad: __m512i,
    /// The high bits of the last block.
    high: u64,
}
impl Utf8 {
    #[inline(always)]
    unsafe fn new() -> Self {
        Utf8 { bad: _mm512_setzero_si512(), high: 0 }
    }
    /// Whether that was all right, after the last block has been added.
    #[inline(always)]
    unsafe fn good(self) -> bool {
        _mm512_test_epi8_mask(self.bad, self.bad) == 0
    }
    /// Checks the block at `i`, which is `v`. The last one has something else than text at the end, and all of that
    /// is ASCII. So it shows if a character is cut off there.
    #[inline(always)]
    unsafe fn add(&mut self, src: *const u8, len: usize, i: usize, v: __m512i) {
        // The block after is checked too, as that is where it shows if a
        // character has been cut off.
        let high = _mm512_movepi8_mask(v);
        if unlikely(high | self.high != 0) {
            self.check(src, len, i, v);
        }
        self.high = high;
    }
    // (Always inlined, as a call would push everything in registers to memory.)
    #[inline(always)]
    unsafe fn check(&mut self, src: *const u8, len: usize, i: usize, v: __m512i) {
        const SHORT: u8 = 1 << 0; // a lead byte or ASCII where a continuation is due
        const LONG: u8 = 1 << 1; // a continuation that isn't due
        const OVER3: u8 = 1 << 2;
        const LARGE: u8 = 1 << 3;
        const SURR: u8 = 1 << 4;
        const OVER2: u8 = 1 << 5;
        const OVER4: u8 = 1 << 6; // and too large, by more
        const TWO: u8 = 1 << 7;
        const CARRY: u8 = SHORT | LONG | TWO;
        const HIGH1: [u8; 16] = [
            LONG,
            LONG,
            LONG,
            LONG,
            LONG,
            LONG,
            LONG,
            LONG,
            TWO,
            TWO,
            TWO,
            TWO,
            SHORT | OVER2,
            SHORT,
            SHORT | OVER3 | SURR,
            SHORT | LARGE | OVER4,
        ];
        const LOW1: [u8; 16] = {
            let mut t = [CARRY | LARGE | OVER4; 16];
            t[0] = CARRY | OVER3 | OVER2 | OVER4;
            t[1] = CARRY | OVER2;
            t[2] = CARRY;
            t[3] = CARRY;
            t[4] = CARRY | LARGE;
            t[13] = CARRY | LARGE | OVER4 | SURR;
            t
        };
        const HIGH2: [u8; 16] = {
            let mut t = [SHORT; 16];
            t[8] = LONG | OVER2 | TWO | OVER3 | OVER4;
            t[9] = LONG | OVER2 | TWO | OVER3 | LARGE;
            t[10] = LONG | OVER2 | TWO | SURR | LARGE;
            t[11] = t[10];
            t
        };
        let nibble = _mm512_set1_epi8(15);
        let high = |x| _mm512_and_si512(_mm512_srli_epi16::<4>(x), nibble);
        // The bytes that are one, two and three places before each.
        let moved = |by: usize| {
            if i != 0 {
                let some = _bzhi_u64(!0, (len - i + by).min(64) as u32);
                _mm512_maskz_loadu_epi8(some, src.add(i - by) as *const i8)
            } else {
                _mm512_maskz_expand_epi8(!0 << by, v)
            }
        };
        let prev1 = moved(1);
        let special = _mm512_and_si512(
            _mm512_and_si512(
                _mm512_shuffle_epi8(table(&HIGH1), high(prev1)),
                _mm512_shuffle_epi8(table(&LOW1), _mm512_and_si512(prev1, nibble)),
            ),
            _mm512_shuffle_epi8(table(&HIGH2), high(v)),
        );
        let third = _mm512_subs_epu8(moved(2), _mm512_set1_epi8(0xE0u8.wrapping_sub(0x80) as i8));
        let fourth = _mm512_subs_epu8(moved(3), _mm512_set1_epi8(0xF0u8.wrapping_sub(0x80) as i8));
        let due = _mm512_and_si512(_mm512_or_si512(third, fourth), _mm512_set1_epi8(0x80u8 as i8));
        self.bad = _mm512_or_si512(self.bad, _mm512_xor_si512(due, special));
    }
}

#[inline(always)]
unsafe fn table(t: &'static [u8; 16]) -> __m512i {
    _mm512_broadcast_i32x4(_mm_loadu_si128(t.as_ptr() as *const _))
}

/// The whitespace and the brackets, commas and colons, also those in strings.
#[inline(always)]
unsafe fn specials(v: __m512i) -> u64 {
    // They all differ in their lowest six bits. So looking up those tells which one it would have to be. (The
    // others are compared with something that has other ones.)
    static WHICH: [u8; 64] = {
        let mut t = [0xFF; 64];
        t[63] = 0;
        let all = b" \t\n\r{}[],:";
        let mut i = 0;
        while i < all.len() {
            t[all[i] as usize & 63] = all[i];
            i += 1;
        }
        t
    };
    _mm512_cmpeq_epi8_mask(v, _mm512_permutexvar_epi8(v, load(WHICH.as_ptr())))
}

/// The same as `usual` for messages with whitespace, which is left out. Returns where the first block starts
/// that is different, and where the next byte goes.
#[inline(never)]
unsafe fn usual_spaced<const MOVED: bool, const JOIN: bool>(
    src: *const u8,
    len: usize,
    i: usize,
    next: usize,
    state: &mut State,
    joints: &mut Joints,
    to: &Output,
) -> (usize, usize) {
    if len - i < 64 {
        return (i, next);
    }
    let ident = _mm512_loadu_si512(IDENT.as_ptr() as *const _);
    let mut min = state.min;
    let mut p = src.add(i);
    let mut text = to.text.add(next);
    let mut kinds = to.kinds.add(state.n);
    let mut idx = to.idx.add(state.n);
    let mut inside = state.inside;
    // Whether the last block ended in text, in whitespace after text, and with a closing quote.
    let (mut last_text, mut run, mut close) = (joints.text, joints.run as u8, state.close >> 63);
    let mut joined = if JOIN { state.joined } else { state.quotes as u64 };
    let end = src.add(len - 63);
    while p < end {
        prefetch(p.wrapping_add(AHEAD));
        let v = load(p);
        let quotes = equal(v, b'"');
        let odd = _cvtmask64_u64(_kor_mask64(_mm512_cmpeq_epi8_mask(v, splat(b'\\')), _mm512_movepi8_mask(v)));
        let strings = parity(quotes) ^ inside;
        let special = specials(v) & !strings;
        let low = _mm512_cmple_epu8_mask(v, splat(b' '));
        let (blank, m) = (special & low, special & !low);
        // Where the byte before is text. See `Joints` for the rest.
        let after = !(special << 1 | last_text ^ 1);
        let mut sum = 0;
        let over = _addcarry_u64(run, after & blank, blank, &mut sum);
        let apart = sum & !special;
        let size = m.count_ones() as usize;
        if unlikely(odd | apart != 0) || unlikely(size > 32) {
            break;
        }
        let keep = !blank;
        let kept = keep.count_ones() as usize;
        let place = text.offset_from(to.text) as usize;
        if JOIN {
            let closes = quotes & !strings;
            joined |= quotes & strings & after | (closes << 1 | close) & !special;
            close = closes >> 63;
        } else {
            joined += quotes.count_ones() as u64;
        }
        run = over;
        last_text = !special >> 63;
        inside = (strings as i64 >> 63) as u64;
        if MOVED {
            Moved::set(to.moved, p.offset_from(src) as usize, keep, place);
        }
        min = _mm512_mask_min_epu8(min, keep, min, v);
        let rest = _mm512_maskz_compress_epi8(keep, v);
        _mm512_storeu_si512(text as *mut _, rest);
        let entries = _pext_u64(m, keep);
        let all = _mm512_maskz_compress_epi8(entries, ident);
        _mm512_storeu_si512(kinds as *mut _, _mm512_maskz_compress_epi8(entries, rest));
        let at = _mm512_set1_epi32(place as i32);
        _mm512_storeu_si512(idx as *mut _, _mm512_add_epi32(_mm512_cvtepu8_epi32(_mm512_castsi512_si128(all)), at));
        if size > 16 {
            _mm512_storeu_si512(idx.add(16) as *mut _, _mm512_add_epi32(_mm512_cvtepu8_epi32(_mm512_extracti32x4_epi32::<1>(all)), at));
        }
        kinds = kinds.add(size);
        idx = idx.add(size);
        text = text.add(kept);
        p = p.add(64);
    }
    *joints = Joints { text: last_text, run: run != 0 };
    state.min = min;
    state.n = kinds.offset_from(to.kinds) as usize;
    state.inside = inside;
    if JOIN {
        (state.close, state.joined) = (close << 63, joined);
    } else {
        state.quotes = joined as usize;
    }
    (p.offset_from(src) as usize, text.offset_from(to.text) as usize)
}

/// Continues at `from`, leaving out the whitespace. Returns the length of the copy.
#[inline(never)]
unsafe fn without_spaces<const MOVED: bool, const JOIN: bool>(
    src: *const u8,
    len: usize,
    from: usize,
    state: &mut State,
    to: &Output,
) -> Result<usize, Failed> {
    // The compiler can only keep this in registers if nobody else has a pointer to it.
    let mut st = *state;
    if MOVED {
        for b in 0..from / 64 {
            Moved::set(to.moved, 64 * b, !0, 64 * b);
        }
    }
    let mut joints = Joints { run: false, text: !(st.marks >> 63) & 1 };
    // Where the next byte goes.
    let mut n = from;
    let mut i = from;
    loop {
        if st.escaped | st.dirty | st.utf8.high == 0 {
            (i, n) = usual_spaced::<MOVED, JOIN>(src, len, i, n, &mut st, &mut joints, to);
        }
        let left = len - i;
        let last = left < 64;
        let (v, valid) = if !last {
            prefetch(src.wrapping_add(i + AHEAD));
            (load(src.add(i)), !0)
        } else {
            let some = _bzhi_u64(!0, left as u32);
            (_mm512_mask_loadu_epi8(splat(b'x'), some, src.add(i) as *const i8), some)
        };
        let mut quotes = equal(v, b'"');
        let backslash = equal(v, b'\\');
        let rough = backslash | st.escaped | st.dirty != 0;
        if unlikely(rough) {
            quotes &= !escaped_mask(backslash, &mut st.escaped);
        }
        let strings = parity(quotes) ^ st.inside;
        if unlikely(rough && backslash & !strings != 0) {
            return Err((ScanError::Stray, i + (backslash & !strings).trailing_zeros() as usize));
        }
        let blank = blanks(v) & !strings;
        let m = marks(v) & !strings & valid;
        let (text, before) = (!(blank | m) & valid, joints.text << 63);
        let joined = joints.step(text, blank);
        if unlikely(joined != 0) {
            return Err((ScanError::Stray, i + joined.trailing_zeros() as usize));
        }
        let keep = !blank & valid;
        if MOVED {
            Moved::set(to.moved, i, keep, n);
        }
        let kept = keep.count_ones() as usize;
        let rest = _mm512_maskz_compress_epi8(keep, v);
        _mm512_storeu_si512(to.text.add(n) as *mut _, rest);
        // (Whitespace would be taken for control characters.)
        st.min = _mm512_mask_min_epu8(st.min, keep, st.min, v);
        st.utf8.add(src, len, i, v);
        let close = quotes & !strings;
        if unlikely(rough) {
            st.find_odd_keys(backslash, strings, quotes, equal(v, b':'), blank);
            if backslash != 0 {
                st.note_escape(to, n, n + kept);
            }
        }
        let mut entries = _pext_u64(m, keep);
        if last {
            // The end of the text counts as an entry.
            entries |= 1 << kept;
        }
        if JOIN {
            // What isn't separated by whitespace isn't text right next to a string either.
            st.joined |= quotes & strings & up(text, before) | up(close, st.close) & text;
            st.close = close;
        } else {
            st.quotes += quotes.count_ones() as usize;
        }
        st.inside = (strings as i64 >> 63) as u64;
        write(to, st.n, _mm512_set1_epi32(n as i32), rest, entries, last.then_some(kept));
        st.n += entries.count_ones() as usize;
        n += kept;
        i += 64;
        if last {
            break;
        }
    }
    if MOVED {
        Moved::finish(to.moved, len / 64 + 1);
    }
    // (Of the last block written there may be anything after the end, but only up to there.)
    *state = st;
    let n = n;
    for j in 0..2 {
        _mm512_storeu_si512(to.text.add(n + 64 * j) as *mut _, _mm512_setzero_si512());
    }
    Ok(n)
}
