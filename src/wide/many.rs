//! Conversion of eight scalars of one type at once, with AVX-512.
//!
//! What differs from one to the next, such as how many digits there are, is only data here. So there is
//! nothing to predict, and one group of eight takes as long as any other. If there are fewer, the last one is
//! converted several times.

use crate::de::{single, unlikely, Cx, FromJson};
use crate::num;
use crate::queue::{Tokens, CHUNK, IDENT, ROOM};
use crate::schema::Lane;
use core::arch::x86_64::*;
use std::cell::Cell;
use std::mem;
use std::ptr;

#[inline(always)]
unsafe fn splat(x: u64) -> __m512i {
    _mm512_set1_epi64(x as i64)
}

/// The next eight tokens: the positions before and just after each.
#[inline(always)]
unsafe fn spans(cx: &Cx, order: *const u16) -> (__m512i, __m512i) {
    let i = _mm512_cvtepu16_epi64(_mm_loadu_si128(order as *const _));
    let spans = _mm512_i64gather_epi64::<8>(i, ptr::addr_of!((*cx.queue).spans) as *const i64);
    (_mm512_and_si512(spans, splat(0xFFFF_FFFF)), _mm512_srli_epi64::<32>(spans))
}
/// The same if they are next to each other, but only `some`. The last of those takes the place of all others, as it does
/// in `order`.
#[inline(always)]
unsafe fn spans_from<const DIRECT: bool>(cx: &Cx, order: *const u16, some: u8) -> (__m512i, __m512i) {
    if !DIRECT {
        return spans(cx, order);
    }
    let spans = _mm512_loadu_si512(ptr::addr_of!((*cx.queue).spans).cast::<u64>().add(*order as usize) as *const _);
    let spans = _mm512_mask_permutexvar_epi64(spans, !some, splat(some.count_ones() as u64 - 1), spans);
    (_mm512_and_si512(spans, splat(0xFFFF_FFFF)), _mm512_srli_epi64::<32>(spans))
}
#[inline(always)]
unsafe fn target<T>(cx: &Cx, order: *const u16, i: usize) -> *mut T {
    *ptr::addr_of!((*cx.queue).dsts).cast::<*mut T>().add(*order.add(i) as usize)
}
/// Which of eight pieces of text are `null`, given their last four characters and lengths.
#[inline(always)]
unsafe fn nulls(last: __m512i, n: __m512i) -> __mmask8 {
    let four = _mm512_cmpeq_epi64_mask(n, splat(4));
    _mm512_mask_cmpeq_epi64_mask(four, last, splat(u32::from_le_bytes(*b"null") as u64))
}

/// Converts all of them, eight at a time with `group`, which says for which of them that didn't work. Those are
/// converted one by one. (Only for types that don't own anything.)
#[inline(always)]
unsafe fn groups<'de, T: FromJson<'de>>(cx: &Cx<'de>, which: Tokens, group: impl Fn(*const u16, u8) -> u8) -> bool {
    debug_assert!(!mem::needs_drop::<T>());
    let mut i = 0;
    while i < which.n {
        let order = which.order.add(i);
        let left = _bzhi_u32(0xFF, (which.n - i).min(8) as u32) as u8;
        let odd = group(order, left) & left;
        if unlikely(odd != 0) && !one_by_one::<T>(cx, order, odd) {
            for k in i..which.n {
                target::<T>(cx, which.order, k).write(T::empty());
            }
            return false;
        }
        i += 8;
    }
    true
}
#[inline(never)]
unsafe fn one_by_one<'de, T: FromJson<'de>>(cx: &Cx<'de>, order: *const u16, odd: u8) -> bool {
    (0..8).filter(|i| odd >> i & 1 != 0).all(|i| {
        let i = *order.add(i) as usize;
        single::<T>(cx, (*cx.queue).spans[i], (*cx.queue).dsts[i])
    })
}

static LEAST: [u64; 16] = {
    let mut t = [0; 16];
    let mut i = 1;
    let mut x = 1;
    while i < 16 {
        x *= 10;
        t[i] = x;
        i += 1;
    }
    t
};

/// Unsigned integers up to `max`, or null.
pub(crate) unsafe fn uints<'de, T: FromJson<'de>>(cx: &Cx<'de>, which: Tokens, max: u64) -> bool {
    groups::<T>(cx, which, |order, some| uint_group::<T>(cx, spans(cx, order), some, max, |i| target::<T>(cx, order, i)))
}
/// Eight pieces of text as numbers.
struct Digits {
    v: __m512i,
    /// Which of them aren't, or not in the usual way.
    odd: u8,
    /// Their lengths and last eight characters.
    n: __m512i,
    last: __m512i,
}
/// Reads up to 8 digits, or 16 if they can be `LONG`.
#[inline(always)]
unsafe fn digits<const LONG: bool>(cx: &Cx, (before, end): (__m512i, __m512i)) -> Digits {
    // The number of digits, less one.
    let n = _mm512_sub_epi64(end, _mm512_add_epi64(before, splat(2)));
    // The characters that end with the last digit, without those before the first.
    let text = |to: usize| _mm512_i64gather_epi64::<1>(end, cx.buf.sub(to) as *const i64);
    let digits = |text, all: u64| {
        let cut = _mm512_slli_epi64::<3>(_mm512_subs_epu16(splat(all - 1), n));
        _mm512_and_si512(_mm512_xor_si512(text, _mm512_set1_epi8(0x30)), _mm512_sllv_epi64(splat(!0), cut))
    };
    // Pairs, fours and eights.
    let value = |w| {
        let x = _mm512_maddubs_epi16(w, _mm512_set1_epi16(0x010A));
        let x = _mm512_madd_epi16(x, _mm512_set1_epi32(0x0001_0064));
        _mm512_add_epi64(_mm512_mul_epu32(x, splat(10_000)), _mm512_srli_epi64::<32>(x))
    };
    let over = |w| _mm512_subs_epu8(w, _mm512_set1_epi8(9));
    let last = text(8);
    let w = digits(last, 8);
    let (mut v, mut bad) = (value(w), over(w));
    if LONG {
        let w = digits(text(16), 16);
        v = _mm512_add_epi64(v, _mm512_mul_epu32(value(w), splat(100_000_000)));
        bad = _mm512_or_si512(bad, over(w));
    }
    // With a leading zero a number is smaller than its length allows.
    let table = |i| _mm512_loadu_si512(LEAST.as_ptr().add(i) as *const _);
    let least = _mm512_permutex2var_epi64(table(0), n, table(8));
    let odd =
        _mm512_test_epi64_mask(bad, bad) | _mm512_cmpgt_epu64_mask(n, splat(if LONG { 15 } else { 7 })) | _mm512_cmplt_epu64_mask(v, least);
    Digits { v, odd, n: _mm512_add_epi64(n, splat(1)), last }
}
#[inline(always)]
unsafe fn uint_group<'de, T: FromJson<'de>>(cx: &Cx<'de>, at: (__m512i, __m512i), some: u8, max: u64, to: impl Fn(usize) -> *mut T) -> u8 {
    let mut d = digits::<false>(cx, at);
    // (Most are short, and that is all there is in most messages.)
    if max > 99_999_999 && unlikely(_mm512_cmpgt_epu64_mask(d.n, splat(8)) & some != 0) {
        d = digits::<true>(cx, at);
    }
    let odd = d.odd | _mm512_cmpgt_epu64_mask(d.v, splat(max));
    let null = if T::NULLABLE { nulls(_mm512_srli_epi64::<32>(d.last), d.n) } else { 0 };
    let mut out = [0u64; 8];
    _mm512_storeu_si512(out.as_mut_ptr() as *mut _, d.v);
    let put = |i: usize| to(i).write(if T::NULLABLE && null >> i & 1 != 0 { T::empty() } else { T::from_uint(out[i]) });
    (put(0), put(1), put(2), put(3), put(4), put(5), put(6), put(7));
    odd & !null
}

/// Eight pieces of text as numbers that don't have to be integers.
struct Floats {
    v: __m512d,
    /// Which of them aren't, or not in a way that is handled here.
    odd: u8,
    n: __m512i,
    last: __m512i,
}
/// Powers of ten, for up to 31 digits after the point: exactly (up to 22), their first 64 bits, and what they do to the
/// exponent.
struct Powers {
    exact: [f64; 32],
    first: [u64; 32],
    exponent: [i64; 32],
}
static POWERS: Powers = {
    let mut t = Powers { exact: [0.0; 32], first: [0; 32], exponent: [0; 32] };
    let mut i = 0;
    while i < 32 {
        if i < 23 {
            t.exact[i] = num::POW10F[i];
        }
        t.first[i] = num::POWERS[60 - i].0;
        t.exponent[i] = (217_706 * -(i as i64) >> 16) + 63 + 1023 - 1;
        i += 1;
    }
    t
};
/// One of the first 24, or of all if there are `MANY`.
#[inline(always)]
unsafe fn power<const MANY: bool>(t: *const __m512i, i: __m512i) -> __m512i {
    let first = _mm512_permutex2var_epi64(_mm512_loadu_si512(t), i, _mm512_loadu_si512(t.add(1)));
    let high = _mm512_cmpgt_epu64_mask(i, splat(15));
    if MANY {
        return _mm512_mask_mov_epi64(
            first,
            high,
            _mm512_permutex2var_epi64(_mm512_loadu_si512(t.add(2)), i, _mm512_loadu_si512(t.add(3))),
        );
    }
    _mm512_mask_permutexvar_epi64(first, high, i, _mm512_loadu_si512(t.add(2)))
}
/// What numbers were like lately, if there was something to be dealt with in them: more than 16 characters, and an
/// exponent.
pub(crate) const LONGER: u8 = 1;
pub(crate) const EXPONENT: u8 = 2;

/// Converts numbers of up to 16 characters, or 24 if they can be `LONG`, and none with an exponent unless they can have
/// one (`EXP`). They are correctly rounded.
#[inline(always)]
unsafe fn floats<const LONG: bool, const EXP: bool>(cx: &Cx, (before, end): (__m512i, __m512i)) -> Floats {
    let all = _mm512_sub_epi64(end, _mm512_add_epi64(before, splat(1)));
    let mut end = end;
    // By how much an exponent moves the point to the left, and which exponents are odd.
    let (mut left, mut odd_exponent, mut tail) = (_mm512_setzero_si512(), 0, end);
    if EXP {
        tail = _mm512_i64gather_epi64::<1>(end, cx.buf.sub(8) as *const i64);
        // An `e` with one to four characters after it, and how many those are.
        let e = _mm512_cmpeq_epi8_mask(_mm512_or_si512(tail, _mm512_set1_epi8(0x20)), _mm512_set1_epi8(b'e' as i8)) & 0x7878_7878_7878_7878;
        let e = _mm512_maskz_set1_epi8(e, 1);
        let has = _mm512_test_epi64_mask(e, e);
        let n = _mm512_srli_epi64::<3>(_mm512_lzcnt_epi64(e));
        let first = _mm512_and_si512(_mm512_srlv_epi64(tail, _mm512_sub_epi64(splat(64), _mm512_slli_epi64::<3>(n))), splat(0xFF));
        let minus = _mm512_cmpeq_epi64_mask(first, splat(b'-' as u64));
        let signed = minus | _mm512_cmpeq_epi64_mask(first, splat(b'+' as u64));
        let digits = _mm512_mask_sub_epi64(n, signed, n, splat(1));
        let digit = |x| _mm512_sub_epi64(x, splat(0x30));
        let ones = digit(_mm512_srli_epi64::<56>(tail));
        let two = _mm512_cmpeq_epi64_mask(digits, splat(2));
        let tens = _mm512_maskz_mov_epi64(two, digit(_mm512_and_si512(_mm512_srli_epi64::<48>(tail), splat(0xFF))));
        let nine = splat(9);
        odd_exponent = has
            & (_mm512_cmpgt_epu64_mask(_mm512_sub_epi64(digits, splat(1)), splat(1))
                | _mm512_cmpgt_epu64_mask(ones, nine)
                | _mm512_cmpgt_epu64_mask(tens, nine));
        let by = _mm512_add_epi64(ones, _mm512_mul_epu32(tens, splat(10)));
        left = _mm512_maskz_mov_epi64(has, by);
        left = _mm512_mask_sub_epi64(left, has & !minus, _mm512_setzero_si512(), by);
        end = _mm512_mask_sub_epi64(end, has, end, _mm512_add_epi64(n, splat(1)));
    }
    let text = _mm512_sub_epi64(end, _mm512_add_epi64(before, splat(1)));
    let first = _mm512_i64gather_epi64::<1>(before, cx.buf.add(1) as *const i64);
    let is = |v, c: u8| _mm512_cmpeq_epi64_mask(_mm512_and_si512(v, splat(0xFF)), splat(c as u64));
    // Without the sign.
    let minus = is(first, b'-');
    let n = _mm512_mask_sub_epi64(text, minus, text, splat(1));
    let first = _mm512_mask_srli_epi64::<8>(first, minus, first);
    // The characters that end with the last one, eight in each part, and zeros in place of those before the first.
    let zeros = _mm512_set1_epi8(0x30);
    let part = |to: u64| {
        let text = _mm512_i64gather_epi64::<1>(end, cx.buf.sub(to as usize) as *const i64);
        let cut = _mm512_slli_epi64::<3>(_mm512_subs_epu16(splat(to), n));
        (_mm512_and_si512(_mm512_xor_si512(text, zeros), _mm512_sllv_epi64(splat(!0), cut)), text)
    };
    let (a, last) = part(8);
    let (b, _) = part(16);
    let c = if LONG { part(24).0 } else { _mm512_setzero_si512() };
    // The first point in each part, as the lowest bit of its byte, and which have none.
    let point = |x: __m512i| {
        let m = _mm512_cmpeq_epi8_mask(x, _mm512_set1_epi8((b'.' ^ 0x30) as i8));
        let p = _mm512_maskz_mov_epi8(m, _mm512_set1_epi8(1));
        _mm512_and_si512(p, _mm512_sub_epi64(_mm512_setzero_si512(), p))
    };
    let (pa, pb, pc) = (point(a), point(b), if LONG { point(c) } else { _mm512_setzero_si512() });
    let some = |p| _mm512_test_epi64_mask(p, p);
    let (in_b, in_c) = (some(pb), if LONG { some(pc) } else { 0 });
    let in_a = some(pa) & !in_b & !in_c;
    let in_b = in_b & !in_c;
    let pointed = in_a | in_b | in_c;
    // How many digits come after it.
    let count = |p| _mm512_srli_epi64::<3>(_mm512_lzcnt_epi64(p));
    let after = _mm512_maskz_mov_epi64(in_a, count(pa));
    let after = _mm512_mask_add_epi64(after, in_b, count(pb), splat(8));
    let after = if LONG { _mm512_mask_add_epi64(after, in_c, count(pc), splat(16)) } else { after };
    // What is before the point moves up to where that was.
    let ones = splat(!0);
    let low = |x, p| _mm512_and_si512(x, _mm512_add_epi64(p, ones));
    let high = |x, p| _mm512_and_si512(x, _mm512_sub_epi64(_mm512_setzero_si512(), _mm512_slli_epi64::<8>(p)));
    let (low_a, high_a) = (_mm512_maskz_mov_epi64(!(in_b | in_c), low(a, pa)), _mm512_mask_mov_epi64(high(a, pa), in_b | in_c, a));
    let (low_b, high_b) = (_mm512_maskz_mov_epi64(!in_c, low(b, pb)), _mm512_mask_mov_epi64(high(b, pb), in_c, b));
    let (low_c, high_c) = if LONG { (low(c, pc), high(c, pc)) } else { (c, c) };
    let by = _mm512_maskz_mov_epi64(pointed, splat(8));
    let a = _mm512_or_si512(_mm512_shldv_epi64(low_a, low_b, by), high_a);
    let b = _mm512_or_si512(_mm512_shldv_epi64(low_b, low_c, by), high_b);
    let c = if LONG { _mm512_or_si512(_mm512_sllv_epi64(low_c, by), high_c) } else { c };
    let value = |w| {
        let x = _mm512_maddubs_epi16(w, _mm512_set1_epi16(0x010A));
        let x = _mm512_madd_epi16(x, _mm512_set1_epi32(0x0001_0064));
        _mm512_add_epi64(_mm512_mul_epu32(x, splat(10_000)), _mm512_srli_epi64::<32>(x))
    };
    let e8 = splat(100_000_000);
    let mut upper = value(b);
    let mut over = _mm512_max_epu8(a, b);
    if LONG {
        upper = _mm512_add_epi64(upper, _mm512_mul_epu32(value(c), e8));
        over = _mm512_max_epu8(over, c);
    }
    let m = _mm512_add_epi64(value(a), if LONG { _mm512_mullo_epi64(upper, e8) } else { _mm512_mul_epu32(upper, e8) });
    // There is a digit before and after the point, and nothing after a zero before it.
    let digits = _mm512_mask_sub_epi64(n, pointed, n, splat(1));
    let whole = _mm512_sub_epi64(digits, after);
    let odd = _mm512_cmpgt_epu8_mask(over, _mm512_set1_epi8(9));
    let odd = _mm512_test_epi64_mask(_mm512_movm_epi8(odd), ones)
        | _mm512_cmpgt_epu64_mask(_mm512_sub_epi64(n, splat(1)), splat(if LONG { 23 } else { 15 }))
        // (All of it has to fit into 64 bits.)
        | if LONG { _mm512_cmpgt_epu64_mask(upper, splat(u64::MAX / 100_000_000 - 1)) } else { 0 }
        | _mm512_testn_epi64_mask(whole, whole)
        | pointed & _mm512_testn_epi64_mask(after, after)
        | is(first, b'0') & _mm512_cmpgt_epu64_mask(whole, splat(1));
    let mut odd = odd;
    let mut after = after;
    let mut far = 0;
    if EXP {
        after = _mm512_add_epi64(after, left);
        // (Zero is zero, wherever the point is. But this isn't seen often.)
        far = _mm512_cmpgt_epu64_mask(after, splat(22));
        odd |= odd_exponent | _mm512_cmpgt_epu64_mask(after, splat(31)) | far & _mm512_testn_epi64_mask(m, m);
    }
    let mut v = _mm512_div_pd(_mm512_cvtepu64_pd(m), _mm512_castsi512_pd(power::<EXP>(POWERS.exact.as_ptr() as *const _, after)));
    let long = (_mm512_cmpgt_epu64_mask(m, splat(1 << 53)) | far) & !odd;
    // (If there was one there will be others.)
    if LONG || unlikely(long != 0) {
        let (x, unsure) = scale::<EXP>(m, after);
        v = _mm512_mask_mov_pd(v, long, x);
        odd |= long & unsure;
    }
    let sign = _mm512_maskz_mov_epi64(minus, splat(1 << 63));
    Floats { v: _mm512_xor_pd(v, _mm512_castsi512_pd(sign)), odd, n: all, last: if EXP { tail } else { last } }
}
/// The same as `scale` in `num.rs`, for digits after a point. Says for which of them this isn't enough to know.
#[inline(always)]
unsafe fn scale<const MANY: bool>(m: __m512i, after: __m512i) -> (__m512d, u8) {
    let zeros = _mm512_lzcnt_epi64(m);
    let a = _mm512_sllv_epi64(m, zeros);
    let b = power::<MANY>(POWERS.first.as_ptr() as *const _, after);
    let half = splat(0xFFFF_FFFF);
    let up = |x| _mm512_srli_epi64::<32>(x);
    let (a1, b1) = (up(a), up(b));
    let low = _mm512_mul_epu32(a, b);
    let mid = _mm512_add_epi64(_mm512_mul_epu32(a1, b), up(low));
    let more = _mm512_add_epi64(_mm512_mul_epu32(a, b1), _mm512_and_si512(mid, half));
    let top = _mm512_add_epi64(_mm512_add_epi64(_mm512_mul_epu32(a1, b1), up(mid)), up(more));
    let rest = _mm512_or_si512(_mm512_slli_epi64::<32>(more), _mm512_and_si512(low, half));
    let nine = splat(0x1FF);
    let unsure = _mm512_cmpeq_epi64_mask(_mm512_and_si512(top, nine), nine) | _mm512_cmple_epu64_mask(rest, splat(1));
    let one = splat(1);
    let up = _mm512_srli_epi64::<63>(top);
    let v = _mm512_srlv_epi64(top, _mm512_add_epi64(up, splat(9)));
    let v = _mm512_srli_epi64::<1>(_mm512_add_epi64(v, _mm512_and_si512(v, one)));
    let e = power::<MANY>(POWERS.exponent.as_ptr() as *const _, after);
    let e = _mm512_sub_epi64(_mm512_add_epi64(e, up), zeros);
    (_mm512_castsi512_pd(_mm512_add_epi64(_mm512_slli_epi64::<52>(e), v)), unsure)
}
/// Numbers that don't have to be integers, or null.
pub(crate) unsafe fn numbers<'de, T: FromJson<'de>>(cx: &Cx<'de>, which: Tokens) -> bool {
    groups::<T>(cx, which, |order, some| {
        let (v, null, odd) = float_group::<T>(cx, spans(cx, order), some, &(*cx.reg).numbers);
        let put =
            |i: usize| target::<T>(cx, order, i).write(if T::NULLABLE && null >> i & 1 != 0 { T::empty() } else { T::from_float(v[i]) });
        (put(0), put(1), put(2), put(3), put(4), put(5), put(6), put(7));
        odd & !null
    })
}
/// `like` is what they were like lately.
#[inline(always)]
unsafe fn float_group<'de, T: FromJson<'de>>(cx: &Cx<'de>, at: (__m512i, __m512i), some: u8, like: &Cell<u8>) -> ([f64; 8], u8, u8) {
    // (If some were long, others will be.)
    let mut f = match like.get() {
        0 => floats::<false, false>(cx, at),
        LONGER => floats::<true, false>(cx, at),
        _ => floats::<true, true>(cx, at),
    };
    if unlikely(f.odd & some != 0) && like.get() < LONGER | EXPONENT {
        f = again(cx, at, some, like, f);
    }
    let null = if T::NULLABLE { nulls(_mm512_srli_epi64::<32>(f.last), f.n) } else { 0 };
    let mut v = [0.0; 8];
    _mm512_storeu_pd(v.as_mut_ptr(), f.v);
    (v, null, f.odd)
}
/// The same once more, after some weren't numbers of the kind that was expected. Unless they aren't numbers at all.
#[inline(never)]
unsafe fn again(cx: &Cx, at: (__m512i, __m512i), some: u8, like: &Cell<u8>, f: Floats) -> Floats {
    let null = nulls(_mm512_srli_epi64::<32>(f.last), f.n);
    if f.odd & some & !null == 0 {
        return f;
    }
    let f = floats::<true, true>(cx, at);
    let e = _mm512_cmpeq_epi8_mask(_mm512_or_si512(f.last, _mm512_set1_epi8(0x20)), _mm512_set1_epi8(b'e' as i8)) & 0x7878_7878_7878_7878;
    let e = _mm512_test_epi64_mask(_mm512_movm_epi8(e), splat(!0));
    if f.odd & some & !null == 0 {
        like.set(if e & some != 0 { LONGER | EXPONENT } else { LONGER });
    }
    f
}

/// Strings that are borrowed, or null.
pub(crate) unsafe fn strs<'de, T: FromJson<'de>>(cx: &Cx<'de>, which: Tokens) -> bool {
    groups::<T>(cx, which, |order, some| any_strs::<T>(cx, spans(cx, order), some, !0, |i| target::<T>(cx, order, i)))
}
#[inline(always)]
unsafe fn any_strs<'de, T: FromJson<'de>>(cx: &Cx, at: (__m512i, __m512i), some: u8, nullable: u8, to: impl Fn(usize) -> *mut T) -> u8 {
    match (cx.strict, cx.any_backslash) {
        (false, false) => str_group::<T, false, false>(cx, at, some, nullable, to),
        (false, true) => str_group::<T, false, true>(cx, at, some, nullable, to),
        (true, false) => str_group::<T, true, false>(cx, at, some, nullable, to),
        (true, true) => str_group::<T, true, true>(cx, at, some, nullable, to),
    }
}
#[inline(always)]
unsafe fn str_group<'de, T: FromJson<'de>, const STRICT: bool, const ESCAPES: bool>(
    cx: &Cx,
    (before, end): (__m512i, __m512i),
    some: u8,
    nullable: u8,
    to: impl Fn(usize) -> *mut T,
) -> u8 {
    let start = _mm512_add_epi64(before, splat(2));
    // (With the quotes. Unless it is checked, it is known that what begins with one also ends in one.)
    let n = _mm512_sub_epi64(end, _mm512_add_epi64(before, splat(1)));
    let first = _mm512_i64gather_epi64::<1>(before, cx.buf.add(1) as *const i64);
    let mut fine = _mm512_cmpeq_epi64_mask(_mm512_and_si512(first, splat(0xFF)), splat(b'"' as u64)) & _mm512_cmpgt_epu64_mask(n, splat(1));
    if STRICT {
        let last = _mm512_i64gather_epi64::<1>(end, cx.buf.sub(8) as *const i64);
        fine = _mm512_mask_cmpeq_epi64_mask(fine, _mm512_srli_epi64::<56>(last), splat(b'"' as u64));
    }
    if ESCAPES {
        // Whether there is one in the 64-byte blocks in which it begins and ends. (More than two are looked at
        // separately.)
        let escaped = |at: __m512i| {
            let word = _mm512_srli_epi64::<12>(at);
            let words = if cx.short { splat(*cx.escapes) } else { _mm512_i64gather_epi64::<8>(word, cx.escapes as *const i64) };
            _mm512_srlv_epi64(words, _mm512_and_si512(_mm512_srli_epi64::<6>(at), splat(63)))
        };
        let either = _mm512_or_si512(escaped(start), escaped(_mm512_sub_epi64(end, splat(1))));
        fine &= _mm512_testn_epi64_mask(either, splat(1)) & _mm512_cmple_epu64_mask(n, splat(64));
    }
    let null = if T::NULLABLE { nulls(_mm512_and_si512(first, splat(0xFFFF_FFFF)), n) & nullable } else { 0 };
    let len = _mm512_sub_epi64(n, splat(2));
    let at = _mm512_maskz_add_epi64(!null, splat(cx.src as u64), start);
    if pair::<T>() {
        let (even, odd) = (_mm512_unpacklo_epi64(at, len), _mm512_unpackhi_epi64(at, len));
        macro_rules! put {
            ($v:ident, $part:literal, $i:literal) => {
                _mm_storeu_si128(to($i) as *mut _, _mm512_extracti32x4_epi32::<$part>($v));
            };
        }
        put!(even, 0, 0);
        put!(odd, 0, 1);
        put!(even, 1, 2);
        put!(odd, 1, 3);
        put!(even, 2, 4);
        put!(odd, 2, 5);
        put!(even, 3, 6);
        put!(odd, 3, 7);
    } else {
        let (mut ats, mut lens) = ([ptr::null::<u8>(); 8], [0usize; 8]);
        _mm512_storeu_si512(ats.as_mut_ptr() as *mut _, at);
        _mm512_storeu_si512(lens.as_mut_ptr() as *mut _, len);
        for i in 0..8 {
            // (Nothing is made of those that aren't fine.)
            let v = if ats[i].is_null() || fine >> i & 1 == 0 { T::empty() } else { T::borrowed(ats[i], lens[i]) };
            to(i).write(v);
        }
    }
    let fine = fine & !null;
    if STRICT {
        cx.count((fine & some).count_ones() as usize);
    }
    !(fine | null)
}
/// Whether [`list`] can read lists of this type.
#[inline(always)]
pub(crate) fn reads<'de, T: FromJson<'de>>(cx: &Cx) -> bool {
    !mem::needs_drop::<T>() && (T::UINT.is_some() || T::FLOAT || T::BORROWS && cx.moved.is_none())
}
/// Reads the `n` scalars of a list whose bracket is at entry `kp`. Returns how many there are now: if these aren't all,
/// the next one is wrong.
#[inline(always)]
pub(crate) unsafe fn list<'de, T: FromJson<'de>>(cx: &Cx<'de>, kp: *const u32, out: *mut T, n: usize) -> usize {
    let like = Cell::new(0);
    let mut i = 0;
    while i < n {
        let count = (n - i).min(8);
        let some = _bzhi_u32(0xFF, count as u32) as u8;
        // Every entry is the end of one and the beginning of the next.
        let next = |p: *const u32| _mm512_cvtepu32_epi64(_mm256_loadu_si256(p as *const _));
        let at = (next(kp.add(i)), next(kp.add(i + 1)));
        let mut last = [const { mem::MaybeUninit::<T>::uninit() }; 8];
        let to = if count == 8 { out.add(i) } else { last.as_mut_ptr() as *mut T };
        let to_i = |i: usize| to.add(i);
        let odd = if let Some(max) = T::UINT {
            uint_group::<T>(cx, at, some, max, to_i)
        } else if T::FLOAT {
            let (v, null, odd) = float_group::<T>(cx, at, some, &like);
            for i in 0..8 {
                to_i(i).write(if T::NULLABLE && null >> i & 1 != 0 { T::empty() } else { T::from_float(v[i]) });
            }
            odd & !null
        } else {
            any_strs::<T>(cx, at, some, !0, to_i)
        };
        let mut odd = odd & some;
        while unlikely(odd != 0) {
            let k = odd.trailing_zeros() as usize;
            odd &= odd - 1;
            if !single::<T>(cx, crate::queue::span(kp.add(i + k)), to.add(k) as *mut u8) {
                if count != 8 {
                    ptr::copy_nonoverlapping(to, out.add(i), k);
                }
                return i + k;
            }
        }
        if count != 8 {
            ptr::copy_nonoverlapping(to, out.add(i), count);
        }
        i += 8;
    }
    n
}

/// How many lists of `N` scalars there are in the list whose bracket is at entry `kp`, if there is nothing else in it.
/// Otherwise 0.
#[inline(always)]
pub(crate) unsafe fn count_pairs<const N: usize>(cx: &Cx, kp: *const u32) -> usize {
    const fn pattern(n: usize) -> [u8; 64] {
        let mut t = [b','; 64];
        let mut i = 0;
        while i < 64 {
            if i % (n + 2) == 0 {
                t[i] = b'[';
            } else if i % (n + 2) == n {
                t[i] = b']';
            }
            i += 1;
        }
        t
    }
    let expected = _mm512_loadu_si512(const { pattern(N) }.as_ptr() as *const _);
    let step = 64 / (N + 2) * (N + 2);
    let kinds = cx.kinds.offset(kp.offset_from(cx.idx) + 1);
    let mut i = 0;
    loop {
        let differs = _mm512_cmpneq_epi8_mask(_mm512_loadu_si512(kinds.add(i) as *const _), expected) & _bzhi_u64(!0, step as u32);
        if differs != 0 {
            // The first that isn't as expected closes the whole list, in place of a comma after an element.
            let end = i + differs.trailing_zeros() as usize;
            return if *kinds.add(end) == b']' && end % (N + 2) == N + 1 { end / (N + 2) + 1 } else { 0 };
        }
        i += step;
    }
}
/// Reads `n` lists of `N` numbers, which are all there is in the list whose bracket is at entry `kp`. False if any of them isn't
/// as it should be.
#[inline(always)]
pub(crate) unsafe fn pairs<const N: usize>(cx: &Cx, kp: *const u32, out: *mut f64, n: usize) -> bool {
    // For 24 numbers, which is a whole number of lists: the entry before each.
    const fn entries(n: usize) -> [u32; 24] {
        let mut t = [0; 24];
        let mut i = 0;
        while i < 24 {
            t[i] = (i / n * (n + 2) + i % n + 1) as u32;
            i += 1;
        }
        t
    }
    static AT: [[u32; 24]; 5] = [[0; 24], entries(1), entries(2), entries(3), entries(4)];
    let all = n * N;
    let (mut i, mut kp) = (0, kp);
    let like = Cell::new(0);
    let mut apart = 0;
    while i < all {
        for part in 0..3 {
            if i >= all {
                break;
            }
            let some = _bzhi_u32(0xFF, (all - i).min(8) as u32) as u8;
            let e = _mm256_loadu_si256(AT[N].as_ptr().add(8 * part) as *const _);
            let both = _mm512_i32gather_epi64::<4>(e, kp as *const i64);
            let at = (_mm512_and_si512(both, splat(0xFFFF_FFFF)), _mm512_srli_epi64::<32>(both));
            let (v, _, odd) = float_group::<f64>(cx, at, some, &like);
            _mm512_mask_storeu_pd(out.add(i), some, _mm512_loadu_pd(v.as_ptr()));
            let mut odd = odd & some;
            while unlikely(odd != 0) {
                let k = odd.trailing_zeros() as usize;
                odd &= odd - 1;
                if !single::<f64>(cx, crate::queue::span(kp.add(AT[N][8 * part + k] as usize)), out.add(i + k) as *mut u8) {
                    return false;
                }
            }
            i += 8;
        }
        // Nothing but a comma between the lists, or a bracket after the last one.
        let lists = (24 / N).min(n - (i.div_ceil(24) - 1) * 24 / N);
        for l in 0..lists {
            let end = kp.add(l * (N + 2) + N + 1);
            apart |= (*end.add(1) - *end - 1) | (*end.sub(N) - *end.sub(N + 1) - 1);
        }
        kp = kp.add(24 / N * (N + 2));
    }
    apart == 0
}
/// Whether a type is stored as an address and a length, with an address of zero for none.
#[inline(always)]
unsafe fn pair<'de, T: FromJson<'de>>() -> bool {
    // (All of this is known when it is compiled.)
    if mem::size_of::<T>() != 16 {
        return false;
    }
    let some: [usize; 2] = mem::transmute_copy(&T::borrowed(8 as *const u8, 5));
    let none: usize = if T::NULLABLE { mem::transmute_copy(&T::empty()) } else { 0 };
    some == [8, 5] && none == 0
}

/// Types whose values are converted in the same way and only stored in different ones. They are converted together, as
/// having many groups with few values each takes much longer. (Nearly all numbers and strings in most
/// messages are of a few dozen such types at most.)
pub(crate) struct Families {
    /// For the first types which family they belong to, and which kind they are of: 0 if none.
    of: [u8; 64],
    max: [u64; 16],
    /// How an integer is stored: what it is with 0 in it, how far it has to be moved, and one bit for each byte. (No
    /// bytes for those that are `WIDE`.)
    base: [u64; 16],
    shift: [u64; 16],
    bytes: [u16; 16],
    /// How many kinds there are that can't be `null`, and that can. (Those have the numbers from 8 on.)
    kinds: [usize; 2],
}
const STRINGS: u8 = 0x10;
const INTS: u8 = 0x20;
const FAMILY: u8 = 0x30;
/// An integer of eight bytes after another eight that say whether there is one.
const WIDE: u8 = 0x40;
/// The bit of a kind that says that there may be `null` instead.
const NULLS: u8 = 8;

impl Families {
    pub fn new() -> Families {
        Families { of: [0; 64], max: [0; 16], base: [0; 16], shift: [0; 16], bytes: [0; 16], kinds: [0; 2] }
    }
    /// Adds a type. Returns whether it is in a family.
    pub fn add<'de, T: FromJson<'de>>(&mut self, lane: usize) -> bool {
        if lane >= self.of.len() || mem::needs_drop::<T>() {
            return false;
        }
        let nulls = if T::NULLABLE { NULLS } else { 0 };
        if T::BORROWS && unsafe { pair::<T>() } {
            self.of[lane] = STRINGS | nulls;
            return true;
        }
        let (mut wide, mut bytes) = (0, 0);
        let (base, shift) = if behind::<T>() {
            wide = WIDE;
            (0, 0)
        } else {
            let Some(s) = stored::<T>() else { return false };
            bytes = (1u16 << mem::size_of::<T>()) - 1;
            s
        };
        let max = T::UINT.unwrap_or(0);
        let first = nulls as usize;
        let count = &mut self.kinds[(nulls != 0) as usize];
        let same =
            (first..first + *count).find(|&k| (self.max[k], self.base[k], self.shift[k], self.bytes[k]) == (max, base, shift, bytes));
        let kind = match same {
            Some(k) => k,
            None if *count == 8 => return false,
            None => {
                let k = first + *count;
                *count += 1;
                (self.max[k], self.base[k], self.shift[k], self.bytes[k]) = (max, base, shift, bytes);
                k
            }
        };
        self.of[lane] = INTS | wide | kind as u8;
        true
    }
    /// Whether a type belongs to the family of strings or that of integers, if any, and what else [`family`] has to know.
    pub fn of(&self, lane: usize) -> Option<(bool, u8)> {
        let of = *self.of.get(lane)?;
        (of & FAMILY != 0).then_some((of & FAMILY == STRINGS, of))
    }
}
/// Converts values of types of one family that are next to each other in the queue. `order` and `kinds` have the last one eight
/// more times at their end.
#[inline(always)]
pub(crate) unsafe fn family(cx: &Cx, strings: bool, order: *const u16, kinds: *const u8, n: usize) -> bool {
    if strings {
        self::strings::<true>(cx, order, kinds, n)
    } else {
        ints::<true>(cx, &(*cx.reg).families, order, kinds, n)
    }
}
/// Whether an integer is stored as `WIDE` says.
fn behind<'de, T: FromJson<'de>>() -> bool {
    if T::UINT.is_none() || !T::NULLABLE || mem::size_of::<T>() != 16 {
        return false;
    }
    // Safety: all of it has a value, or at least the first half.
    let words = |v: T| unsafe { mem::transmute_copy::<T, [mem::MaybeUninit<u64>; 2]>(&v) };
    let first = |v: T| unsafe { words(v)[0].assume_init() };
    first(T::empty()) == 0
        && [0, 1, 0x55, u32::MAX as u64 + 7]
            .iter()
            .all(|&v| v > T::UINT.unwrap_or(0) || first(T::from_uint(v)) == 1 && unsafe { words(T::from_uint(v))[1].assume_init() } == v)
}
/// How an integer is stored, if that is in at most eight bytes: what they are if it is 0, and by how many bits it has to
/// be moved to where it belongs. For those that can be `null` all bytes that aren't 0 then have to be for that.
fn stored<'de, T: FromJson<'de>>() -> Option<(u64, u64)> {
    let size = mem::size_of::<T>();
    let max = T::UINT?;
    if size == 0 || size > 8 || !size.is_power_of_two() {
        return None;
    }
    // The bytes of a value. (Integers have no others than those they are made of. If there is something between those
    // and what says that there is one, it has the same size as they do.)
    let bytes = |v: T| {
        let mut b = [0u8; 8];
        // Safety: there is enough room, and as above.
        unsafe { (b.as_mut_ptr() as *mut T).write_unaligned(v) };
        u64::from_le_bytes(b)
    };
    let base = bytes(T::from_uint(0));
    let shift = (bytes(T::from_uint(1)) ^ base).trailing_zeros() as u64;
    let fits = shift % 8 == 0 && [1, 2, 0x55, max / 3, max].iter().all(|&v| v > max || bytes(T::from_uint(v)) == base | v << shift);
    // (Without a value only what says so can be looked at. That has to be 0, which it isn't if there are two ways for
    // nothing to be there.)
    let null = !T::NULLABLE || base == 1 && bytes(T::empty()) & 0xFF == 0;
    (fits && null && (T::NULLABLE || base == 0)).then_some((base, shift))
}

/// What to do with values of the same type as the one with number `i` in the queue.
unsafe fn lane(cx: &Cx, i: usize) -> Lane {
    let lanes: &Vec<Lane> = &(*cx.reg).lanes;
    lanes[(*cx.queue).lanes[i] as usize]
}
/// Converts all of the first `n` values in the queue whose types are in a family.
pub(crate) unsafe fn families(cx: &Cx, all: &Families, n: usize) -> bool {
    let q = cx.queue;
    let lanes = ptr::addr_of!((*q).lanes).cast::<u8>();
    // For each of the two their places in the queue, and their kinds.
    let places = ptr::addr_of_mut!((*q).places).cast::<[u16; ROOM + 64]>();
    let kinds = ptr::addr_of_mut!((*q).kinds).cast::<[u8; ROOM + 64]>();
    let mut counts = [0usize; 2];
    let of = _mm512_loadu_si512(all.of.as_ptr() as *const _);
    let ident = _mm512_loadu_si512(IDENT.as_ptr() as *const _);
    let byte = |x: u8| _mm512_set1_epi8(x as i8);
    let mut at = 0;
    while at < n {
        let v = _mm512_loadu_si512(lanes.add(at) as *const _);
        let kind = _mm512_maskz_permutexvar_epi8(_mm512_cmplt_epu8_mask(v, byte(64)), v, of);
        let family = _mm512_and_si512(kind, byte(FAMILY));
        let base = _mm512_set1_epi16(at as i16);
        for (i, which) in [STRINGS, INTS].into_iter().enumerate() {
            let set = _mm512_cmpeq_epi8_mask(family, byte(which));
            let order = (places.add(i) as *mut u16).add(counts[i]);
            let some = _mm512_maskz_compress_epi8(set, ident);
            let part = |x| _mm512_add_epi16(_mm512_cvtepu8_epi16(x), base);
            _mm512_storeu_si512(order as *mut _, part(_mm512_castsi512_si256(some)));
            _mm512_storeu_si512(order.add(32) as *mut _, part(_mm512_extracti64x4_epi64::<1>(some)));
            _mm512_storeu_si512((kinds.add(i) as *mut u8).add(counts[i]) as *mut _, _mm512_maskz_compress_epi8(set, kind));
            counts[i] += set.count_ones() as usize;
        }
        at += CHUNK;
    }
    let list = |i: usize| (places.add(i) as *mut u16, kinds.add(i) as *mut u8);
    let mut ok = true;
    for (i, count) in counts.into_iter().enumerate() {
        if count == 0 {
            continue;
        }
        let (order, kinds) = list(i);
        // What is missing in the last group is filled up with the last one.
        (order.add(count) as *mut [u16; 8]).write_unaligned([*order.add(count - 1); 8]);
        (kinds.add(count) as *mut [u8; 8]).write_unaligned([*kinds.add(count - 1); 8]);
        if ok {
            ok = if i == 0 { strings::<false>(cx, order, kinds, count) } else { ints::<false>(cx, all, order, kinds, count) };
        }
        if unlikely(!ok) {
            for k in 0..count {
                let which = Tokens { order: order.add(k), n: 1 };
                (lane(cx, *order.add(k) as usize).fill)(cx.as_static(), which);
            }
        }
    }
    ok
}
/// Calls `group` for eight values at a time, which says for which of them that didn't work. Those are converted one by
/// one.
#[inline(always)]
unsafe fn eights(cx: &Cx, order: *const u16, kinds: *const u8, n: usize, group: impl Fn(*const u16, *const u8, u8) -> u8) -> bool {
    let mut i = 0;
    while i < n {
        let some = _bzhi_u32(0xFF, (n - i).min(8) as u32) as u8;
        let odd = group(order.add(i), kinds.add(i), some) & some;
        if unlikely(odd != 0) && !singly(cx, order.add(i), odd) {
            return false;
        }
        i += 8;
    }
    true
}
#[inline(never)]
unsafe fn singly(cx: &Cx, order: *const u16, mut odd: u8) -> bool {
    while odd != 0 {
        let i = *order.add(odd.trailing_zeros() as usize) as usize;
        odd &= odd - 1;
        if !(lane(cx, i).single)(cx.as_static(), (*cx.queue).spans[i], (*cx.queue).dsts[i]) {
            return false;
        }
    }
    true
}
#[inline(always)]
unsafe fn strings<const DIRECT: bool>(cx: &Cx, order: *const u16, kinds: *const u8, n: usize) -> bool {
    match (cx.strict, cx.any_backslash) {
        (false, false) => strings_as::<DIRECT, false, false>(cx, order, kinds, n),
        (false, true) => strings_as::<DIRECT, false, true>(cx, order, kinds, n),
        (true, false) => strings_as::<DIRECT, true, false>(cx, order, kinds, n),
        (true, true) => strings_as::<DIRECT, true, true>(cx, order, kinds, n),
    }
}
#[inline(never)]
unsafe fn strings_as<const DIRECT: bool, const STRICT: bool, const ESCAPES: bool>(
    cx: &Cx,
    order: *const u16,
    kinds: *const u8,
    n: usize,
) -> bool {
    // (The type only says how they are stored, which is the same for all.)
    let nulls = |k: *const u8| _mm_test_epi8_mask(_mm_loadl_epi64(k as *const _), _mm_set1_epi8(NULLS as i8)) as u8;
    eights(cx, order, kinds, n, |o, k, some| {
        str_group::<Option<&str>, STRICT, ESCAPES>(cx, spans_from::<DIRECT>(cx, o, some), some, nulls(k), |i| target(cx, o, i))
    })
}
/// Notes the code that is needed for [`families`].
#[cold]
pub(crate) unsafe fn note_code(cx: &Cx) {
    let strings = match (cx.strict, cx.any_backslash) {
        (false, false) => strings_as::<false, false, false> as *const (),
        (false, true) => strings_as::<false, false, true> as *const (),
        (true, false) => strings_as::<false, true, false> as *const (),
        (true, true) => strings_as::<false, true, true> as *const (),
    };
    for (code, lines) in [(families as *const (), 14), (ints::<false> as *const (), 28), (strings, 14)] {
        cx.note_code(code as usize, lines);
    }
}
#[inline(never)]
unsafe fn ints<const DIRECT: bool>(cx: &Cx, all: &Families, order: *const u16, kinds: *const u8, n: usize) -> bool {
    let table = |t: &[u64; 16]| (_mm512_loadu_si512(t.as_ptr() as *const _), _mm512_loadu_si512(t.as_ptr().add(8) as *const _));
    let (max, base, shift) = (table(&all.max), table(&all.base), table(&all.shift));
    eights(cx, order, kinds, n, |order, kinds, some| {
        // (Most are short, and that is all there is in most messages.)
        let at = spans_from::<DIRECT>(cx, order, some);
        let mut digits = digits::<false>(cx, at);
        if unlikely(_mm512_cmpgt_epu64_mask(digits.n, splat(8)) & some != 0) {
            digits = self::digits::<true>(cx, at);
        }
        let kind = _mm_loadl_epi64(kinds as *const _);
        let k = _mm512_cvtepu8_epi64(kind);
        let pick = |t: (__m512i, __m512i)| _mm512_permutex2var_epi64(t.0, k, t.1);
        let nullable = _mm_test_epi8_mask(kind, _mm_set1_epi8(NULLS as i8)) as u8;
        let null = nulls(_mm512_srli_epi64::<32>(digits.last), digits.n) & nullable;
        let odd = digits.odd | _mm512_cmpgt_epu64_mask(digits.v, pick(max));
        let x = _mm512_maskz_or_epi64(!null, _mm512_sllv_epi64(digits.v, pick(shift)), pick(base));
        let mut out = [0u64; 8];
        _mm512_storeu_si512(out.as_mut_ptr() as *mut _, x);
        let put = |i: usize| {
            let bytes = *all.bytes.as_ptr().add((*kinds.add(i) & 15) as usize);
            _mm_mask_storeu_epi8(target::<u8>(cx, order, i) as *mut i8, bytes, _mm_loadl_epi64(out.as_ptr().add(i) as *const _));
        };
        (put(0), put(1), put(2), put(3), put(4), put(5), put(6), put(7));
        // (Most messages have none of these, or always as many.)
        let mut wide = _mm_test_epi8_mask(kind, _mm_set1_epi8(WIDE as i8)) as u8;
        while unlikely(wide != 0) {
            let i = wide.trailing_zeros() as usize;
            wide &= wide - 1;
            target::<[u64; 2]>(cx, order, i).write([(null >> i & 1 ^ 1) as u64, out[i]]);
        }
        odd & !null
    })
}

/// Reads a list of up to eight scalars whose bracket is at entry `kp`, if that can be done without a call: puts it at
/// `list`, which is a slice in memory that is borrowed from the parser, and adds the elements to the queue at
/// `cur`. Returns how many there are.
#[inline(always)]
pub(crate) unsafe fn lend(cx: &Cx, kp: *const u32, cur: usize, list: *mut u8, elements: usize) -> Option<usize> {
    let kinds = cx.kinds.offset(kp.offset_from(cx.idx) + 1);
    // One entry per element: a comma, or the closing bracket for the last.
    let commas = _mm_cmpeq_epi8_mask(_mm_loadu_si128(kinds as *const _), _mm_set1_epi8(b',' as i8)) as u32;
    let last = commas.trailing_ones() as usize;
    let n = last + 1;
    let (size, align) = (elements >> 8 & 0xFFFF, elements >> 32);
    let fine = (*kinds.sub(1) == b'[')
        & (*kinds.add(last) == b']')
        & (last < 8)
        & (*kp.add(n + 1) == *kp.add(n) + 1)
        & (size != 0)
        & !cx.room.is_null();
    if !crate::de::likely(fine) {
        return None;
    }
    let room = &mut *cx.room;
    let at = (room.next + align) & !align;
    let end = at + n * size;
    if unlikely(end > room.end) {
        return None;
    }
    room.next = end;
    (list as *mut (usize, usize)).write((at, n));
    let q = cx.queue;
    (ptr::addr_of_mut!((*q).lanes).cast::<u8>().add(cur) as *mut __m128i)
        .cast::<u64>()
        .write_unaligned((elements as u64 & 0xFF) * 0x0101_0101_0101_0101);
    // Every entry is the end of one and the beginning of the next.
    let both = _mm512_setr_epi32(0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8);
    let spans = _mm512_permutexvar_epi32(both, _mm512_loadu_si512(kp as *const _));
    _mm512_storeu_si512(ptr::addr_of_mut!((*q).spans).cast::<u64>().add(cur) as *mut _, spans);
    let steps = _mm512_mul_epu32(_mm512_setr_epi64(0, 1, 2, 3, 4, 5, 6, 7), splat(size as u64));
    _mm512_storeu_si512(ptr::addr_of_mut!((*q).dsts).cast::<u64>().add(cur) as *mut _, _mm512_add_epi64(splat(at as u64), steps));
    Some(n)
}
