//! Number parsing. All readers may look a few bytes past the number, which is
//! fine because they only ever run on the padded copy of the input.

#[inline(always)]
unsafe fn rd8(p: *const u8) -> u64 {
    u64::from_le((p as *const u64).read_unaligned())
}

/// Number of leading ASCII digits in `w` (0..=8) and the digits as nibbles.
#[inline(always)]
fn digits8(w: u64) -> (usize, u64) {
    let t = w ^ 0x3030_3030_3030_3030;
    let nd = (t.wrapping_add(0x7676_7676_7676_7676) | t) & 0x8080_8080_8080_8080;
    ((nd.trailing_zeros() >> 3) as usize, t)
}

/// Converts the first `n` (1..=8) digit nibbles of `t`.
#[inline(always)]
fn conv8(t: u64, n: usize) -> u64 {
    let t = t << (64 - 8 * n as u32);
    let t = t.wrapping_mul(10).wrapping_add(t >> 8);
    let a = (t & 0x0000_00FF_0000_00FF).wrapping_mul(0x000F_4240_0000_0064);
    let b = ((t >> 16) & 0x0000_00FF_0000_00FF).wrapping_mul(0x0000_2710_0000_0001);
    a.wrapping_add(b) >> 32
}

/// Parses an unsigned integer. Returns `(value, digits)`; `digits == 0` means
/// "not a valid u64 here" (no digit, leading zero, or overflow).
#[inline(always)]
pub(crate) unsafe fn parse_u64(p: *const u8) -> (u64, usize) {
    let w = rd8(p);
    let (n, t) = digits8(w);
    if n == 8 {
        return parse_u64_long(p);
    }
    if n == 0 || ((w & 0xFF) == 0x30 && n > 1) {
        return (0, 0);
    }
    (conv8(t, n), n)
}

#[inline(never)]
unsafe fn parse_u64_long(p: *const u8) -> (u64, usize) {
    if *p == b'0' {
        return (0, 0);
    }
    let mut v = conv8(rd8(p) ^ 0x3030_3030_3030_3030, 8);
    let (n, t) = digits8(rd8(p.add(8)));
    if n < 8 {
        if n > 0 {
            v = v * POW10[n] + conv8(t, n);
        }
        return (v, 8 + n);
    }
    v = v * 100_000_000 + conv8(t, 8);
    let mut n = 16;
    loop {
        let c = (*p.add(n)).wrapping_sub(b'0');
        if c > 9 {
            return (v, n);
        }
        match v.checked_mul(10).and_then(|v| v.checked_add(c as u64)) {
            Some(x) => v = x,
            None => return (0, 0),
        }
        n += 1;
    }
}

/// Parses the `n` bytes at `p` as an unsigned integer. `LONG` is for types that can
/// have more than eight digits; 16 bytes before `p` must be readable for them.
#[inline(always)]
pub(crate) unsafe fn span_u64<const LONG: bool>(p: *const u8, n: usize) -> Option<u64> {
    let zero = *p == b'0' && n > 1;
    #[cfg(all(target_arch = "x86_64", target_feature = "sse4.1"))]
    if LONG {
        // Any number of digits up to 16 takes the same path.
        if crate::de::likely(n.wrapping_sub(1) < 16 && !zero) {
            return digits16(p, n);
        }
        if n.wrapping_sub(17) < 3 && !zero {
            let high = span_u64::<false>(p, n - 16)?;
            return Some(high * 10_000_000_000_000_000 + digits16(p.add(n - 16), 16)?);
        }
        return span_slow(p, n);
    }
    // Shift the digits to the top; what comes in below acts as leading zeros.
    let t = (rd8(p) ^ 0x3030_3030_3030_3030) << (64usize.wrapping_sub(8 * n) & 63);
    let nd = (t.wrapping_add(0x7676_7676_7676_7676) | t) & 0x8080_8080_8080_8080;
    if crate::de::likely(n.wrapping_sub(1) < 8 && nd == 0 && !zero) {
        return Some(conv8(t, 8));
    }
    span_slow(p, n)
}
#[inline(never)]
unsafe fn span_slow(p: *const u8, n: usize) -> Option<u64> {
    let (v, m) = parse_u64(p);
    if m != 0 && m == n {
        Some(v)
    } else {
        None
    }
}

/// Converts the `n` (up to 16) digits at `p`. Reads the 16 bytes before their end.
#[cfg(not(all(target_arch = "x86_64", target_feature = "sse4.1")))]
#[inline(always)]
unsafe fn digits16(p: *const u8, n: usize) -> Option<u64> {
    let end = p.add(n);
    // Those before the first become zeros.
    let word = |to: usize, n: usize| {
        let keep = if n == 0 { 0 } else { u64::MAX << (64 - 8 * n.min(8) as u32) };
        (rd8(end.sub(to)) ^ 0x3030_3030_3030_3030) & keep
    };
    let (low, high) = (word(8, n), word(16, n.saturating_sub(8)));
    let bad = |t: u64| (t.wrapping_add(0x7676_7676_7676_7676) | t) & 0x8080_8080_8080_8080;
    if crate::de::unlikely(bad(low) | bad(high) != 0) {
        return None;
    }
    Some(conv8(high, 8) * 100_000_000 + conv8(low, 8))
}
/// The same.
#[cfg(all(target_arch = "x86_64", target_feature = "sse4.1"))]
#[inline(always)]
unsafe fn digits16(p: *const u8, n: usize) -> Option<u64> {
    use core::arch::x86_64::*;
    static ONES: [u8; 32] = {
        let mut t = [0; 32];
        let mut i = 16;
        while i < 32 {
            t[i] = 0xFF;
            i += 1;
        }
        t
    };
    // The 16 bytes that end with the last digit, and zeros for those before the first.
    let v = _mm_loadu_si128(p.add(n).sub(16) as *const _);
    let v = _mm_and_si128(_mm_xor_si128(v, _mm_set1_epi8(0x30)), _mm_loadu_si128(ONES.as_ptr().add(n) as *const _));
    let bad = _mm_subs_epu8(v, _mm_set1_epi8(9));
    if crate::de::unlikely(_mm_testz_si128(bad, bad) == 0) {
        return None;
    }
    let v = _mm_maddubs_epi16(v, _mm_set1_epi16(0x010A));
    let v = _mm_madd_epi16(v, _mm_set1_epi32(0x0001_0064));
    let v = _mm_madd_epi16(_mm_packus_epi32(v, v), _mm_set1_epi32(0x0001_2710));
    let v = _mm_cvtsi128_si64(v) as u64;
    Some((v & 0xFFFF_FFFF) * 100_000_000 + (v >> 32))
}

static POW10: [u64; 20] = {
    let mut a = [1u64; 20];
    let mut i = 1;
    while i < 20 {
        a[i] = a[i - 1] * 10;
        i += 1;
    }
    a
};
pub(crate) static POW10F: [f64; 23] =
    [1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22];

/// Length of the JSON number at `p`, or 0 if there isn't a valid one.
#[inline]
pub(crate) unsafe fn number_len(p: *const u8) -> usize {
    let mut n = (*p == b'-') as usize;
    let d = |n: usize| (*p.add(n)).wrapping_sub(b'0') <= 9;
    if !d(n) {
        return 0;
    }
    if *p.add(n) == b'0' {
        n += 1;
    } else {
        while d(n) {
            n += 1;
        }
    }
    if *p.add(n) == b'.' {
        n += 1;
        if !d(n) {
            return 0;
        }
        while d(n) {
            n += 1;
        }
    }
    if *p.add(n) | 0x20 == b'e' {
        n += 1;
        if *p.add(n) == b'+' || *p.add(n) == b'-' {
            n += 1;
        }
        if !d(n) {
            return 0;
        }
        while d(n) {
            n += 1;
        }
    }
    n
}

/// Whether each of eight pieces of text is a number, `true`, `false` or `null`. They are between the
/// positions in `before` and `end`. (Also no if one has more than seven characters, which is rare.)
#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx512f",
    target_feature = "avx512bw",
    target_feature = "avx512vl",
    target_feature = "bmi2"
))]
#[inline(always)]
pub(crate) unsafe fn eight_plain(buf: *const u8, before: core::arch::x86_64::__m256i, end: core::arch::x86_64::__m256i) -> bool {
    use core::arch::x86_64::*;
    let from = _mm256_add_epi32(before, _mm256_set1_epi32(1));
    let n = _mm256_sub_epi32(end, from);
    if crate::de::unlikely(_mm256_cmpgt_epu32_mask(n, _mm256_set1_epi32(7)) != 0) {
        return false;
    }
    let c = _mm512_i64gather_epi64::<1>(_mm512_cvtepu32_epi64(from), buf as *const i64);
    // The same as below, for all of them at once: they have eight bits each. As they are shorter than
    // that, nothing is carried from one to the next.
    const EACH: u64 = 0x0101_0101_0101_0101;
    let powers = _mm_setr_epi8(1, 2, 4, 8, 16, 32, 64, -128, 0, 0, 0, 0, 0, 0, 0, 0);
    let ends = _mm_cvtsi128_si64(_mm_shuffle_epi8(powers, _mm256_cvtepi32_epi8(n))) as u64;
    let text = ends.wrapping_sub(EACH);
    let is = |x: u8| _mm512_cmpeq_epi8_mask(c, _mm512_set1_epi8(x as i8));
    let digit = _mm512_cmplt_epu8_mask(_mm512_sub_epi8(c, _mm512_set1_epi8(b'0' as i8)), _mm512_set1_epi8(10)) & text;
    let e = _mm512_cmpeq_epi8_mask(_mm512_or_si512(c, _mm512_set1_epi8(0x20)), _mm512_set1_epi8(b'e' as i8));
    let bad = grammar(digit, is(b'0'), is(b'-'), is(b'+'), is(b'.'), e, EACH, ends);
    if crate::de::likely(bad == 0) {
        return true;
    }
    let words = _mm512_maskz_mov_epi8(text, c);
    let is = |x: &[u8; 8]| _mm512_cmpeq_epi64_mask(words, _mm512_set1_epi64(i64::from_le_bytes(*x)));
    let fine = is(b"true\0\0\0\0") | is(b"false\0\0\0") | is(b"null\0\0\0\0");
    bad & !(_pdep_u64(fine as u64, EACH) * 0xFF) == 0
}

/// Checks that numbers follow JSON's grammar, given where in them the different kinds of characters
/// are. `first` has the first bit of each number, and `ends` the one after the last. Zero if all are fine.
#[cfg(all(target_arch = "x86_64", target_feature = "avx512bw", target_feature = "bmi2"))]
#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn grammar(digit: u64, zero: u64, minus: u64, plus: u64, dot: u64, e: u64, first: u64, ends: u64) -> u64 {
    // Adding a bit at the beginning of a run of digits moves it to the end of the run.
    let run = |from: u64| digit.wrapping_add(from) & !digit;
    let begin = first.wrapping_add(minus & first);
    let end = run(begin);
    let dot = end & dot;
    let fraction = dot << 1;
    let end = end ^ dot | run(fraction);
    let e = end & e;
    let sign = e << 1 & (minus | plus);
    let power = e << 1 ^ sign | sign << 1;
    let end = end ^ e | run(power);
    // There are digits where there have to be, none after a zero, and nothing is left.
    (begin | fraction | power) & !digit | (zero & begin) << 1 & digit | end ^ ends
}

/// Whether the `n` bytes at `p` are a number, `true`, `false` or `null`.
#[cfg(all(target_arch = "x86_64", target_feature = "avx512bw", target_feature = "bmi2"))]
#[inline(always)]
pub(crate) unsafe fn is_plain(p: *const u8, n: usize) -> bool {
    use core::arch::x86_64::*;
    if n > 63 {
        return number_len(p) == n;
    }
    let c = _mm512_loadu_si512(p as *const _);
    let is = |x: u8| _mm512_cmpeq_epi8_mask(c, _mm512_set1_epi8(x as i8));
    let digit = _mm512_cmplt_epu8_mask(_mm512_sub_epi8(c, _mm512_set1_epi8(b'0' as i8)), _mm512_set1_epi8(10)) & _bzhi_u64(!0, n as u32);
    let e = _mm512_cmpeq_epi8_mask(_mm512_or_si512(c, _mm512_set1_epi8(0x20)), _mm512_set1_epi8(b'e' as i8));
    if crate::de::likely(grammar(digit, is(b'0'), is(b'-'), is(b'+'), is(b'.'), e, 1, 1 << n) == 0) {
        return true;
    }
    match n {
        4 => matches!(&*(p as *const [u8; 4]), b"true" | b"null"),
        5 => &*(p as *const [u8; 5]) == b"false",
        _ => false,
    }
}

/// Whether the `n` bytes at `p` are a number, `true`, `false` or `null`.
#[cfg(not(all(target_arch = "x86_64", target_feature = "avx512bw", target_feature = "bmi2")))]
#[inline(always)]
pub(crate) unsafe fn is_plain(p: *const u8, n: usize) -> bool {
    match *p {
        b't' | b'n' => n == 4 && matches!(&*(p as *const [u8; 4]), b"true" | b"null"),
        b'f' => n == 5 && &*(p as *const [u8; 5]) == b"false",
        _ => number_len(p) == n,
    }
}

/// An unsigned integer of `n` digits, up to `max`, unless there are more than 16. (16 bytes before their end must
/// be readable.)
#[inline(always)]
pub(crate) unsafe fn digits(p: *const u8, n: usize, max: u64) -> Option<u64> {
    let v = if max > 99_999_999 {
        if n.wrapping_sub(1) > 15 {
            return None;
        }
        digits16(p, n)?
    } else {
        if n.wrapping_sub(1) > 7 {
            return None;
        }
        let t = (rd8(p.add(n).sub(8)) ^ 0x3030_3030_3030_3030) >> (64 - 8 * n as u32) << (64 - 8 * n as u32);
        if (t.wrapping_add(0x7676_7676_7676_7676) | t) & 0x8080_8080_8080_8080 != 0 {
            return None;
        }
        conv8(t, 8)
    };
    // (Nothing comes after a zero.)
    if v > max || *p == b'0' && n > 1 {
        return None;
    }
    Some(v)
}

/// The same as [`float`], but only for numbers of up to eight characters that aren't negative.
#[inline(always)]
pub(crate) unsafe fn short_float(p: *const u8, n: usize) -> Option<f64> {
    if n.wrapping_sub(1) > 7 {
        return None;
    }
    let w = rd8(p.add(n).sub(8));
    // The characters of the number are the last ones. Those before become zeros.
    let cut = 64 - 8 * n as u32;
    let t = (w ^ 0x3030_3030_3030_3030) >> cut << cut;
    // The lowest bit of the byte that is a point.
    let x = t ^ 0x1E1E_1E1E_1E1E_1E1E;
    let point = x.wrapping_sub(0x0101_0101_0101_0101) & !x & 0x8080_8080_8080_8080;
    let point = (point & point.wrapping_neg()) >> 7;
    // Everything before that moves up by one.
    let before = point.wrapping_sub(1);
    let (t, after) = if point == 0 {
        (t, 0)
    } else {
        ((t & before) << 8 | t & !(before | point.wrapping_mul(0xFF)), 7 - point.trailing_zeros() as usize / 8)
    };
    let digits = (t.wrapping_add(0x7676_7676_7676_7676) | t) & 0x8080_8080_8080_8080 == 0;
    // There is a digit before and after the point, and nothing after a zero before it.
    let whole = n - after - (point != 0) as usize;
    let fine = digits & (whole != 0) & ((point == 0) | (after != 0)) & ((whole == 1) | (*p != b'0'));
    if !fine {
        return None;
    }
    Some(conv8(t, 8) as f64 / POW10F[after])
}

/// Where the first of the 16 bytes at `p` is that is a point, or 16 if none is.
#[inline(always)]
unsafe fn point(p: *const u8) -> usize {
    #[cfg(target_arch = "x86_64")]
    {
        use core::arch::x86_64::*;
        let m = _mm_movemask_epi8(_mm_cmpeq_epi8(_mm_loadu_si128(p as *const _), _mm_set1_epi8(b'.' as i8)));
        (m as u32 | 1 << 16).trailing_zeros() as usize
    }
    #[cfg(target_arch = "aarch64")]
    {
        use core::arch::aarch64::*;
        let m = vceqq_u8(vld1q_u8(p), vdupq_n_u8(b'.'));
        let m = vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(vreinterpretq_u16_u8(m))));
        m.trailing_zeros() as usize / 4
    }
}

/// Converts the `n` bytes at `p` to a number, correctly rounded. `None` if they aren't one, or if it is too
/// large. (16 bytes before them and after their beginning must be readable.)
///
/// The digits before and after the point are converted whatever their number is, without a branch on it. The
/// rest is either exact, or it is done by the method of Eisel and Lemire.
#[inline(always)]
pub(crate) unsafe fn float(p: *const u8, n: usize) -> Option<f64> {
    let neg = (*p == b'-') as usize;
    let (p, n) = (p.add(neg), n.wrapping_sub(neg));
    let whole = point(p).min(n);
    // The point and what comes after it.
    let rest = n - whole;
    let after = rest - (rest != 0) as usize;
    let fits = (whole.wrapping_sub(1) < 16) & (after <= 16) & (whole + after <= 19);
    // There is a digit before and after the point, and nothing after a zero before it.
    // (And if there are 16 digits before anything else, that is a point.)
    let fine = (rest != 1) & !((whole > 1) & (*p == b'0')) & ((rest == 0) | (*p.add(whole) == b'.'));
    if crate::de::likely(fits & fine) {
        if let (Some(a), Some(b)) = (digits16(p, whole), digits16(p.add(n - after), after)) {
            let m = a * POW10[after] + b;
            let v = if crate::de::likely(m <= 1 << 53) { m as f64 / POW10F[after] } else { scale(m, -(after as i32))? };
            return Some(if neg != 0 { -v } else { v });
        }
    }
    let v = float_long(p, n)?;
    Some(if neg != 0 { -v } else { v })
}

/// The same for all others, without the sign.
#[inline(never)]
unsafe fn float_long(p: *const u8, n: usize) -> Option<f64> {
    // (A sign isn't expected here again.)
    if n == 0 || *p == b'-' || number_len(p) != n {
        return None;
    }
    let digit = |i: usize| (*p.add(i)).wrapping_sub(b'0');
    // All digits as one number, unless there are too many, and how many of them come after the point.
    let (mut m, mut after, mut i, mut count) = (0u64, 0i32, 0, 0);
    let mut seen = false;
    while i < n {
        let c = *p.add(i);
        if c == b'.' {
            (seen, i) = (true, i + 1);
            continue;
        }
        if c > b'9' {
            break;
        }
        let (d, t) = digits8(rd8(p.add(i)));
        if d == 8 && count <= 11 {
            m = m * 100_000_000 + conv8(t, 8);
            i += 8;
            after += 8 * seen as i32;
            count = if m == 0 { 0 } else { m.ilog10() + 1 };
            continue;
        }
        m = m.wrapping_mul(10).wrapping_add(digit(i) as u64);
        count += (count != 0 || c != b'0') as u32;
        after += seen as i32;
        i += 1;
    }
    let mut power = -after;
    if i < n {
        // The exponent.
        i += 1;
        let neg = *p.add(i) == b'-';
        i += (neg || *p.add(i) == b'+') as usize;
        let mut e = 0i32;
        while i < n {
            e = (10 * e + digit(i) as i32).min(100_000);
            i += 1;
        }
        power += if neg { -e } else { e };
    }
    if count <= 19 {
        if m == 0 {
            return Some(0.0);
        }
        if let Some(v) = scale(m, power) {
            return Some(v);
        }
    }
    let s = core::str::from_utf8_unchecked(core::slice::from_raw_parts(p, n));
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// `m` times ten to the power of `q`, rounded to the nearest double. `m` must not be zero. `None` if this isn't
/// enough to tell which one that is.
///
/// See "Number parsing at a gigabyte per second" by Daniel Lemire.
#[inline(always)]
fn scale(m: u64, q: i32) -> Option<f64> {
    if q.unsigned_abs() > 60 {
        return None;
    }
    let zeros = m.leading_zeros();
    let m = m << zeros;
    let (high, low) = POWERS[(q + 60) as usize];
    let x = m as u128 * high as u128;
    let (mut top, mut rest) = ((x >> 64) as u64, x as u64);
    if crate::de::unlikely(top & 0x1FF == 0x1FF) {
        // The rest of the power could make a difference.
        let more = (m as u128 * low as u128 >> 64) as u64;
        let over;
        (rest, over) = rest.overflowing_add(more);
        top += over as u64;
        if rest == u64::MAX {
            return None;
        }
    }
    let up = top >> 63;
    // One bit more than there will be.
    let mut v = top >> (9 + up);
    if crate::de::unlikely(rest <= 1) && v & 3 == 1 && v << (9 + up) == top {
        // Just in the middle between two of them, so it is the even one.
        if !(-4..=23).contains(&q) {
            return None;
        }
        v &= !1;
    }
    let v = (v + (v & 1)) >> 1;
    let exponent = (217_706 * q >> 16) + 63 + 1023 + up as i32 - zeros as i32;
    // (The highest bit of `v` isn't stored, but adds one to the exponent. If it was rounded up to the next power of
    // two, two.)
    Some(f64::from_bits(((exponent as u64 - 1) << 52) + v))
}

/// The first 128 bits of the powers of five from -60 to 60.
pub(crate) static POWERS: [(u64, u64); 121] = [
    (0xcdb02555653131b6, 0x3792f412cb06794d),
    (0x808e17555f3ebf11, 0xe2bbd88bbee40bd0),
    (0xa0b19d2ab70e6ed6, 0x5b6aceaeae9d0ec4),
    (0xc8de047564d20a8b, 0xf245825a5a445275),
    (0xfb158592be068d2e, 0xeed6e2f0f0d56712),
    (0x9ced737bb6c4183d, 0x55464dd69685606b),
    (0xc428d05aa4751e4c, 0xaa97e14c3c26b886),
    (0xf53304714d9265df, 0xd53dd99f4b3066a8),
    (0x993fe2c6d07b7fab, 0xe546a8038efe4029),
    (0xbf8fdb78849a5f96, 0xde98520472bdd033),
    (0xef73d256a5c0f77c, 0x963e66858f6d4440),
    (0x95a8637627989aad, 0xdde7001379a44aa8),
    (0xbb127c53b17ec159, 0x5560c018580d5d52),
    (0xe9d71b689dde71af, 0xaab8f01e6e10b4a6),
    (0x9226712162ab070d, 0xcab3961304ca70e8),
    (0xb6b00d69bb55c8d1, 0x3d607b97c5fd0d22),
    (0xe45c10c42a2b3b05, 0x8cb89a7db77c506a),
    (0x8eb98a7a9a5b04e3, 0x77f3608e92adb242),
    (0xb267ed1940f1c61c, 0x55f038b237591ed3),
    (0xdf01e85f912e37a3, 0x6b6c46dec52f6688),
    (0x8b61313bbabce2c6, 0x2323ac4b3b3da015),
    (0xae397d8aa96c1b77, 0xabec975e0a0d081a),
    (0xd9c7dced53c72255, 0x96e7bd358c904a21),
    (0x881cea14545c7575, 0x7e50d64177da2e54),
    (0xaa242499697392d2, 0xdde50bd1d5d0b9e9),
    (0xd4ad2dbfc3d07787, 0x955e4ec64b44e864),
    (0x84ec3c97da624ab4, 0xbd5af13bef0b113e),
    (0xa6274bbdd0fadd61, 0xecb1ad8aeacdd58e),
    (0xcfb11ead453994ba, 0x67de18eda5814af2),
    (0x81ceb32c4b43fcf4, 0x80eacf948770ced7),
    (0xa2425ff75e14fc31, 0xa1258379a94d028d),
    (0xcad2f7f5359a3b3e, 0x096ee45813a04330),
    (0xfd87b5f28300ca0d, 0x8bca9d6e188853fc),
    (0x9e74d1b791e07e48, 0x775ea264cf55347e),
    (0xc612062576589dda, 0x95364afe032a819e),
    (0xf79687aed3eec551, 0x3a83ddbd83f52205),
    (0x9abe14cd44753b52, 0xc4926a9672793543),
    (0xc16d9a0095928a27, 0x75b7053c0f178294),
    (0xf1c90080baf72cb1, 0x5324c68b12dd6339),
    (0x971da05074da7bee, 0xd3f6fc16ebca5e04),
    (0xbce5086492111aea, 0x88f4bb1ca6bcf585),
    (0xec1e4a7db69561a5, 0x2b31e9e3d06c32e6),
    (0x9392ee8e921d5d07, 0x3aff322e62439fd0),
    (0xb877aa3236a4b449, 0x09befeb9fad487c3),
    (0xe69594bec44de15b, 0x4c2ebe687989a9b4),
    (0x901d7cf73ab0acd9, 0x0f9d37014bf60a11),
    (0xb424dc35095cd80f, 0x538484c19ef38c95),
    (0xe12e13424bb40e13, 0x2865a5f206b06fba),
    (0x8cbccc096f5088cb, 0xf93f87b7442e45d4),
    (0xafebff0bcb24aafe, 0xf78f69a51539d749),
    (0xdbe6fecebdedd5be, 0xb573440e5a884d1c),
    (0x89705f4136b4a597, 0x31680a88f8953031),
    (0xabcc77118461cefc, 0xfdc20d2b36ba7c3e),
    (0xd6bf94d5e57a42bc, 0x3d32907604691b4d),
    (0x8637bd05af6c69b5, 0xa63f9a49c2c1b110),
    (0xa7c5ac471b478423, 0x0fcf80dc33721d54),
    (0xd1b71758e219652b, 0xd3c36113404ea4a9),
    (0x83126e978d4fdf3b, 0x645a1cac083126ea),
    (0xa3d70a3d70a3d70a, 0x3d70a3d70a3d70a4),
    (0xcccccccccccccccc, 0xcccccccccccccccd),
    (0x8000000000000000, 0x0000000000000000),
    (0xa000000000000000, 0x0000000000000000),
    (0xc800000000000000, 0x0000000000000000),
    (0xfa00000000000000, 0x0000000000000000),
    (0x9c40000000000000, 0x0000000000000000),
    (0xc350000000000000, 0x0000000000000000),
    (0xf424000000000000, 0x0000000000000000),
    (0x9896800000000000, 0x0000000000000000),
    (0xbebc200000000000, 0x0000000000000000),
    (0xee6b280000000000, 0x0000000000000000),
    (0x9502f90000000000, 0x0000000000000000),
    (0xba43b74000000000, 0x0000000000000000),
    (0xe8d4a51000000000, 0x0000000000000000),
    (0x9184e72a00000000, 0x0000000000000000),
    (0xb5e620f480000000, 0x0000000000000000),
    (0xe35fa931a0000000, 0x0000000000000000),
    (0x8e1bc9bf04000000, 0x0000000000000000),
    (0xb1a2bc2ec5000000, 0x0000000000000000),
    (0xde0b6b3a76400000, 0x0000000000000000),
    (0x8ac7230489e80000, 0x0000000000000000),
    (0xad78ebc5ac620000, 0x0000000000000000),
    (0xd8d726b7177a8000, 0x0000000000000000),
    (0x878678326eac9000, 0x0000000000000000),
    (0xa968163f0a57b400, 0x0000000000000000),
    (0xd3c21bcecceda100, 0x0000000000000000),
    (0x84595161401484a0, 0x0000000000000000),
    (0xa56fa5b99019a5c8, 0x0000000000000000),
    (0xcecb8f27f4200f3a, 0x0000000000000000),
    (0x813f3978f8940984, 0x4000000000000000),
    (0xa18f07d736b90be5, 0x5000000000000000),
    (0xc9f2c9cd04674ede, 0xa400000000000000),
    (0xfc6f7c4045812296, 0x4d00000000000000),
    (0x9dc5ada82b70b59d, 0xf020000000000000),
    (0xc5371912364ce305, 0x6c28000000000000),
    (0xf684df56c3e01bc6, 0xc732000000000000),
    (0x9a130b963a6c115c, 0x3c7f400000000000),
    (0xc097ce7bc90715b3, 0x4b9f100000000000),
    (0xf0bdc21abb48db20, 0x1e86d40000000000),
    (0x96769950b50d88f4, 0x1314448000000000),
    (0xbc143fa4e250eb31, 0x17d955a000000000),
    (0xeb194f8e1ae525fd, 0x5dcfab0800000000),
    (0x92efd1b8d0cf37be, 0x5aa1cae500000000),
    (0xb7abc627050305ad, 0xf14a3d9e40000000),
    (0xe596b7b0c643c719, 0x6d9ccd05d0000000),
    (0x8f7e32ce7bea5c6f, 0xe4820023a2000000),
    (0xb35dbf821ae4f38b, 0xdda2802c8a800000),
    (0xe0352f62a19e306e, 0xd50b2037ad200000),
    (0x8c213d9da502de45, 0x4526f422cc340000),
    (0xaf298d050e4395d6, 0x9670b12b7f410000),
    (0xdaf3f04651d47b4c, 0x3c0cdd765f114000),
    (0x88d8762bf324cd0f, 0xa5880a69fb6ac800),
    (0xab0e93b6efee0053, 0x8eea0d047a457a00),
    (0xd5d238a4abe98068, 0x72a4904598d6d880),
    (0x85a36366eb71f041, 0x47a6da2b7f864750),
    (0xa70c3c40a64e6c51, 0x999090b65f67d924),
    (0xd0cf4b50cfe20765, 0xfff4b4e3f741cf6d),
    (0x82818f1281ed449f, 0xbff8f10e7a8921a4),
    (0xa321f2d7226895c7, 0xaff72d52192b6a0d),
    (0xcbea6f8ceb02bb39, 0x9bf4f8a69f764490),
    (0xfee50b7025c36a08, 0x02f236d04753d5b4),
    (0x9f4f2726179a2245, 0x01d762422c946590),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Checking that something is a number, `true`, `false` or `null`, one at a time and eight at once.
    #[test]
    fn grammar_only() {
        const SIGNS: &[u8] = b"01-+.eExtrufalsn";
        let mut all: Vec<Vec<u8>> = vec![vec![]];
        // Everything of up to five of the first eight of these, and random longer ones.
        for n in 0..5 {
            for i in 0..all.len() {
                if all[i].len() == n {
                    let longer: Vec<_> = SIGNS[..8].iter().map(|&c| [&all[i][..], &[c]].concat()).collect();
                    all.extend(longer);
                }
            }
        }
        let mut x = 1u64;
        let mut rnd = |n: usize| {
            x = x.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
            (x >> 33) as usize % n
        };
        for word in ["true", "false", "null", "-1.25e+7", "10", "0.5", "123456789"] {
            for _ in 0..3000 {
                let mut w = word.as_bytes().to_vec();
                for _ in 0..rnd(3) {
                    let at = rnd(w.len() + 1);
                    w.splice(at..(at + rnd(2)).min(w.len()), (0..rnd(3)).map(|_| SIGNS[rnd(16)]));
                }
                all.push(w);
            }
        }
        for n in [7, 8, 62, 63, 64, 65, 200] {
            all.push(vec![b'7'; n]);
            all.push([&vec![b'7'; n - 2][..], b".5"].concat());
            all.push([&vec![b'7'; n - 1][..], b"."].concat());
        }
        for eight in all.chunks(8) {
            // (With commas in between, and the first one at position 0, as in an array.)
            let mut text = vec![b','];
            let (mut before, mut end) = ([0u32; 8], [0u32; 8]);
            for i in 0..8 {
                before[i] = text.len() as u32 - 1;
                text.extend(&eight[i % eight.len()]);
                end[i] = text.len() as u32;
                text.push(b',');
            }
            text.extend([0; 128]);
            let mut fine = [false; 8];
            for i in 0..8 {
                let word = &eight[i % eight.len()];
                fine[i] = serde_json::from_slice::<serde::de::IgnoredAny>(word).is_ok();
                let p = text[before[i] as usize + 1..].as_ptr();
                assert_eq!(!word.is_empty() && unsafe { is_plain(p, word.len()) }, fine[i], "{:?}", String::from_utf8_lossy(word));
            }
            #[cfg(all(
                target_arch = "x86_64",
                target_feature = "avx512f",
                target_feature = "avx512bw",
                target_feature = "avx512vl",
                target_feature = "bmi2"
            ))]
            unsafe {
                use core::arch::x86_64::*;
                let load = |x: &[u32; 8]| _mm256_loadu_si256(x.as_ptr() as *const _);
                let short = (0..8).all(|i| eight[i % eight.len()].len() < 8);
                assert_eq!(eight_plain(text.as_ptr(), load(&before), load(&end)), short && fine == [true; 8]);
            }
        }
    }
    fn pad(s: &str) -> Vec<u8> {
        let mut v = s.as_bytes().to_vec();
        v.extend([b' '; 32]);
        v
    }
    #[test]
    fn ints() {
        for s in
            ["0", "7", "10", "123", "9999999", "12345678", "123456789", "1234567890123456", "12345678901234567", "18446744073709551615"]
        {
            assert_eq!(unsafe { parse_u64(pad(s).as_ptr()) }, (s.parse().unwrap(), s.len()), "{s}");
        }
        let span = |s: &str| {
            let t = format!("{}{s},{}", "9".repeat(16), "9".repeat(16));
            let p = unsafe { t.as_ptr().add(16) };
            unsafe { (span_u64::<true>(p, s.len()), span_u64::<false>(p, s.len())) }
        };
        for s in ["", "x", "01", "00", "012345678", "18446744073709551616", "99999999999999999999", "-1"] {
            assert_eq!(unsafe { parse_u64(pad(s).as_ptr()) }.1, 0, "{s}");
            assert_eq!(span(s), (None, None), "{s}");
        }
        for s in [
            "1a",
            "1/",
            "1:",
            "1234567890a",
            "12345678/0",
            "1234567:90123456",
            " 1",
            "1 ",
            "\u{b1}1",
            "123456789012345\u{b1}",
            "1234567890123456x",
            "1x345678901234567",
            "123456789012345678x",
            "x23456789012345678",
            "0123456789012345678",
        ] {
            assert_eq!(span(s), (None, None), "{s}");
        }
        let mut x = 1u64;
        for i in 0..200_000u64 {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(i | 1);
            let v = x >> (x % 64);
            let s = v.to_string();
            assert_eq!(span(&s), (Some(v), Some(v)));
            for t in [",", "}", "]", " ", ".5", "e", "a", "\u{7f}"] {
                assert_eq!(unsafe { parse_u64(pad(&format!("{s}{t}")).as_ptr()) }, (v, s.len()));
            }
        }
    }
    /// All that has up to five characters, and a lot of what has more: the ways for short ones are right, or not
    /// taken.
    #[test]
    fn short() {
        let mut t = [b'7'; 64];
        let mut check = |s: &[u8]| {
            t[16..32].copy_from_slice(b",4.2.77\",1.0-0\".");
            t[24 - s.len()..24].copy_from_slice(s);
            let p = unsafe { t.as_ptr().add(24 - s.len()) };
            let want = float_of(s);
            let (got, whole) = unsafe { (short_float(p, s.len()), float(p, s.len())) };
            assert_eq!(whole.map(f64::to_bits), want.map(f64::to_bits), "{:?}", String::from_utf8_lossy(s));
            assert!(got.is_none() || got.map(f64::to_bits) == want.map(f64::to_bits), "{:?} {got:?}", String::from_utf8_lossy(s));
            if s.len() <= 8 && want.is_some() && s.iter().all(|c| b"0123456789.".contains(c)) {
                assert!(got.is_some(), "{:?}", String::from_utf8_lossy(s));
            }
            for max in [255, 65535, u32::MAX as u64, u64::MAX] {
                let want = std::str::from_utf8(s).ok().and_then(|s| s.parse::<u64>().ok().filter(|v| v.to_string() == s && *v <= max));
                assert_eq!(unsafe { digits(p, s.len(), max) }, want, "{:?}", String::from_utf8_lossy(s));
            }
        };
        fn float_of(s: &[u8]) -> Option<f64> {
            serde_json::from_slice::<f64>(s).ok().and_then(|_| std::str::from_utf8(s).unwrap().parse().ok())
        }
        const ALL: &[u8] = b"0159.-e/:,";
        for n in 0..6usize {
            for i in 0..ALL.len().pow(n as u32) {
                let s: Vec<u8> = (0..n as u32).map(|k| ALL[i / ALL.len().pow(k) % ALL.len()]).collect();
                check(&s);
            }
        }
        let mut x = 7u64;
        for _ in 0..300_000 {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let n = 6 + (x >> 60) as usize % 3;
            let s: Vec<u8> =
                (0..n).map(|i| b"0123456789012345678901234567890123456789..../:,e-+\xC3"[(x >> (5 * i)) as usize % 53 % 51]).collect();
            check(&s);
        }
    }
    #[test]
    fn floats() {
        // With something before and after it, as it is in the middle of a message.
        let get = |s: &str| {
            let t = format!("{}{s},{}", "9".repeat(16), "9".repeat(32));
            unsafe { float(t.as_ptr().add(16), s.len()) }
        };
        let check = |s: &str| {
            let v: f64 = s.parse().unwrap();
            assert_eq!(get(s).map(f64::to_bits), Some(v.to_bits()), "{s}");
        };
        for s in [
            "0",
            "-0",
            "0.0",
            "-0.0",
            "0.35",
            "1.5",
            "12.25",
            "40.7128",
            "-74.0060",
            "123456789.123456789",
            "1e5",
            "1E-7",
            "2.5e+10",
            "9007199254740992",
            "9007199254740993",
            "9007199254740994",
            "9007199254740995",
            "9007199254740993.0",
            "0.1234567",
            "0.12345678",
            "1234567.1234567",
            "5e-324",
            "2.2250738585072011e-308",
            "2.2250738585072014e-308",
            "1.7976931348623157e308",
            "0.000001",
            "1.0000000000000002",
            "123456789012345678901234567890",
            "0.018719005572966515",
            "0.0004198880638608611",
            "3.0053980442351304e-05",
            "-65.613616999999977",
            "0.0000000000000000000000000000000000000000000001",
            "1234567890123456789",
            "9999999999999999999",
            "18446744073709551615",
            "18446744073709551616",
            "1234567890123456.789",
            "1.2345678901234567890123",
            "1e60",
            "1e-60",
            "1e61",
            "0e999",
            "0.0e-999",
            "1e-999",
        ] {
            check(s);
        }
        let mut x = 99u64;
        let rounds = if cfg!(debug_assertions) { 30_000 } else { 400_000 };
        for i in 0..rounds {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(i | 1);
            let d = (x >> 40) % 9;
            let v = (x >> 20) as u32 as f64 / 10f64.powi(d as i32);
            check(&format!("{v:?}"));
            check(&format!("{:.*}", (x % 12) as usize, v));
            let r = f64::from_bits(x);
            if r.is_finite() {
                check(&format!("{r:?}"));
                check(&format!("{r:e}"));
            }
            // Any number of digits, with the point and an exponent anywhere.
            let digits = (x >> 5).wrapping_mul(0x9E37_79B9_7F4A_7C15).to_string();
            let n = 1 + (x >> 33) as usize % digits.len();
            let at = (x >> 13) as usize % (n + 1);
            let (a, b) = digits[..n].split_at(at);
            let a = if a.is_empty() || a.starts_with('0') { "0" } else { a };
            let e = ["", "e", "E+", "e-"][(x >> 50) as usize % 4];
            let e = if e.is_empty() { String::new() } else { format!("{e}{}", (x >> 7) % 40) };
            check(&if b.is_empty() { format!("{a}{e}") } else { format!("{a}.{b}{e}") });
            check(&format!("-{a}.{}{b}1{e}", "0".repeat((x >> 55) as usize % 12)));
            // Just between two of them, or nearly.
            let (m, e) = (x >> 11 | 1 << 52, (x >> 3) as usize % 5);
            let half = (2 * m as u128 + 1) * 5u128.pow(e as u32);
            for near in [half - 1, half, half + 1] {
                check(&near.to_string());
                check(&format!("{near}e{}", e % 3));
                check(&format!("{near}e-{}", 1 + e));
            }
        }
        // Not numbers.
        for s in [
            "",
            "-",
            "--1",
            "-.5",
            ".5",
            "1.",
            "01",
            "-01",
            "1.e5",
            "1e",
            "1e+",
            "+1",
            "00.5",
            "00",
            "1e999",
            "nan",
            "1.5.5",
            "1-",
            "1.5 ",
            " 1",
            "1..5",
            "0x1",
            "1.-5",
            "1/2",
            "1:2",
            "1.2:",
            "1234567890123456.",
            "12345678901234567.",
            "1.2345678901234567.",
            "0123456789.5",
        ] {
            assert_eq!(get(s), None, "{s}");
        }
    }
}
