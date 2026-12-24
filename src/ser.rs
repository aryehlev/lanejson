//! Serialization.
//!
//! The write position is passed and returned by value so it stays in a register,
//! keys are written as one fixed-size store with their comma, quotes and colon
//! already attached, and strings are copied and checked for escapes in the same
//! SIMD pass.

use std::borrow::Cow;

/// Every [`ToJson::write`] leaves at least this much room after the position it
/// returns. So for several keys and scalars it takes only one check, see [`ToJson::MOST`].
pub const SLACK: usize = 512;
/// Longest key literal (comma, quotes and colon included) with a fast path.
pub const KEY: usize = 32;

/// Growable output buffer. Reuse it to avoid allocating per message.
pub struct Writer {
    buf: Vec<u8>,
    end: *mut u8,
}

// Safety: `end` always points into `buf`, which `Writer` owns.
unsafe impl Send for Writer {}
unsafe impl Sync for Writer {}

impl Default for Writer {
    fn default() -> Self {
        Self::new()
    }
}

impl Writer {
    pub fn new() -> Self {
        Self::with_capacity(if cfg!(exact_buffers) { 0 } else { 1024 })
    }
    pub fn with_capacity(n: usize) -> Self {
        let mut buf: Vec<u8> = Vec::with_capacity(n.max(SLACK) + SLACK);
        let end = unsafe { buf.as_mut_ptr().add(buf.capacity()) };
        Writer { buf, end }
    }

    /// Serializes `value` and returns the bytes, which stay valid until the next call.
    #[inline]
    pub fn write<T: ToJson + ?Sized>(&mut self, value: &T) -> &[u8] {
        unsafe {
            self.buf.set_len(0);
            let start = self.buf.as_mut_ptr();
            let p = value.write(self, start);
            let len = p as usize - self.buf.as_ptr() as usize;
            self.buf.set_len(len);
        }
        &self.buf
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.buf
    }

    /// Makes sure at least `n` bytes can be written at `p`.
    #[inline(always)]
    pub unsafe fn room(&mut self, p: *mut u8, n: usize) -> *mut u8 {
        if crate::de::likely(self.end as usize - p as usize >= n) {
            p
        } else {
            self.grow(p, n)
        }
    }
    #[cold]
    #[inline(never)]
    unsafe fn grow(&mut self, p: *mut u8, n: usize) -> *mut u8 {
        let len = p as usize - self.buf.as_ptr() as usize;
        self.buf.set_len(len);
        if cfg!(exact_buffers) {
            self.buf.reserve_exact(n);
        } else {
            self.buf.reserve(n.max(self.buf.capacity()));
        }
        let base = self.buf.as_mut_ptr();
        self.end = base.add(self.buf.capacity());
        base.add(len)
    }

    /// Turns the position after the last member into a finished object or array.
    ///
    /// Members are all written with a leading comma; the first one is
    /// overwritten here by the opening bracket.
    #[inline(always)]
    pub unsafe fn close(&mut self, start: *mut u8, p: *mut u8, open: u8, close: u8) -> *mut u8 {
        let q = p.add((p == start) as usize);
        *start = open;
        self.end(q, close)
    }
    /// Writes the closing bracket of an object or array that has been opened.
    #[inline(always)]
    pub unsafe fn end(&mut self, p: *mut u8, close: u8) -> *mut u8 {
        *p = close;
        self.room(p.add(1), SLACK)
    }
}

/// Pads a key literal so it can be written with one fixed-size store.
pub const fn pad_key(k: &[u8]) -> [u8; KEY] {
    let mut o = [0u8; KEY];
    let mut i = 0;
    while i < k.len() && i < KEY {
        o[i] = k[i];
        i += 1;
    }
    o
}

/// Writes a key literal of `len` bytes.
#[inline(always)]
pub unsafe fn put_key(p: *mut u8, padded: &'static [u8; KEY], full: &'static [u8]) -> *mut u8 {
    if full.len() <= KEY {
        (p as *mut [u8; KEY]).write_unaligned(*padded);
    } else {
        // The derive macro rejects keys that wouldn't fit in the slack.
        core::ptr::copy_nonoverlapping(full.as_ptr(), p, full.len());
    }
    p.add(full.len())
}

/// A type that can be written as JSON. Implemented by `#[derive(ToJson)]`.
///
/// # Safety
/// `write` must only write inside the room it has checked for, and must leave
/// at least [`SLACK`] bytes free after the position it returns.
pub unsafe trait ToJson {
    /// If values never take up more than a few bytes: how many bytes [`put`](Self::put) may write to, which is at most 64.
    #[doc(hidden)]
    const MOST: usize = 0;

    /// Writes the value at `p` and returns the position after it.
    ///
    /// # Safety
    /// `p` must be the current position in `w`, with at least [`ENOUGH`] bytes free.
    unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8;

    /// The same without looking whether there is room for what comes after it, or how much there is. Only if `MOST` isn't 0.
    ///
    /// (That takes a branch which depends on how long everything before it is. Even if it is never taken, that is only
    /// certain when all of that has been converted, and in the meantime the CPU gets less far ahead.)
    ///
    /// # Safety
    /// There must be room for `MOST` bytes at `p`.
    #[doc(hidden)]
    #[inline(always)]
    unsafe fn put(&self, _: *mut u8) -> *mut u8 {
        unreachable!()
    }
}

/// What there has to be room for where [`ToJson::write`] is called.
pub const ENOUGH: usize = 256;
/// The same where a key of `key` bytes and its value are going to be written, and a closing bracket. `most` is the [`ToJson::MOST`]
/// of the value.
#[inline(always)]
pub const fn need(key: usize, most: usize) -> usize {
    (if key > KEY { key } else { KEY }) + (if most != 0 { 64 } else { ENOUGH }) + 1
}
/// Writes the value of a field, for which there is room.
#[inline(always)]
pub unsafe fn put_value<T: ToJson + ?Sized>(v: &T, w: &mut Writer, p: *mut u8) -> *mut u8 {
    if T::MOST != 0 {
        v.put(p)
    } else {
        v.write(w, p)
    }
}

/// Serializes to a new vector.
pub fn to_vec<T: ToJson + ?Sized>(value: &T) -> Vec<u8> {
    let mut w = Writer::new();
    w.write(value);
    w.into_vec()
}

/// Serializes to a new string.
pub fn to_string<T: ToJson + ?Sized>(value: &T) -> String {
    // Safety: every writer emits UTF-8.
    unsafe { String::from_utf8_unchecked(to_vec(value)) }
}

// ----------------------------------------------------------------- strings ---

static HEX: &[u8; 16] = b"0123456789abcdef";

/// Writes the escape for `c` (at most 6 bytes).
#[cold]
#[inline(never)]
unsafe fn put_escape(p: *mut u8, c: u8) -> *mut u8 {
    let short = match c {
        b'"' => b'"',
        b'\\' => b'\\',
        8 => b'b',
        9 => b't',
        10 => b'n',
        12 => b'f',
        13 => b'r',
        _ => {
            core::ptr::copy_nonoverlapping(b"\\u00".as_ptr(), p, 4);
            *p.add(4) = HEX[(c >> 4) as usize];
            *p.add(5) = HEX[(c & 15) as usize];
            return p.add(6);
        }
    };
    *p = b'\\';
    *p.add(1) = short;
    p.add(2)
}

#[cfg(all(target_arch = "x86_64", target_feature = "avx512bw", target_feature = "avx512vl", target_feature = "bmi2"))]
mod block {
    use core::arch::x86_64::*;
    pub const W: usize = 64;
    /// Copies `n` (1..=64) bytes and returns a mask of those needing an escape.
    #[inline(always)]
    pub unsafe fn copy(s: *const u8, n: usize, p: *mut u8) -> u64 {
        // Masked-off bytes are never read, so this can't run past the string.
        let k = _bzhi_u64(!0, n as u32);
        let v = _mm512_mask_loadu_epi8(_mm512_set1_epi8(b' ' as i8), k, s as *const i8);
        _mm512_storeu_si512(p as *mut _, v);
        let q = _mm512_cmpeq_epi8_mask(v, _mm512_set1_epi8(b'"' as i8));
        let b = _mm512_cmpeq_epi8_mask(v, _mm512_set1_epi8(b'\\' as i8));
        let c = _mm512_cmplt_epu8_mask(v, _mm512_set1_epi8(0x20));
        q | b | c
    }
}

#[cfg(all(target_arch = "x86_64", not(all(target_feature = "avx512bw", target_feature = "avx512vl", target_feature = "bmi2"))))]
mod block {
    use core::arch::x86_64::*;
    pub const W: usize = 16;
    #[inline(always)]
    pub unsafe fn copy(s: *const u8, n: usize, p: *mut u8) -> u64 {
        let v = if n == 16 { _mm_loadu_si128(s as *const _) } else { load_part(s, n) };
        _mm_storeu_si128(p as *mut _, v);
        let q = _mm_cmpeq_epi8(v, _mm_set1_epi8(b'"' as i8));
        let b = _mm_cmpeq_epi8(v, _mm_set1_epi8(b'\\' as i8));
        let l = _mm_set1_epi8(0x1f);
        let c = _mm_cmpeq_epi8(_mm_min_epu8(v, l), v);
        _mm_movemask_epi8(_mm_or_si128(_mm_or_si128(q, b), c)) as u32 as u64
    }
    #[inline(always)]
    unsafe fn load_part(s: *const u8, n: usize) -> __m128i {
        let (lo, hi) = super::gather(s, n);
        _mm_set_epi64x(hi as i64, lo as i64)
    }
}

#[cfg(target_arch = "aarch64")]
mod block {
    use core::arch::aarch64::*;
    pub const W: usize = 16;
    #[inline(always)]
    pub unsafe fn copy(s: *const u8, n: usize, p: *mut u8) -> u64 {
        let v = if n == 16 {
            vld1q_u8(s)
        } else {
            let (lo, hi) = super::gather(s, n);
            vcombine_u8(vcreate_u8(lo), vcreate_u8(hi))
        };
        vst1q_u8(p, v);
        let m = vorrq_u8(vorrq_u8(vceqq_u8(v, vdupq_n_u8(b'"')), vceqq_u8(v, vdupq_n_u8(b'\\'))), vcltq_u8(v, vdupq_n_u8(0x20)));
        // Four bits per byte; good enough for "any?" and for finding the first.
        let m = vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(vreinterpretq_u16_u8(m))));
        if m == 0 {
            0
        } else {
            1 << (m.trailing_zeros() / 4)
        }
    }
}

/// Escapes all characters of a block at once.
#[cfg(all(target_arch = "x86_64", target_feature = "avx512vbmi", target_feature = "avx512vbmi2", target_feature = "bmi2"))]
mod many {
    use core::arch::x86_64::*;
    /// The character behind the backslash, by the last six bits. That is enough, as only
    /// quotes, backslashes and those below 0x20 are looked up.
    static SHORT: [u8; 64] = {
        let mut t = [0; 64];
        t[b'"' as usize] = b'"';
        t[b'\\' as usize & 63] = b'\\';
        t[8] = b'b';
        t[9] = b't';
        t[10] = b'n';
        t[12] = b'f';
        t[13] = b'r';
        t
    };
    /// Writes `n` (1..=64) bytes, those in `which` escaped. Returns `None` if one of them needs
    /// a longer escape. Needs room for `2 * n + 64` bytes.
    #[inline(always)]
    pub unsafe fn put(p: *mut u8, s: *const u8, n: usize, which: u64) -> Option<*mut u8> {
        let v = _mm512_maskz_loadu_epi8(_bzhi_u64(!0, n as u32), s as *const i8);
        let short = _mm512_permutexvar_epi8(v, _mm512_loadu_si512(SHORT.as_ptr() as *const _));
        let low = _mm512_cmplt_epu8_mask(v, _mm512_set1_epi8(0x20)) & which;
        if low != 0 {
            let fine = _mm512_test_epi8_mask(short, short);
            // (0x1c looks like a backslash.)
            let other = _mm512_cmpeq_epi8_mask(v, _mm512_set1_epi8(0x1c));
            if low & (!fine | other) != 0 {
                return None;
            }
        }
        let v = _mm512_mask_mov_epi8(v, which, short);
        // Each one gets two bytes, and the first of them is left out again if it isn't needed.
        let half = |p: *mut u8, v: __m256i, which: u32, n: usize| {
            let pairs = _mm512_or_si512(_mm512_slli_epi16::<8>(_mm512_cvtepu8_epi16(v)), _mm512_set1_epi16(b'\\' as i16));
            let keep = _bzhi_u64(_pdep_u64(which as u64, 0x5555_5555_5555_5555) | 0xAAAA_AAAA_AAAA_AAAA, 2 * n as u32);
            _mm512_storeu_si512(p as *mut _, _mm512_maskz_compress_epi8(keep, pairs));
            p.add(keep.count_ones() as usize)
        };
        let p = half(p, _mm512_castsi512_si256(v), which as u32, n.min(32));
        if n <= 32 {
            return Some(p);
        }
        Some(half(p, _mm512_extracti64x4_epi64::<1>(v), (which >> 32) as u32, n - 32))
    }
}
/// Escapes all characters of a block at once, eight at a time.
#[cfg(any(
    target_arch = "aarch64",
    all(
        target_arch = "x86_64",
        target_feature = "ssse3",
        not(all(target_feature = "avx512bw", target_feature = "avx512vl", target_feature = "bmi2"))
    )
))]
mod many {
    use super::block::W;
    /// The character behind the backslash for those below 0x10, or 0 if there is none.
    static SHORT: [u8; 16] = *b"\0\0\0\0\0\0\0\0btn\0fr\0\0";
    /// Where the bytes come from if there is a backslash in front of each of eight characters, but only those
    /// are wanted that belong to a bit that is set.
    static SPREAD: [[u8; 16]; 256] = {
        let mut t = [[0xFF; 16]; 256];
        let mut m = 0;
        while m < 256 {
            let (mut i, mut n) = (0, 0);
            while i < 8 {
                if m >> i & 1 != 0 {
                    t[m][n] = 2 * i;
                    n += 1;
                }
                t[m][n] = 2 * i + 1;
                n += 1;
                i += 1;
            }
            m += 1;
        }
        t
    };

    /// Writes `n` (1..=16) bytes with a backslash in front of those that need one. They have been copied to `p`
    /// already. Returns `None` if one of them needs a longer escape. Needs room for `2 * n + 16` bytes.
    #[inline(always)]
    pub unsafe fn put(p: *mut u8, _: *const u8, n: usize, _: u64) -> Option<*mut u8> {
        let (first, second, which) = arch::pairs(p)?;
        let which = which & ((1u32 << n) - 1);
        let half = n.min(W / 2);
        let (a, b) = ((which & 0xFF) as usize, (which >> 8) as usize);
        arch::put(p, first, &SPREAD[a]);
        let p = p.add(half + a.count_ones() as usize);
        arch::put(p, second, &SPREAD[b]);
        Some(p.add(n - half + b.count_ones() as usize))
    }

    #[cfg(target_arch = "aarch64")]
    mod arch {
        use core::arch::aarch64::*;
        /// The 16 bytes at `p` with a backslash in front of each, those below 0x20 as what comes after it, and which
        /// ones need it.
        #[inline(always)]
        pub unsafe fn pairs(p: *const u8) -> Option<(uint8x16_t, uint8x16_t, u32)> {
            let v = vld1q_u8(p);
            let low = vcltq_u8(v, vdupq_n_u8(0x20));
            // (Those from 0x10 on get a zero as well.)
            let short = vqtbl1q_u8(vld1q_u8(super::SHORT.as_ptr()), v);
            if vmaxvq_u8(vbicq_u8(low, vtstq_u8(short, short))) != 0 {
                return None;
            }
            let backslash = vdupq_n_u8(b'\\');
            let which = vorrq_u8(low, vorrq_u8(vceqq_u8(v, vdupq_n_u8(b'"')), vceqq_u8(v, backslash)));
            let bits = vandq_u8(which, vreinterpretq_u8_u64(vdupq_n_u64(0x8040_2010_0804_0201)));
            let which = vaddv_u8(vget_low_u8(bits)) as u32 | (vaddv_u8(vget_high_u8(bits)) as u32) << 8;
            let v = vbslq_u8(low, short, v);
            Some((vzip1q_u8(backslash, v), vzip2q_u8(backslash, v), which))
        }
        #[inline(always)]
        pub unsafe fn put(p: *mut u8, pairs: uint8x16_t, from: &[u8; 16]) {
            vst1q_u8(p, vqtbl1q_u8(pairs, vld1q_u8(from.as_ptr())));
        }
    }
    #[cfg(target_arch = "x86_64")]
    mod arch {
        use core::arch::x86_64::*;
        #[inline(always)]
        pub unsafe fn pairs(p: *const u8) -> Option<(__m128i, __m128i, u32)> {
            let v = _mm_loadu_si128(p as *const _);
            let low = _mm_cmpeq_epi8(_mm_min_epu8(v, _mm_set1_epi8(0x1f)), v);
            // (Those from 0x10 on would get what belongs to others.)
            let short = _mm_shuffle_epi8(_mm_loadu_si128(super::SHORT.as_ptr() as *const _), _mm_adds_epu8(v, _mm_set1_epi8(0x70)));
            if _mm_movemask_epi8(_mm_and_si128(low, _mm_cmpeq_epi8(short, _mm_setzero_si128()))) != 0 {
                return None;
            }
            let backslash = _mm_set1_epi8(b'\\' as i8);
            let which = _mm_or_si128(low, _mm_or_si128(_mm_cmpeq_epi8(v, _mm_set1_epi8(b'"' as i8)), _mm_cmpeq_epi8(v, backslash)));
            let which = _mm_movemask_epi8(which) as u32;
            let v = _mm_or_si128(_mm_andnot_si128(low, v), _mm_and_si128(low, short));
            Some((_mm_unpacklo_epi8(backslash, v), _mm_unpackhi_epi8(backslash, v), which))
        }
        #[inline(always)]
        pub unsafe fn put(p: *mut u8, pairs: __m128i, from: &[u8; 16]) {
            _mm_storeu_si128(p as *mut _, _mm_shuffle_epi8(pairs, _mm_loadu_si128(from.as_ptr() as *const _)));
        }
    }
}
#[cfg(not(any(
    target_arch = "aarch64",
    all(
        target_arch = "x86_64",
        target_feature = "ssse3",
        not(all(target_feature = "avx512bw", target_feature = "avx512vl", target_feature = "bmi2"))
    ),
    all(target_arch = "x86_64", target_feature = "avx512vbmi", target_feature = "avx512vbmi2", target_feature = "bmi2")
)))]
mod many {
    #[inline(always)]
    pub unsafe fn put(_: *mut u8, _: *const u8, _: usize, _: u64) -> Option<*mut u8> {
        None
    }
}

/// Loads 1..=15 bytes without reading past the string; the rest are spaces.
#[allow(dead_code)]
#[inline(always)]
unsafe fn gather(s: *const u8, n: usize) -> (u64, u64) {
    const SP: u64 = 0x2020_2020_2020_2020;
    let r8 = |p: *const u8| (p as *const u64).read_unaligned();
    let r4 = |p: *const u8| (p as *const u32).read_unaligned() as u64;
    if n >= 8 {
        let lo = r8(s);
        let hi = r8(s.add(n - 8));
        let sh = 8 * (16 - n) as u32; // 8..=64
        (lo, if n == 8 { SP } else { (hi >> sh) | (SP << (64 - sh)) })
    } else if n >= 4 {
        let lo = r4(s);
        let hi = r4(s.add(n - 4));
        let v = lo | hi << (8 * (n - 4));
        (v | (SP << (8 * n as u32)), SP)
    } else {
        let v = *s as u64 | (*s.add(n / 2) as u64) << (8 * (n / 2)) | (*s.add(n - 1) as u64) << (8 * (n - 1));
        (v | (SP << (8 * n as u32)), SP)
    }
}

/// Strings are escaped in pieces of at most this many bytes, as each piece needs
/// room for the case that every byte has to be escaped.
const PIECE: usize = 4096;

/// Writes `s` quoted and escaped.
#[inline(always)]
pub unsafe fn put_str(w: &mut Writer, p: *mut u8, s: &str) -> *mut u8 {
    let n = s.len();
    if crate::de::unlikely(n > PIECE) {
        return put_long_str(w, p, s);
    }
    let p = w.room(p, n * 6 + SLACK + 2 + block::W);
    *p = b'"';
    let p = put_piece(p.add(1), s.as_ptr(), n);
    *p = b'"';
    p.add(1)
}
#[inline(never)]
unsafe fn put_long_str(w: &mut Writer, p: *mut u8, s: &str) -> *mut u8 {
    *p = b'"';
    let mut p = p.add(1);
    for c in s.as_bytes().chunks(PIECE) {
        p = w.room(p, c.len() * 6 + SLACK + 2 + block::W);
        p = put_piece(p, c.as_ptr(), c.len());
    }
    *p = b'"';
    p.add(1)
}
/// Escapes `n` bytes. There must be room for `6 * n + block::W`.
#[inline(always)]
unsafe fn put_piece(mut p: *mut u8, mut src: *const u8, mut n: usize) -> *mut u8 {
    while n > 0 {
        let k = n.min(block::W);
        let m = block::copy(src, k, p);
        if crate::de::likely(m == 0) {
            p = p.add(k);
            src = src.add(k);
            n -= k;
        } else if let Some(end) = many::put(p, src, k, m) {
            p = end;
            src = src.add(k);
            n -= k;
        } else {
            let k = m.trailing_zeros() as usize;
            p = put_escape(p.add(k), *src.add(k));
            src = src.add(k + 1);
            n -= k + 1;
        }
    }
    p
}

/// Writes text that is already valid JSON.
#[inline(always)]
pub unsafe fn put_raw(w: &mut Writer, p: *mut u8, s: &str) -> *mut u8 {
    let p = w.room(p, s.len() + SLACK);
    core::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
    p.add(s.len())
}

// ----------------------------------------------------------------- numbers ---

/// Eight decimal digits of `v < 10^8`, most significant in the lowest byte.
#[allow(dead_code)]
#[inline(always)]
fn bcd8(v: u32) -> u64 {
    let hi = (v / 10_000) as u64;
    let lo = (v % 10_000) as u64;
    let m = hi | (lo << 32);
    let top = ((m * 10486) >> 20) & ((0x7F << 32) | 0x7F);
    let bot = m - 100 * top;
    let h = (bot << 16) + top;
    let t = ((h * 103) >> 10) & 0x000F_000F_000F_000F;
    t + ((h - 10 * t) << 8)
}

#[allow(dead_code)]
#[inline(always)]
unsafe fn put8(p: *mut u8, digits: u64) {
    (p as *mut u64).write_unaligned((digits | 0x3030_3030_3030_3030).to_le());
}

/// Number of decimal digits in `v`.
#[inline(always)]
fn digit_count(v: u32) -> usize {
    // Kendall Willets' table method.
    static T: [u64; 32] = {
        let mut t = [0u64; 32];
        let mut i = 0;
        while i < 32 {
            let lo = 1u64 << i;
            let mut d = 1;
            let mut p = 10u64;
            while p <= lo {
                p *= 10;
                d += 1;
            }
            // p is the smallest power of ten above lo
            t[i] = if p < (1u64 << (i + 1)) { ((d + 1) << 32) - p } else { d << 32 };
            i += 1;
        }
        t
    };
    ((v as u64 + T[(31 - (v | 1).leading_zeros()) as usize]) >> 32) as usize
}

/// Whether digits are made with AVX-512's multiply-add.
#[cfg(all(target_arch = "x86_64", target_feature = "avx512ifma", target_feature = "avx512vbmi"))]
mod digits {
    use core::arch::x86_64::*;

    /// The last bytes of eight 64-bit numbers, in two registers.
    static LAST: [u8; 32] = {
        let mut t = [0; 32];
        let mut i = 0;
        while i < 16 {
            t[i] = 8 * i as u8;
            i += 1;
        }
        t
    };

    /// All digits of eight-digit numbers at once, each in a lane of its own.
    #[inline(always)]
    unsafe fn all(v: u32) -> __m512i {
        lanes(v, _mm512_set1_epi64(b'0' as i64))
    }
    /// Adds each digit to a lane of `to`.
    ///
    /// `v / 10^k` times 2^52, without what is above 2^52, is the fraction that remains
    /// when the digits further left are gone. Ten times that is one digit, and a
    /// fraction again.
    #[inline(always)]
    unsafe fn lanes(v: u32, to: __m512i) -> __m512i {
        const fn part(k: u32) -> i64 {
            // Rounded up, except for the longest fraction, where that would be too much
            // for the largest numbers. That one gets an addend instead.
            (((1u64 << 52) / 10u64.pow(k)) + (k != 8) as u64) as i64
        }
        let parts = _mm512_setr_epi64(part(8), part(7), part(6), part(5), part(4), part(3), part(2), part(1));
        let addend = _mm512_castsi128_si512(_mm_cvtsi64_si128(27_370_496));
        let rest = _mm512_madd52lo_epu64(addend, _mm512_set1_epi64(v as i64), parts);
        _mm512_madd52hi_epu64(to, rest, _mm512_set1_epi64(10))
    }
    /// Writes 16 bytes, starting with the last `n` digits (1..=8) of `v`.
    #[inline(always)]
    pub unsafe fn put8(p: *mut u8, v: u32, n: usize) {
        let from = _mm_loadu_si128(LAST.as_ptr().add(8 - n) as *const _);
        let d = _mm512_permutexvar_epi8(_mm512_castsi128_si512(from), all(v));
        _mm_storeu_si128(p as *mut _, _mm512_castsi512_si128(d));
    }
    /// Writes 16 bytes, starting with the last `n` digits of `hi` and all of `lo`.
    #[inline(always)]
    pub unsafe fn put16(p: *mut u8, hi: u32, lo: u32, n: usize) {
        let from = _mm_loadu_si128(LAST.as_ptr().add(8 - n) as *const _);
        let d = _mm512_permutex2var_epi8(all(hi), _mm512_castsi128_si512(from), all(lo));
        _mm_storeu_si128(p as *mut _, _mm512_castsi512_si128(d));
    }

    /// Where each byte of a number with a point comes from. The first half is for numbers that
    /// start with the first digit, the second one for those that start with the second.
    static POINT: [[[u8; 32]; 2]; 21] = {
        let mut t = [[[0; 32]; 2]; 21];
        let mut k = 0;
        while k < 21 {
            let mut skip = 0;
            while skip < 2 {
                let mut digit = start(k, skip);
                let mut i = 0;
                while i < 32 {
                    // Eight bytes for each digit. The second one is a point, the third one a zero,
                    // and the fourth one is the 17th digit.
                    t[k][skip][i] = if digit == 16 - k as i32 && i as i32 == digit - start(k, skip) {
                        1
                    } else {
                        digit += 1;
                        match digit - 1 {
                            d @ 0..=15 => 8 * d as u8,
                            16 => 3,
                            _ => 2,
                        }
                    };
                    i += 1;
                }
                skip += 1;
            }
            k += 1;
        }
        t
    };
    /// There is at least one digit in front of the point.
    const fn start(k: usize, skip: usize) -> i32 {
        if (skip as i32) < 15 - k as i32 {
            skip as i32
        } else {
            15 - k as i32
        }
    }
    /// A bit for the first digit behind the point.
    static BEHIND: [[u32; 2]; 21] = {
        let mut t = [[0; 2]; 21];
        let mut k = 0;
        while k < 21 {
            t[k] = [2 << (16 - k as i32 - start(k, 0)), 2 << (16 - k as i32 - start(k, 1))];
            k += 1;
        }
        t
    };
    /// Writes the 16 digits of `int` and one more, with a point in front of the last `k + 1` of them,
    /// and without zeros at either end that aren't needed. Needs room for 32 bytes.
    #[inline(always)]
    pub unsafe fn put_point(p: *mut u8, int: u64, last: u64, k: usize) -> *mut u8 {
        let skip = (int < 1_000_000_000_000_000) as usize;
        let hi = int / 100_000_000;
        let lo = int - hi * 100_000_000;
        const CHARS: u64 = u32::from_le_bytes([b'0', b'.', b'0', b'0']) as u64;
        let first = lanes(hi as u32, _mm512_set1_epi64((CHARS + (last << 24)) as i64));
        let second = lanes(lo as u32, _mm512_set1_epi64(b'0' as i64));
        let from = _mm256_loadu_si256(POINT.get_unchecked(k)[skip].as_ptr() as *const _);
        let all = _mm512_castsi512_si256(_mm512_permutex2var_epi8(first, _mm512_castsi256_si512(from), second));
        _mm256_storeu_si256(p as *mut _, all);
        let used = _mm256_cmpneq_epi8_mask(all, _mm256_set1_epi8(b'0' as i8)) | BEHIND.get_unchecked(k)[skip];
        p.add(32 - used.leading_zeros() as usize)
    }
}

#[cfg(not(all(target_arch = "x86_64", target_feature = "avx512ifma", target_feature = "avx512vbmi")))]
mod digits {
    #[inline(always)]
    pub unsafe fn put8(p: *mut u8, v: u32, n: usize) {
        super::put8(p, super::bcd8(v) >> (64 - 8 * n as u32));
    }
    #[cfg(all(target_arch = "x86_64", target_feature = "sse4.1"))]
    #[inline(always)]
    pub unsafe fn put16(p: *mut u8, hi: u32, lo: u32, n: usize) {
        use core::arch::x86_64::*;
        // The steps of `bcd8` for both halves at once: divide by 10^4, 100 and 10, by
        // multiplying, and put each remainder next to its quotient.
        let v = _mm_set_epi64x(lo as i64, hi as i64);
        let q = _mm_srli_epi64::<45>(_mm_mul_epu32(v, _mm_set1_epi64x(3_518_437_209)));
        let r = _mm_sub_epi64(v, _mm_mul_epu32(q, _mm_set1_epi64x(10_000)));
        let v = _mm_or_si128(q, _mm_slli_epi64::<32>(r));
        let q = _mm_srli_epi16::<3>(_mm_mulhi_epu16(v, _mm_set1_epi16(5243)));
        let r = _mm_sub_epi16(v, _mm_mullo_epi16(q, _mm_set1_epi16(100)));
        let v = _mm_or_si128(q, _mm_slli_epi32::<16>(r));
        let q = _mm_mulhi_epu16(v, _mm_set1_epi16(6554));
        let r = _mm_sub_epi16(v, _mm_mullo_epi16(q, _mm_set1_epi16(10)));
        let v = _mm_or_si128(_mm_or_si128(q, _mm_slli_epi16::<8>(r)), _mm_set1_epi8(b'0' as i8));
        // Drop the leading zeros.
        static FROM: [u8; 32] = {
            let mut t = [0x80; 32];
            let mut i = 0;
            while i < 16 {
                t[i] = i as u8;
                i += 1;
            }
            t
        };
        let from = _mm_loadu_si128(FROM.as_ptr().add(8 - n) as *const _);
        _mm_storeu_si128(p as *mut _, _mm_shuffle_epi8(v, from));
    }
    #[cfg(not(all(target_arch = "x86_64", target_feature = "sse4.1")))]
    #[inline(always)]
    pub unsafe fn put16(p: *mut u8, hi: u32, lo: u32, n: usize) {
        put8(p, hi, n);
        put8(p.add(n), lo, 8);
    }
}

/// Writes up to 20 digits, and up to 16 bytes past the last one.
#[inline(always)]
pub(crate) unsafe fn put_u64(p: *mut u8, v: u64) -> *mut u8 {
    if v < 100_000_000 {
        let n = digit_count(v as u32);
        digits::put8(p, v as u32, n);
        return p.add(n);
    }
    let (hi, lo) = (v / 100_000_000, (v % 100_000_000) as u32);
    // Everything that follows has to wait until it is known where it goes. For ids and
    // times, most of which have nine or ten digits, that doesn't take a division.
    let n = if crate::de::likely(v < 10_000_000_000) {
        1 + (v >= 1_000_000_000) as usize
    } else if hi < 100_000_000 {
        digit_count(hi as u32)
    } else {
        return put_u64_long(p, v);
    };
    digits::put16(p, hi as u32, lo, n);
    p.add(n + 8)
}
/// For numbers of 17 digits and more.
#[inline(never)]
unsafe fn put_u64_long(p: *mut u8, v: u64) -> *mut u8 {
    const E16: u64 = 10_000_000_000_000_000;
    let (hi, lo) = ((v / E16) as u32, v % E16);
    let n = digit_count(hi);
    digits::put8(p, hi, n);
    digits::put16(p.add(n), (lo / 100_000_000) as u32, (lo % 100_000_000) as u32, 8);
    p.add(n + 16)
}

/// The shortest decimal numbers that read back as the same `f64`.
///
/// Nearly all numbers that turn up are neither tiny nor huge. For these no table of powers with
/// more digits than fit, no estimate and no special case is needed, as everything is exact:
///
/// `v = m * 2^q`, and `k` is chosen such that the distance to the next `f64`, times `10^k`, is
/// at least 0.1 and less than 1. `v * 10^k` has 15 or 16 digits before the point then. There can
/// be at most one integer between it and the middle of the way to the next `f64` on either side.
/// If there is one it is the answer, with its zeros at the end removed, because all decimals with
/// fewer digits are integers here as well. Otherwise one digit more is enough.
mod shortest {
    /// From 2^-16, which is the first power of two above 0.00001, ...
    const FROM: u64 = 1023 - 16;
    /// ... to 2^52.
    const N: usize = 68;

    /// By the exponent: the distance to the next number times `10^k`, in units of 2^-53.
    static STEP: [u64; N] = {
        let mut t = [0; N];
        let mut i = 0;
        while i < N {
            // `10^k * 2^(53 + q)`, which is `5^k * 2^(53 + q + k)`. (`q` is `i - 68`.)
            t[i] = 5u64.pow(K[i] as u32) << (i as u32 + K[i] as u32 - 15);
            i += 1;
        }
        t
    };
    /// By the exponent: how many digits of `v * 10^k` belong behind the point.
    static K: [u8; N] = {
        let mut t = [0; N];
        let mut i = 0;
        while i < N {
            // `10^k` is the largest power of ten below `2^-q`.
            let limit = 1u128 << (68 - i);
            let mut p = 1u128;
            while p * 10 < limit {
                p *= 10;
                t[i] += 1;
            }
            i += 1;
        }
        t
    };

    pub struct Decimal {
        /// Up to 16 digits.
        pub int: u64,
        /// One digit more.
        pub last: u64,
        /// How many of the 16 digits belong behind the point.
        pub k: usize,
    }

    /// `None` for tiny and huge numbers and for those that aren't any.
    #[inline(always)]
    pub fn decimal(v: f64) -> Option<Decimal> {
        // (Everything is moved out at the ends here. With masks the compiler makes each of these depend on the number before, by
        // writing to a part of a register only. That takes twice the time.)
        let bits = v.to_bits();
        // Zero is taken for a number between 1 and 2 that has no bit set.
        let zero = bits << 1 == 0;
        let at = if zero { 16 } else { (bits << 1 >> 53).wrapping_sub(FROM) };
        if crate::de::unlikely(at >= N as u64) {
            return None;
        }
        // `m * 2^11`
        let m = if zero { 0 } else { bits << 11 | 1 << 63 };
        let (step, k) = unsafe { (*STEP.get_unchecked(at as usize), *K.get_unchecked(at as usize)) };
        let exact = m as u128 * step as u128;
        let (int, part) = ((exact >> 64) as u64, exact as u64);
        // Numbers right in the middle belong to the neighbour whose last bit is 0. (`step` has
        // zeros enough at the end for adding one not to matter otherwise.)
        let half = (step << 10) + (!bits & 1);
        let below = part < half;
        let (_, above) = part.overflowing_add(half);
        // The nearest digit, and the even one if there are two.
        let next = part as u128 * 10 + (1 << 63);
        let next = if part == 1 << 62 { 2 } else { (next >> 64) as u64 };
        Some(Decimal { int: int + above as u64, last: if below | above { 0 } else { next }, k: k as usize })
    }
}

/// Writes the shortest decimal that reads back as `v`; non-finite values become `null`.
#[cfg(all(target_arch = "x86_64", target_feature = "avx512ifma", target_feature = "avx512vbmi"))]
#[inline(always)]
pub(crate) unsafe fn put_f64(p: *mut u8, v: f64) -> *mut u8 {
    match shortest::decimal(v) {
        Some(d) => {
            *p = b'-';
            digits::put_point(p.add(v.is_sign_negative() as usize), d.int, d.last, d.k)
        }
        None => put_f64_slow(p, v),
    }
}
#[cfg(not(all(target_arch = "x86_64", target_feature = "avx512ifma", target_feature = "avx512vbmi")))]
#[inline(always)]
pub(crate) unsafe fn put_f64(p: *mut u8, v: f64) -> *mut u8 {
    // Prices and coordinates almost always have at most six decimals. If
    // `r / 10^6 == v` with at most 15 digits then no other decimal of up to 15
    // digits maps to `v`, so `r` with trailing zeros removed is the shortest.
    let a = v.abs();
    let r = (a * 1e6 + 0.5) as u64;
    // (Below 0.00001, and only then, scientific notation is shorter.)
    if crate::de::likely(a < 1e8 && r as f64 / 1e6 == a && r.wrapping_sub(1) >= 9) {
        *p = b'-';
        let p = p.add(v.is_sign_negative() as usize);
        let (int, frac) = (r / 1_000_000, (r % 1_000_000) as u32);
        let n = digit_count(int as u32);
        digits::put8(p, int as u32, n);
        let p = p.add(n);
        *p = b'.';
        // Six fraction digits in the low bytes, then find the last nonzero one.
        let f = bcd8(frac * 100);
        put8(p.add(1), f);
        let used = 8 - ((f | 1).leading_zeros() / 8) as usize;
        return p.add(1 + used);
    }
    put_f64_long(p, v)
}
#[cfg(not(all(target_arch = "x86_64", target_feature = "avx512ifma", target_feature = "avx512vbmi")))]
#[inline(never)]
unsafe fn put_f64_long(p: *mut u8, v: f64) -> *mut u8 {
    let Some(d) = shortest::decimal(v) else { return put_f64_slow(p, v) };
    *p = b'-';
    let p = p.add(v.is_sign_negative() as usize);
    // All digits, with zeros in front of them and behind them.
    let mut all = [b'0'; 64];
    const FIRST: usize = 16;
    let (hi, lo) = (bcd8((d.int / 100_000_000) as u32), bcd8((d.int % 100_000_000) as u32));
    let to = all.as_mut_ptr().add(FIRST);
    put8(to, hi);
    put8(to.add(8), lo);
    *to.add(16) = b'0' + d.last as u8;
    let point = FIRST + 16 - d.k;
    let start = (FIRST + (d.int < 1_000_000_000_000_000) as usize).min(point - 1);
    // How many digits there are up to the last one that isn't zero.
    let n = if d.last != 0 {
        17
    } else if lo != 0 {
        16 - (lo.leading_zeros() / 8) as usize
    } else {
        8 - (hi.leading_zeros() / 8) as usize
    };
    core::ptr::copy_nonoverlapping(all.as_ptr().add(start), p, 16);
    let p = p.add(point - start);
    *p = b'.';
    core::ptr::copy_nonoverlapping(all.as_ptr().add(point), p.add(1), 24);
    p.add(1 + (FIRST + n).max(point + 1) - point)
}
#[inline(never)]
unsafe fn put_f64_slow(p: *mut u8, v: f64) -> *mut u8 {
    if !v.is_finite() {
        core::ptr::copy_nonoverlapping(b"null".as_ptr(), p, 4);
        return p.add(4);
    }
    put_zmij(p, v)
}
/// Writes a finite number.
#[inline(always)]
unsafe fn put_zmij<T: zmij::Float>(p: *mut u8, v: T) -> *mut u8 {
    let mut b = zmij::Buffer::new();
    let s = b.format_finite(v);
    let (from, n) = (s.as_ptr(), s.len());
    if core::ptr::eq(from, core::ptr::from_ref(&b).cast()) {
        // Always as many bytes, which takes less time than finding out how many.
        core::ptr::copy_nonoverlapping(core::ptr::from_ref(&b), p.cast(), 1);
    } else {
        core::ptr::copy_nonoverlapping(from, p, n);
    }
    p.add(n)
}

// ------------------------------------------------------------------- types ---

macro_rules! via_str {
    ($($t:ty)*) => {$(
        unsafe impl ToJson for $t {
            #[inline(always)]
            unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 { put_str(w, p, self) }
        }
    )*};
}
via_str!(str String Cow<'_, str>);

macro_rules! uint {
    ($($t:ty)*) => {$(
        unsafe impl ToJson for $t {
            const MOST: usize = 40;
            #[inline(always)]
            unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 { w.room(self.put(p), SLACK) }
            #[inline(always)]
            unsafe fn put(&self, p: *mut u8) -> *mut u8 { put_u64(p, *self as u64) }
        }
    )*};
}
uint!(u8 u16 u32 u64 usize);
macro_rules! int {
    ($($t:ty)*) => {$(
        unsafe impl ToJson for $t {
            const MOST: usize = 40;
            #[inline(always)]
            unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 { w.room(self.put(p), SLACK) }
            #[inline(always)]
            unsafe fn put(&self, p: *mut u8) -> *mut u8 {
                *p = b'-';
                put_u64(p.add((*self < 0) as usize), (*self as i64).unsigned_abs())
            }
        }
    )*};
}
int!(i8 i16 i32 i64 isize);

unsafe impl ToJson for f64 {
    const MOST: usize = 48;
    #[inline(always)]
    unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
        w.room(self.put(p), SLACK)
    }
    #[inline(always)]
    unsafe fn put(&self, p: *mut u8) -> *mut u8 {
        put_f64(p, *self)
    }
}
unsafe impl ToJson for f32 {
    const MOST: usize = 24;
    #[inline(always)]
    unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
        w.room(self.put(p), SLACK)
    }
    #[inline(always)]
    unsafe fn put(&self, p: *mut u8) -> *mut u8 {
        if self.is_finite() {
            put_zmij(p, *self)
        } else {
            core::ptr::copy_nonoverlapping(b"null".as_ptr(), p, 4);
            p.add(4)
        }
    }
}
unsafe impl ToJson for bool {
    const MOST: usize = 8;
    #[inline(always)]
    unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
        w.room(self.put(p), SLACK)
    }
    #[inline(always)]
    unsafe fn put(&self, p: *mut u8) -> *mut u8 {
        let s: [u8; 8] = if *self { *b"true    " } else { *b"false   " };
        (p as *mut [u8; 8]).write_unaligned(s);
        p.add(5 - *self as usize)
    }
}
unsafe impl ToJson for () {
    const MOST: usize = 4;
    #[inline(always)]
    unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
        w.room(self.put(p), SLACK)
    }
    #[inline(always)]
    unsafe fn put(&self, p: *mut u8) -> *mut u8 {
        (p as *mut [u8; 4]).write_unaligned(*b"null");
        p.add(4)
    }
}
unsafe impl<T: ToJson> ToJson for Option<T> {
    // (None of the others is shorter than `null`.)
    const MOST: usize = T::MOST;
    #[inline(always)]
    unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
        match self {
            Some(v) => v.write(w, p),
            None => ().write(w, p),
        }
    }
    #[inline(always)]
    unsafe fn put(&self, p: *mut u8) -> *mut u8 {
        match self {
            Some(v) => v.put(p),
            None => ().put(p),
        }
    }
}
unsafe impl<T: ToJson + ?Sized> ToJson for &T {
    const MOST: usize = T::MOST;
    #[inline(always)]
    unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
        (**self).write(w, p)
    }
    #[inline(always)]
    unsafe fn put(&self, p: *mut u8) -> *mut u8 {
        (**self).put(p)
    }
}
unsafe impl<T: ToJson + ?Sized> ToJson for Box<T> {
    const MOST: usize = T::MOST;
    #[inline(always)]
    unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
        (**self).write(w, p)
    }
    #[inline(always)]
    unsafe fn put(&self, p: *mut u8) -> *mut u8 {
        (**self).put(p)
    }
}
unsafe impl<T: ToJson> ToJson for [T] {
    #[inline]
    unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
        if self.is_empty() {
            (p as *mut [u8; 2]).write_unaligned(*b"[]");
            return w.room(p.add(2), SLACK);
        }
        // `room` may move the buffer, so remember the start as an offset.
        let start = w.mark(p);
        let mut p = p;
        if T::MOST != 0 {
            for part in self.chunks(64) {
                p = w.room(p, part.len() * (1 + T::MOST) + SLACK);
                for v in part {
                    *p = b',';
                    p = v.put(p.add(1));
                }
            }
        } else {
            for v in self {
                *p = b',';
                p = v.write(w, p.add(1));
            }
        }
        *w.at(start) = b'[';
        w.end(p, b']')
    }
}
unsafe impl<T: ToJson> ToJson for Vec<T> {
    #[inline(always)]
    unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
        self.as_slice().write(w, p)
    }
}

macro_rules! tuple {
    ($($i:tt $t:ident)*) => {
        unsafe impl<$($t: ToJson),*> ToJson for ($($t,)*) {
            #[inline]
            unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
                let start = w.mark(p);
                $(
                    // (There is always room for four short ones.)
                    let p = if $t::MOST == 0 { w.room(p, 1 + ENOUGH) } else { p };
                    *p = b',';
                    let p = put_value(&self.$i, w, p.add(1));
                )*
                let s = w.at(start);
                w.close(s, p, b'[', b']')
            }
        }
    };
}
tuple!(0 A);
tuple!(0 A 1 B);
tuple!(0 A 1 B 2 C);
tuple!(0 A 1 B 2 C 3 D);

impl Writer {
    /// Remembers a position across writes that may move the buffer.
    #[inline(always)]
    pub fn mark(&self, p: *mut u8) -> usize {
        p as usize - self.buf.as_ptr() as usize
    }
    /// The current address of a remembered position.
    #[inline(always)]
    pub unsafe fn at(&mut self, mark: usize) -> *mut u8 {
        self.buf.as_mut_ptr().add(mark)
    }
}

/// Map keys: anything that can be written as a string.
pub trait ToKey {
    unsafe fn write_key(&self, w: &mut Writer, p: *mut u8) -> *mut u8;
}
impl<T: AsRef<str>> ToKey for T {
    #[inline(always)]
    unsafe fn write_key(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
        put_str(w, p, self.as_ref())
    }
}
unsafe impl<K: ToKey, V: ToJson> ToJson for std::collections::BTreeMap<K, V> {
    unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
        write_map(w, p, self.iter())
    }
}
unsafe impl<K: ToKey, V: ToJson, S> ToJson for std::collections::HashMap<K, V, S> {
    unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
        write_map(w, p, self.iter())
    }
}
#[inline(always)]
unsafe fn write_map<'a, K: ToKey + 'a, V: ToJson + 'a>(
    w: &mut Writer,
    mut p: *mut u8,
    it: impl Iterator<Item = (&'a K, &'a V)>,
) -> *mut u8 {
    let start = w.mark(p);
    for (k, v) in it {
        *p = b',';
        p = k.write_key(w, p.add(1));
        *p = b':';
        p = v.write(w, p.add(1));
    }
    let s = w.at(start);
    w.close(s, p, b'{', b'}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers() {
        let mut w = Writer::new();
        let mut check = |v: u64| {
            assert_eq!(w.write(&v), v.to_string().as_bytes());
            assert_eq!(w.write(&(v as i64)), (v as i64).to_string().as_bytes());
            assert_eq!(w.write(&(v as u32)), (v as u32).to_string().as_bytes());
            assert_eq!(w.write(&(v as i8)), (v as i8).to_string().as_bytes());
        };
        for e in 0..20 {
            for d in 0..3 {
                check(10u64.pow(e).wrapping_sub(1).wrapping_add(d));
            }
        }
        for v in [0, u32::MAX as u64, u64::MAX, i64::MAX as u64, i64::MIN as u64] {
            check(v);
        }
        let mut x = 1u64;
        for i in 0..2_000_000u64 {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(i | 1);
            check(x >> (x % 64));
        }
    }

    /// Every number of up to eight digits.
    #[test]
    fn eight_digits() {
        let step = if cfg!(debug_assertions) { 997 } else { 1 };
        let mut b = [0u8; 32];
        let mut expected = *b"00000000";
        let mut v = 0;
        while v < 100_000_000 {
            if step != 1 {
                expected.copy_from_slice(format!("{v:08}").as_bytes());
            }
            unsafe { digits::put8(b.as_mut_ptr(), v, 8) };
            assert_eq!(b[..8], expected);
            unsafe { digits::put16(b.as_mut_ptr(), v, 99_999_999 - v, 8) };
            assert_eq!(b[..8], expected);
            // Both halves add up to nines.
            assert!((0..8).all(|i| b[i] + b[i + 8] == b'0' + b'9'));
            v += step;
            // Counting in decimal is faster than formatting.
            let mut i = 8;
            while step == 1 && i > 0 {
                i -= 1;
                if expected[i] == b'9' {
                    expected[i] = b'0';
                } else {
                    expected[i] += 1;
                    break;
                }
            }
        }
    }

    #[test]
    fn floats() {
        let mut w = Writer::new();
        let mut check = |v: f64| {
            let s = String::from_utf8(w.write(&v).to_vec()).unwrap();
            assert_eq!(s.parse::<f64>().unwrap().to_bits(), v.to_bits(), "{s}");
            assert_eq!(s, serde_json::to_string(&v).unwrap());
        };
        let mut x = 1u64;
        for v in [0.0, -0.0, 0.1, 1e-6, 0.000001, 99999999.0, 1e8, 1e15, 1e16, 1e17, 5e-324, f64::MAX, 0.3, 2.5, 40.7128, 123456.789] {
            check(v);
            check(-v);
        }
        for i in 0..1_000_000u64 {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(i | 1);
            check((x >> 20) as u32 as f64 / 10f64.powi((x % 10) as i32));
            let v = f64::from_bits(x);
            if v.is_finite() {
                check(v);
            }
        }
        // Numbers in the middle between two others, powers of two, and neighbours of short numbers.
        for e in -20..60 {
            for i in 0..2000i64 {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(i as u64 | 1);
                let two = 2f64.powi(e);
                check(f64::from_bits((two.to_bits() as i64 + i - 1000) as u64));
                check(two * (1.0 + (x >> 54) as f64 / 1024.0));
                let ten = ((x >> 40) as f64) * 10f64.powi(e / 4);
                check(f64::from_bits((ten.to_bits() as i64 + i % 3 - 1) as u64));
            }
        }
        for i in 0..1_000_000u64 {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(i | 1);
            let v = if i % 2 == 0 { f32::from_bits((x >> 32) as u32) } else { (x >> 44) as f32 / 1000.0 };
            if v.is_finite() {
                assert_eq!(std::str::from_utf8(w.write(&v)).unwrap(), serde_json::to_string(&v).unwrap());
            }
        }
        assert_eq!(w.write(&f32::NEG_INFINITY), b"null");
        assert_eq!(w.write(&f64::NAN), b"null");
        assert_eq!(w.write(&f64::INFINITY), b"null");
    }

    #[test]
    fn strings() {
        // Every length and every place for an escape, with nothing readable after.
        for n in (0..200).chain([4095, 4096, 4097, 9000]) {
            for at in (0..n).step_by(if n > 200 { 977 } else { 1 }).chain([usize::MAX]) {
                for c in ['"', '\\', '\n', '\0', '\u{1f}', 'x', 'é'] {
                    let s: String = (0..n).map(|i| if i == at { c } else { 'a' }).collect::<String>().into_boxed_str().into();
                    assert_eq!(to_string(&s), serde_json::to_string(&s).unwrap());
                }
            }
        }
        // Many escapes of all kinds, from only a few to nothing else.
        let mut x = 1u64;
        let mut next = |n: usize| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(12345);
            (x >> 33) as usize % n
        };
        let short: Vec<char> = "\"\"\\\\\n\r\t\u{8}\u{c}/".chars().collect();
        for i in 0..60_000 {
            let (n, often, all) = (next(if i % 100 == 0 { 9000 } else { 200 }), 1 + next(20), i % 4 == 0);
            let s: String = (0..n)
                .map(|_| match next(often) {
                    0 if all => char::from(next(0x23) as u8),
                    0 => short[next(short.len())],
                    1 => 'é',
                    k => char::from(b'a' + k as u8),
                })
                .collect();
            assert_eq!(to_string(&s), serde_json::to_string(&s).unwrap());
        }
    }
}
