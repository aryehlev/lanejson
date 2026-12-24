//! Messages of up to 128 bytes that are objects with up to eight members, all of them scalars.
//!
//! For those it takes longer to write things down and to load them again than to do something with them. So
//! here the text and everything known about it stays in registers: all members are found at once, and all of
//! their keys are looked up at once. After that there is only one loop, in which their values are converted.
//!
//! Messages often have the same keys in the same order as one before. So what has been found out about those is
//! kept, and if the keys are the same again nothing has to be looked up.
//!
//! Whatever doesn't fit in here, or isn't right, is left to the usual way.

use super::scan::{blanks, marks, parity};
use crate::de::{unlikely, unwanted, Cx};
use crate::scan::{Joints, Moved};
use crate::schema::Lane;
use core::arch::x86_64::*;
use std::cell::UnsafeCell;

/// The longest message.
pub(crate) const LONGEST: usize = 128;
/// Members it may have.
const MEMBERS: usize = 8;

/// What there is to know about a field, from the lowest bit on: its lane, its number, the length of its key
/// with a quote and a half, and its offset.
const NUMBER: u32 = 8;
const LEN: u32 = 16;
const OFFSET: u32 = 32;
/// The lane of what isn't a plain scalar. (No type has this one.)
const NONE: u8 = 255;

/// The fields of a struct.
#[repr(C, align(64))]
pub(crate) struct Tiny {
    /// By a hash of its key, the number of the only one that it can be, from 1 on.
    slots: [u8; 64],
    /// By that number, the first and the last eight bytes of `"key"` (or all, if there are fewer), and the rest.
    first: [u64; ROOM],
    last: [u64; ROOM],
    rest: [u64; ROOM],
    mul: u64,
    required: u64,
    /// Keys that there were together before, by a hash of their lengths.
    shapes: UnsafeCell<[Shape; SHAPES]>,
}
const ROOM: usize = 16;
const SHAPES: usize = 16;

/// Reads a value, given the places before and after it and where it goes.
type Single = unsafe fn(&Cx<'static>, u64, *mut u8) -> bool;

/// The keys of a message, one after the other, and what is to be done with their values.
#[repr(C, align(64))]
#[derive(Clone, Copy)]
struct Shape {
    /// The first and the last eight bytes of each, the former combined with the lengths.
    first: [u64; MEMBERS],
    last: [u64; MEMBERS],
    calls: [(Single, usize); MEMBERS],
    members: usize,
}

/// Checks the value of a key that isn't a field.
unsafe fn other(cx: &Cx<'static>, span: u64, _: *mut u8) -> bool {
    if cx.strict {
        unwanted(cx, span)
    } else {
        (span >> 32) as u32 - span as u32 >= 2
    }
}

/// Bits of the product that make up a slot start here.
const SHIFT: u32 = 26;

/// The first and the last eight bytes of a key with its quotes, and its length.
fn parts(name: &[u8]) -> (u64, u64, u64) {
    let t = [b"\"", name, b"\""].concat();
    let word = |t: &[u8]| t.iter().take(8).rev().fold(0, |w, &c| w << 8 | c as u64);
    (word(&t), word(&t[t.len().saturating_sub(8)..]), t.len() as u64)
}

/// One name of a field.
pub(crate) struct Name<'a> {
    pub name: &'a [u8],
    /// None if it isn't a plain scalar.
    pub lane: Option<u8>,
    pub number: u8,
    pub offset: u32,
}
impl Tiny {
    /// `None` if there are too many fields, or if they are of a kind that isn't dealt with here.
    pub fn new(names: &[Name], required: u64) -> Option<Box<Tiny>> {
        if names.len() >= ROOM || required >> crate::de::FEW != 0 {
            return None;
        }
        let all: Vec<_> = names.iter().map(|f| parts(f.name)).collect();
        if all.iter().any(|p| p.2 > 16) {
            return None;
        }
        // (No message has more members than there may be, so this isn't taken for one that there was.)
        let none = Shape { first: [0; MEMBERS], last: [0; MEMBERS], calls: [(other, 0); MEMBERS], members: usize::MAX };
        let mut t = Box::new(Tiny {
            slots: [0; 64],
            first: [!0; ROOM],
            last: [0; ROOM],
            rest: [0; ROOM],
            mul: 0,
            required,
            shapes: UnsafeCell::new([none; SHAPES]),
        });
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..10_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            t.mul = x >> 32 | 1;
            t.slots = [0; 64];
            let place = |t: &mut Tiny, i: usize| {
                let (a, b, n) = all[i];
                let slot = (((a >> 8 ^ b >> 24 ^ (n + 1)) & 0xFFFF_FFFF) * t.mul >> SHIFT) as usize % 64;
                std::mem::replace(&mut t.slots[slot], i as u8 + 1) == 0
            };
            if (0..all.len()).all(|i| place(&mut t, i)) {
                for (i, (f, &(a, b, n))) in names.iter().zip(&all).enumerate() {
                    (t.first[i + 1], t.last[i + 1]) = (a, b);
                    t.rest[i + 1] =
                        f.lane.unwrap_or(NONE) as u64 | (f.number as u64) << NUMBER | (n + 1) << LEN | (f.offset as u64) << OFFSET;
                }
                return Some(t);
            }
        }
        None
    }
}

#[inline(always)]
unsafe fn splat(x: u64) -> __m512i {
    _mm512_set1_epi64(x as i64)
}
#[inline(always)]
unsafe fn byte(x: u8) -> __m512i {
    _mm512_set1_epi8(x as i8)
}
const fn count_from(first: u8) -> [u8; 64] {
    let mut a = [0; 64];
    let mut i = 0;
    while i < 64 {
        a[i] = first.wrapping_add(i as u8);
        i += 1;
    }
    a
}
#[repr(C, align(64))]
struct Constants {
    low: [u8; 64],
    high: [u8; 64],
    /// The marks of an object with so many members.
    shapes: [[u8; 32]; MEMBERS + 2],
    /// For each of eight keys, which byte says where it begins or ends, and which ones to take from there.
    first: [u8; 64],
    last: [u8; 64],
    after: [u8; 64],
    before: [u8; 64],
    /// Moves the second byte of each eight to the fifth.
    apart: [u8; 64],
}
static CONSTANTS: Constants = {
    let mut c = Constants {
        low: count_from(0),
        high: count_from(64),
        shapes: [[0; 32]; MEMBERS + 2],
        first: [0; 64],
        last: [0; 64],
        after: [0; 64],
        before: [0; 64],
        apart: [0x80; 64],
    };
    let mut n = 1;
    while n <= MEMBERS {
        c.shapes[n][0] = b'{';
        let mut i = 0;
        while i < n {
            c.shapes[n][2 * i + 1] = b':';
            c.shapes[n][2 * i + 2] = if i + 1 < n { b',' } else { b'}' };
            i += 1;
        }
        n += 1;
    }
    // (What comes after the last one would have to be empty.)
    c.shapes[0][0] = 1;
    c.shapes[MEMBERS + 1][0] = 1;
    let mut i = 0;
    while i < 64 {
        c.first[i] = (i & !7) as u8 % 16;
        c.last[i] = c.first[i] + 1;
        c.after[i] = i as u8 % 8 + 1;
        c.before[i] = (i as u8 % 8).wrapping_sub(8);
        if i % 4 == 0 {
            c.apart[i] = i as u8 % 16 / 8 * 8 + i as u8 % 8 / 4;
        }
        i += 1;
    }
    c
};

/// Reads `input`, which has between one and [`LONGEST`] bytes, into the struct at `dst`. Returns none if this
/// isn't the way to do that, and otherwise whether it has worked. (If not, some of it may have been written.)
///
/// `cx` is only used for conversions. Unless they have to be `kept` in the input, strings can be borrowed from the
/// copy of the text that is made there. `last` is for remembering whether the last message had whitespace.
#[inline(always)]
pub(crate) unsafe fn read(
    cx: &mut Cx<'static>,
    tiny: &Tiny,
    lanes: *const Lane,
    input: &[u8],
    dst: *mut u8,
    last: &mut Last,
    kept: bool,
) -> Option<bool> {
    if !last.spaced {
        let r = if input.len() <= 64 {
            read_blocks::<false, false>(cx, tiny, lanes, input, dst, last, kept)
        } else {
            read_blocks::<true, false>(cx, tiny, lanes, input, dst, last, kept)
        };
        if !matches!(r, Err(true)) {
            return r.ok();
        }
        last.spaced = true;
    }
    without_spaces(cx, tiny, lanes, input, dst, last, kept)
}
/// What is remembered of the last message.
pub(crate) struct Last {
    /// There was whitespace.
    spaced: bool,
    /// And this is where.
    moved: [Moved; 2 + 16],
}
impl Last {
    pub fn new() -> Last {
        Last { spaced: false, moved: [Moved { keep: 0, to: 0, from: 0 }; 18] }
    }
}
/// The same for a message that may have whitespace.
#[inline(never)]
unsafe fn without_spaces(
    cx: &mut Cx<'static>,
    tiny: &Tiny,
    lanes: *const Lane,
    input: &[u8],
    dst: *mut u8,
    last: &mut Last,
    kept: bool,
) -> Option<bool> {
    let r = if input.len() <= 64 {
        read_blocks::<false, true>(cx, tiny, lanes, input, dst, last, kept)
    } else {
        read_blocks::<true, true>(cx, tiny, lanes, input, dst, last, kept)
    };
    cx.moved = None;
    r.ok()
}

/// The same for one block of 64 bytes, or `TWO`, and for those that may have whitespace or that must not. If this
/// isn't the right way it fails, and says whether that may be because there is whitespace.
#[inline(always)]
unsafe fn read_blocks<const TWO: bool, const SPACED: bool>(
    cx: &mut Cx<'static>,
    tiny: &Tiny,
    lanes: *const Lane,
    input: &[u8],
    dst: *mut u8,
    last: &mut Last,
    kept: bool,
) -> Result<bool, bool> {
    let c = &CONSTANTS;
    let load = |p: &[u8; 64]| _mm512_load_si512(p.as_ptr() as *const _);
    let mut len = input.len();
    let p = input.as_ptr() as *const i8;
    // What there is of each block. Bytes after the end are zero.
    let some = [if TWO { !0 } else { _bzhi_u64(!0, len as u32) }, if TWO { _bzhi_u64(!0, len as u32 - 64) } else { 0 }];
    let mut v0 = if TWO { _mm512_loadu_epi8(p) } else { _mm512_maskz_loadu_epi8(some[0], p) };
    let mut v1 = if TWO { _mm512_maskz_loadu_epi8(some[1], p.wrapping_add(64)) } else { v0 };
    let v = [v0, v1];
    macro_rules! each {
        (|$i:ident| $f:expr) => {
            [
                {
                    const $i: usize = 0;
                    $f
                },
                if TWO {
                    const $i: usize = 1;
                    $f
                } else {
                    0
                },
            ]
        };
    }
    let mut quotes = each!(|I| _mm512_cmpeq_epi8_mask(v[I], byte(b'"')));
    let first = parity(quotes[0]);
    let mut strings = [first, if TWO { parity(quotes[1]) ^ ((first as i64) >> 63) as u64 } else { 0 }];
    // Nothing below the space may be there at all, and neither may one outside of strings (or only with `SPACED`).
    // Everything else is in ASCII, and without a backslash.
    let low = each!(|I| _mm512_mask_cmplt_epu8_mask(some[I], v[I], byte(b' '))
        | if SPACED { 0 } else { _mm512_cmpeq_epi8_mask(v[I], byte(b' ')) & !strings[I] });
    let odd = each!(|I| _mm512_cmpeq_epi8_mask(v[I], byte(b'\\')) | _mm512_movepi8_mask(v[I]));
    // (This never takes a zero for a mark.)
    let mut m = each!(|I| marks(v[I]) & !strings[I]);
    if SPACED {
        let blank = each!(|I| blanks(v[I]) & !strings[I]);
        last.spaced = blank[0] | blank[1] != 0;
        let mut joints = Joints { run: false, text: 0 };
        let mut joined = joints.step(!(blank[0] | m[0]), blank[0]) & some[0];
        if TWO {
            joined |= joints.step(!(blank[1] | m[1]), blank[1]) & some[1];
        }
        if unlikely(low[0] & !blank[0] | low[1] & !blank[1] | odd[0] | odd[1] | joined != 0) {
            return Err(false);
        }
        let keep = [some[0] & !blank[0], some[1] & !blank[1]];
        let (n, more) = (keep[0].count_ones(), keep[1].count_ones());
        len = (n + more) as usize;
        v0 = _mm512_maskz_compress_epi8(keep[0], v0);
        let pack = |x: [u64; 2]| {
            let a = _pext_u64(x[0], keep[0]);
            if TWO {
                let both = a as u128 | (_pext_u64(x[1], keep[1]) as u128) << n;
                [both as u64, (both >> 64) as u64]
            } else {
                [a, 0]
            }
        };
        (quotes, strings, m) = (pack(quotes), pack(strings), pack(m));
        if TWO {
            // The second part goes right after the first.
            let b = _mm512_maskz_compress_epi8(keep[1], v1);
            v0 = _mm512_mask_expand_epi8(v0, !_bzhi_u64(!0, n), b);
            let i = _mm512_add_epi8(load(&c.low), byte(64 - n as u8));
            v1 = _mm512_maskz_permutexvar_epi8(_bzhi_u64(!0, (n + more).saturating_sub(64)), i, b);
        }
        if kept {
            let moved = last.moved.as_mut_ptr();
            Moved::set(moved, 0, keep[0], 0);
            Moved::set(moved, 64, keep[1], n as usize);
            Moved::finish(moved, 2);
            cx.moved = Some(moved);
        } else {
            cx.src = cx.buf;
        }
        if unlikely(len == 0) {
            return Err(false);
        }
    } else if unlikely(low[0] | low[1] | odd[0] | odd[1] != 0) {
        return Err(odd[0] | odd[1] == 0);
    }
    let n = m[0].count_ones();
    let count = if TWO { n + m[1].count_ones() } else { n } as usize;
    // The marks, and where they are.
    let both = |a: __m512i, b: __m512i| {
        let mut x = _mm512_maskz_compress_epi8(m[0], a);
        if TWO {
            x = _mm512_mask_expand_epi8(x, !_bzhi_u64(!0, n), _mm512_maskz_compress_epi8(m[1], b));
        }
        _mm512_castsi512_si256(x)
    };
    let kinds = both(v0, v1);
    let places = both(load(&c.low), load(&c.high));
    let members = (count / 2).min(MEMBERS + 1);
    let shape = _mm256_load_si256(c.shapes.as_ptr().add(members) as *const _);
    let shape = _mm256_cmpneq_epi8_mask(kinds, shape);
    // The first and the last byte are the brackets, and every string has a mark on both sides.
    let (open, close) = (each!(|I| quotes[I] & strings[I]), each!(|I| quotes[I] & !strings[I]));
    let up = |x: [u64; 2]| [x[0] << 1, x[1] << 1 | x[0] >> 63];
    let (marked, closed) = (up(m), up(close));
    let mut wrong = open[0] & !marked[0] | closed[0] & !m[0] | (m[0] & 1 ^ 1);
    if TWO {
        wrong |= open[1] & !marked[1] | closed[1] & !m[1];
        wrong |= if SPACED { ((m[0] as u128 | (m[1] as u128) << 64) >> (len - 1)) as u64 } else { m[1] >> (len - 65) } ^ 1;
    } else {
        wrong |= m[0] >> (len - 1) ^ 1;
    }
    if unlikely(shape as u64 | wrong != 0) {
        return Err(false);
    }

    // Where each key begins and ends, and its first and last eight bytes. If there are fewer, the others are
    // cut off.
    let two = _mm512_cvtepu16_epi64(_mm256_castsi256_si128(places));
    let pick = |from: &[u8; 64], which: &[u8; 64]| {
        let i = _mm512_add_epi8(_mm512_shuffle_epi8(two, load(from)), load(which));
        if TWO {
            _mm512_permutex2var_epi8(v0, i, v1)
        } else {
            _mm512_permutexvar_epi8(i, v0)
        }
    };
    let (a, b) = (pick(&c.first, &c.after), pick(&c.last, &c.before));
    let len = _mm512_sub_epi64(_mm512_srli_epi64::<8>(two), _mm512_and_si512(two, splat(0xFF)));
    let cut = _mm512_slli_epi64::<3>(_mm512_subs_epu16(splat(9), len));
    let a = _mm512_and_si512(a, _mm512_srlv_epi64(splat(!0), cut));
    let b = _mm512_srlv_epi64(b, cut);

    // Whether that is what there was the last time, going by the lengths.
    let valid = _bzhi_u32(0xFF, members as u32) as u8;
    let lens = _mm_cvtsi128_si64(_mm512_maskz_cvtepi64_epi8(valid, len)) as u64;
    let shapes = tiny.shapes.get() as *mut Shape;
    let shape = shapes.add((lens.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 60) as usize);
    let mixed = _mm512_xor_si512(a, len);
    let first = _mm512_mask_cmpneq_epi64_mask(valid, mixed, _mm512_load_si512((*shape).first.as_ptr() as *const _));
    let last = _mm512_mask_cmpneq_epi64_mask(valid, b, _mm512_load_si512((*shape).last.as_ptr() as *const _));
    if unlikely(first | last != 0 || (*shape).members != members) && !look_up(tiny, lanes, shape, a, b, len, members) {
        return Err(false);
    }

    _mm512_storeu_si512(cx.buf as *mut _, v0);
    if TWO {
        _mm512_storeu_si512(cx.buf.add(64) as *mut _, v1);
    }
    // For each value the places before and after it.
    let mut spans = [0u64; 8];
    let ends = _mm_alignr_epi8::<1>(_mm256_extracti128_si256::<1>(places), _mm256_castsi256_si128(places));
    _mm512_storeu_si512(spans.as_mut_ptr() as *mut _, _mm512_shuffle_epi8(_mm512_cvtepu16_epi64(ends), load(&c.apart)));
    let mut k = 0;
    loop {
        let (single, offset) = *(*shape).calls.get_unchecked(k);
        if unlikely(!single(cx, *spans.get_unchecked(k), dst.add(offset))) {
            return Ok(false);
        }
        k += 1;
        if k == members {
            return Ok(true);
        }
    }
}

/// Looks up the keys of a message and writes down what they are in `shape`. Returns whether they can be read in
/// this way.
#[inline(never)]
unsafe fn look_up(tiny: &Tiny, lanes: *const Lane, shape: *mut Shape, a: __m512i, b: __m512i, len: __m512i, members: usize) -> bool {
    let load = |p: &[u64]| _mm512_load_si512(p.as_ptr() as *const _);
    let x = _mm512_ternarylogic_epi64::<0x96>(_mm512_srli_epi64::<8>(a), _mm512_srli_epi64::<24>(b), len);
    let h = _mm512_srli_epi64::<SHIFT>(_mm512_mul_epu32(x, splat(tiny.mul)));
    let i = _mm512_maskz_permutexvar_epi8(0x0101_0101_0101_0101, h, _mm512_load_si512(tiny.slots.as_ptr() as *const _));
    let get = |t: &[u64; ROOM]| _mm512_permutex2var_epi64(load(&t[..8]), i, load(&t[8..]));
    let rest = get(&tiny.rest);
    // a & (b ^ c), and a | (b ^ c)
    let bad = _mm512_ternarylogic_epi64::<0x28>(splat(0xFFFF << LEN), _mm512_slli_epi64::<LEN>(len), rest);
    let bad = _mm512_ternarylogic_epi64::<0xF6>(bad, a, get(&tiny.first));
    let bad = _mm512_ternarylogic_epi64::<0xF6>(bad, b, get(&tiny.last));
    let known = _mm512_testn_epi64_mask(bad, bad);
    // Every key has to begin with a quote.
    let quoted = _mm512_cmpeq_epi64_mask(_mm512_and_si512(a, splat(0xFF)), splat(b'"' as u64));
    let mut each = [0u64; 8];
    _mm512_storeu_si512(each.as_mut_ptr() as *mut _, rest);

    let shape = &mut *shape;
    shape.members = usize::MAX;
    let mut seen = 0;
    for (k, &f) in each.iter().enumerate().take(members) {
        if known >> k & 1 == 0 {
            if quoted >> k & 1 == 0 {
                return false;
            }
            shape.calls[k] = (other, 0);
            continue;
        }
        let bit = 1 << (f >> NUMBER & 0xFF);
        if f as u8 == NONE || seen & bit != 0 {
            return false;
        }
        seen |= bit;
        shape.calls[k] = ((*lanes.add(f as u8 as usize)).single, (f >> OFFSET) as usize);
    }
    if tiny.required & !seen != 0 {
        return false;
    }
    _mm512_store_si512(shape.first.as_mut_ptr() as *mut _, _mm512_xor_si512(a, len));
    _mm512_store_si512(shape.last.as_mut_ptr() as *mut _, b);
    shape.members = members;
    true
}
