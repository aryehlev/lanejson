//! The scan for processors without the AVX-512 instructions that `wide/scan.rs` needs.

use crate::scan::*;

/// Bit i of the result is the parity of bits 0..=i.
#[allow(dead_code)]
#[inline(always)]
fn parity_by_shifts(mut x: u64) -> u64 {
    x ^= x << 1;
    x ^= x << 2;
    x ^= x << 4;
    x ^= x << 8;
    x ^= x << 16;
    x ^= x << 32;
    x
}

/// One bit per byte of a 64-byte block.
pub(crate) struct Masks {
    quote: u64,
    backslash: u64,
    /// `{ } [ ] , :`
    mark: u64,
    /// Everything up to and including the space.
    low: u64,
}

// ------------------------------------------------------------- AVX2 / SSE2 ---
#[cfg(target_arch = "x86_64")]
mod isa {
    use super::Masks;
    use core::arch::x86_64::*;

    /// Keeps LLVM from seeing where a mask came from. Otherwise it rewrites the
    /// bit arithmetic on it as operations on vectors of booleans, which take
    /// several times as long.
    #[inline(always)]
    unsafe fn opaque(mut m: u64) -> u64 {
        core::arch::asm!("/* {0} */", inout(reg) m, options(pure, nomem, nostack, preserves_flags));
        m
    }

    #[cfg(target_feature = "avx2")]
    mod v {
        use super::*;
        pub type V = __m256i;
        pub const W: usize = 32;
        #[inline(always)]
        pub unsafe fn load(p: *const u8) -> V {
            _mm256_loadu_si256(p as *const _)
        }
        #[inline(always)]
        pub unsafe fn store(p: *mut u8, x: V) {
            _mm256_storeu_si256(p as *mut _, x)
        }
        #[inline(always)]
        pub unsafe fn or(a: V, b: V) -> V {
            _mm256_or_si256(a, b)
        }
        #[inline(always)]
        pub unsafe fn min(a: V, b: V) -> V {
            _mm256_min_epu8(a, b)
        }
        #[inline(always)]
        pub unsafe fn eq(a: V, c: u8) -> V {
            _mm256_cmpeq_epi8(a, _mm256_set1_epi8(c as i8))
        }
        #[inline(always)]
        pub unsafe fn le(a: V, c: u8) -> V {
            _mm256_cmpeq_epi8(_mm256_min_epu8(a, _mm256_set1_epi8(c as i8)), a)
        }
        #[inline(always)]
        pub unsafe fn mask(a: V) -> u64 {
            opaque(_mm256_movemask_epi8(a) as u32 as u64)
        }
        #[inline(always)]
        pub unsafe fn splat(c: u8) -> V {
            _mm256_set1_epi8(c as i8)
        }
    }
    #[cfg(not(target_feature = "avx2"))]
    mod v {
        use super::*;
        pub type V = __m128i;
        pub const W: usize = 16;
        #[inline(always)]
        pub unsafe fn load(p: *const u8) -> V {
            _mm_loadu_si128(p as *const _)
        }
        #[inline(always)]
        pub unsafe fn store(p: *mut u8, x: V) {
            _mm_storeu_si128(p as *mut _, x)
        }
        #[inline(always)]
        pub unsafe fn or(a: V, b: V) -> V {
            _mm_or_si128(a, b)
        }
        #[inline(always)]
        pub unsafe fn min(a: V, b: V) -> V {
            _mm_min_epu8(a, b)
        }
        #[inline(always)]
        pub unsafe fn eq(a: V, c: u8) -> V {
            _mm_cmpeq_epi8(a, _mm_set1_epi8(c as i8))
        }
        #[inline(always)]
        pub unsafe fn le(a: V, c: u8) -> V {
            _mm_cmpeq_epi8(_mm_min_epu8(a, _mm_set1_epi8(c as i8)), a)
        }
        #[inline(always)]
        pub unsafe fn mask(a: V) -> u64 {
            opaque(_mm_movemask_epi8(a) as u32 as u64)
        }
        #[inline(always)]
        pub unsafe fn splat(c: u8) -> V {
            _mm_set1_epi8(c as i8)
        }
    }

    #[derive(Clone, Copy)]
    pub struct Acc {
        or: v::V,
        min: v::V,
    }
    impl Acc {
        #[inline(always)]
        pub unsafe fn new() -> Self {
            Acc { or: v::splat(0), min: v::splat(0xFF) }
        }
        /// Takes note of a block of text.
        #[inline(always)]
        pub unsafe fn add(&mut self, b: Block) {
            for x in b.0 {
                self.or = v::or(self.or, x);
                self.min = v::min(self.min, x);
            }
        }
        /// Whether the text so far may not have been UTF-8.
        #[inline(always)]
        pub unsafe fn suspicious(self) -> bool {
            v::mask(self.or) != 0
        }
        /// Whether there was any byte below 0x20.
        #[inline(always)]
        pub unsafe fn any_control(self) -> bool {
            v::mask(v::le(self.min, 0x1f)) != 0
        }
        #[inline(always)]
        pub unsafe fn next_block(&mut self) {}
    }

    /// Bit i of the result is the parity of bits 0..=i.
    #[inline(always)]
    pub fn parity<const SPACED: bool>(x: u64) -> u64 {
        #[cfg(target_feature = "pclmulqdq")]
        unsafe {
            let v = _mm_clmulepi64_si128::<0>(_mm_set_epi64x(0, x as i64), _mm_set1_epi8(-1));
            _mm_cvtsi128_si64(v) as u64
        }
        #[cfg(not(target_feature = "pclmulqdq"))]
        super::parity_by_shifts(x)
    }

    #[derive(Clone, Copy)]
    pub struct Block([v::V; 64 / v::W]);
    impl Block {
        #[inline(always)]
        pub unsafe fn load(p: *const u8) -> Block {
            Block(std::array::from_fn(|i| v::load(p.add(i * v::W))))
        }
        #[inline(always)]
        pub unsafe fn store(self, p: *mut u8) {
            for (i, x) in self.0.into_iter().enumerate() {
                v::store(p.add(i * v::W), x);
            }
        }
        #[inline(always)]
        unsafe fn mask(self, f: impl Fn(v::V) -> v::V) -> u64 {
            let mut m = 0;
            for (i, x) in self.0.into_iter().enumerate() {
                m |= v::mask(f(x)) << (i * v::W);
            }
            m
        }
        /// The whitespace.
        #[inline(always)]
        pub unsafe fn blanks(self) -> u64 {
            self.mask(|x| v::or(v::or(v::eq(x, b' '), v::eq(x, b'\n')), v::or(v::eq(x, b'\t'), v::eq(x, b'\r'))))
        }
        #[inline(always)]
        pub unsafe fn masks(self) -> Masks {
            let mark = self.mask(|x| {
                // Setting bit 5 folds [ ] onto { }.
                let low = v::or(x, v::splat(0x20));
                v::or(v::or(v::eq(x, b','), v::eq(x, b':')), v::or(v::eq(low, b'{'), v::eq(low, b'}')))
            });
            Masks {
                quote: self.mask(|x| v::eq(x, b'"')),
                backslash: self.mask(|x| v::eq(x, b'\\')),
                mark,
                low: self.mask(|x| v::le(x, 0x20)),
            }
        }
        #[inline(always)]
        pub unsafe fn colons(self) -> u64 {
            self.mask(|x| v::eq(x, b':'))
        }
    }
    pub(super) use super::flatten_scalar as flatten;
}

// ------------------------------------------------------------------- NEON ---
#[cfg(target_arch = "aarch64")]
mod isa {
    use super::Masks;
    use core::arch::aarch64::*;

    #[derive(Clone, Copy)]
    pub struct Acc {
        or: uint8x16_t,
        min: uint8x16_t,
    }
    impl Acc {
        #[inline(always)]
        pub unsafe fn new() -> Self {
            Acc { or: vdupq_n_u8(0), min: vdupq_n_u8(0xFF) }
        }
        /// Takes note of a block of text.
        #[inline(always)]
        pub unsafe fn add(&mut self, b: Block) {
            let v = b.0;
            self.or = vorrq_u8(self.or, any(v));
            self.min = vminq_u8(self.min, vminq_u8(vminq_u8(v[0], v[1]), vminq_u8(v[2], v[3])));
        }
        /// Whether the text so far may not have been UTF-8.
        #[inline(always)]
        pub unsafe fn suspicious(self) -> bool {
            vmaxvq_u8(self.or) >= 0x80
        }
        /// Whether there was any byte below 0x20.
        #[inline(always)]
        pub unsafe fn any_control(self) -> bool {
            vminvq_u8(self.min) < 0x20
        }
        #[inline(always)]
        pub unsafe fn next_block(&mut self) {}
    }

    /// Bit i of the result is the parity of bits 0..=i.
    #[inline(always)]
    pub fn parity<const SPACED: bool>(x: u64) -> u64 {
        #[cfg(target_feature = "aes")]
        unsafe {
            vmull_p64(x, !0) as u64
        }
        #[cfg(not(target_feature = "aes"))]
        super::parity_by_shifts(x)
    }

    const BIT: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];

    /// Adds neighboring bytes.
    ///
    /// This is `vpaddq_u8`. But where the compiler sees that no bit is in both of them it makes that
    /// three instructions, as of LLVM 22, and here there is no such case.
    #[inline(always)]
    unsafe fn pairs(a: uint8x16_t, b: uint8x16_t) -> uint8x16_t {
        let r;
        core::arch::asm!("addp {r:v}.16b, {a:v}.16b, {b:v}.16b", r = lateout(vreg) r, a = in(vreg) a, b = in(vreg) b, options(pure, nomem, nostack, preserves_flags));
        r
    }
    #[inline(always)]
    unsafe fn mask(x: [uint8x16_t; 4]) -> u64 {
        let bit = vld1q_u8(BIT.as_ptr());
        let t0 = pairs(vandq_u8(x[0], bit), vandq_u8(x[1], bit));
        let t1 = pairs(vandq_u8(x[2], bit), vandq_u8(x[3], bit));
        let t = pairs(t0, t1);
        vgetq_lane_u64::<0>(vreinterpretq_u64_u8(pairs(t, t)))
    }
    #[inline(always)]
    unsafe fn any(x: [uint8x16_t; 4]) -> uint8x16_t {
        vorrq_u8(vorrq_u8(x[0], x[1]), vorrq_u8(x[2], x[3]))
    }

    #[derive(Clone, Copy)]
    pub struct Block([uint8x16_t; 4]);
    impl Block {
        #[inline(always)]
        pub unsafe fn load(p: *const u8) -> Block {
            Block([vld1q_u8(p), vld1q_u8(p.add(16)), vld1q_u8(p.add(32)), vld1q_u8(p.add(48))])
        }
        #[inline(always)]
        pub unsafe fn store(self, p: *mut u8) {
            for i in 0..4 {
                vst1q_u8(p.add(16 * i), self.0[i]);
            }
        }
        /// The whitespace.
        #[inline(always)]
        pub unsafe fn blanks(self) -> u64 {
            mask(self.0.map(|x| {
                let a = vorrq_u8(vceqq_u8(x, vdupq_n_u8(b' ')), vceqq_u8(x, vdupq_n_u8(b'\n')));
                let b = vorrq_u8(vceqq_u8(x, vdupq_n_u8(b'\t')), vceqq_u8(x, vdupq_n_u8(b'\r')));
                vorrq_u8(a, b)
            }))
        }
        #[inline(always)]
        pub unsafe fn masks(self) -> Masks {
            masks(self.0)
        }
        #[inline(always)]
        pub unsafe fn colons(self) -> u64 {
            mask(self.0.map(|x| vceqq_u8(x, vdupq_n_u8(b':'))))
        }
    }

    #[inline(always)]
    unsafe fn masks(v: [uint8x16_t; 4]) -> Masks {
        let map = |f: &dyn Fn(uint8x16_t) -> uint8x16_t| [f(v[0]), f(v[1]), f(v[2]), f(v[3])];
        let eq = |c: u8| {
            let k = vdupq_n_u8(c);
            map(&|x| vceqq_u8(x, k))
        };
        // As with AVX-512: look up the one byte that is wanted for each value of the low four bits.
        const MARKS: [u8; 16] = [0xF1, 0, 0, 0, 0, 0, 0, 0, 0, 0, b':', b'{', b',', b'}', 0, 0];
        let (table, nibble, fold) = (vld1q_u8(MARKS.as_ptr()), vdupq_n_u8(15), vdupq_n_u8(0x20));
        let delim = map(&|x| vceqq_u8(vorrq_u8(x, fold), vqtbl1q_u8(table, vandq_u8(x, nibble))));
        // Backslashes and spaces are absent from most blocks of machine-made JSON,
        // so only build those masks when one turns up.
        let bs = eq(b'\\');
        let least = vminq_u8(vminq_u8(v[0], v[1]), vminq_u8(v[2], v[3]));
        let rare = vorrq_u8(any(bs), vcleq_u8(least, fold));
        let rare = vgetq_lane_u64::<0>(vreinterpretq_u64_u8(vpmaxq_u8(rare, rare)));
        let mut m = Masks { quote: mask(eq(b'"')), backslash: 0, mark: mask(delim), low: 0 };
        if rare != 0 {
            m.backslash = mask(bs);
            m.low = mask(map(&|x| vcleq_u8(x, fold)));
        }
        m
    }

    /// Writes the positions of the set bits in the block at `base`. May write a few entries past the
    /// end.
    #[inline(always)]
    pub unsafe fn flatten(out: *mut u32, _: &Acc, base: usize, bits: u64) -> *mut u32 {
        let base = base as u32;
        let n = bits.count_ones() as usize;
        // It is the leading bits that this architecture can count.
        let mut bits = bits.reverse_bits();
        let mut put = |i: usize| {
            let k = bits.leading_zeros();
            *out.add(i) = base.wrapping_add(k);
            bits &= !((1 << 63) >> (k & 63));
        };
        // Bid requests have 8 per block on average, and rarely more than 12.
        let mut i = 0;
        while i < 12 {
            put(i);
            i += 1;
        }
        if n > 12 {
            while i < 20 {
                put(i);
                i += 1;
            }
            while i < n {
                put(i);
                i += 1;
            }
        }
        out.add(n)
    }
}

/// Copies the bytes selected by `keep`, run by run. Reads and writes up to 16 bytes
/// more than a block.
#[inline(always)]
unsafe fn keep_runs(src: *const u8, mut dst: *mut u8, mut keep: u64) {
    while keep != 0 {
        let from = keep.trailing_zeros() as usize;
        let n = (!(keep >> from)).trailing_zeros() as usize;
        let mut i = 0;
        while i < n {
            (dst.add(i) as *mut [u8; 16]).write(*(src.add(from + i) as *const [u8; 16]));
            i += 16;
        }
        dst = dst.add(n);
        keep = if from + n >= 64 { 0 } else { keep >> (from + n) << (from + n) };
    }
}

/// Writes the positions of the set bits in the block at `base`. May write a few
/// entries past the end.
#[allow(dead_code)]
#[inline(always)]
pub(crate) unsafe fn flatten_scalar(out: *mut u32, _: &isa::Acc, base: usize, mut bits: u64) -> *mut u32 {
    let base = base as u32;
    let n = bits.count_ones() as usize;
    let mut i = 0;
    let mut put = |i: usize| {
        *out.add(i) = base.wrapping_add(bits.trailing_zeros());
        bits &= bits.wrapping_sub(1);
    };
    while i < 8 {
        put(i);
        i += 1;
    }
    if n > 8 {
        while i < 16 {
            put(i);
            i += 1;
        }
        while i < n {
            put(i);
            i += 1;
        }
    }
    out.add(n)
}

/// What is carried from one block to the next.
#[derive(Clone, Copy)]
struct State {
    /// The first byte of the block is escaped.
    escaped: u64,
    /// All ones while inside a string.
    inside: u64,
    any_backslash: bool,
    /// See [`State::find_odd_keys`]. The first bit says that the last block ended in a string that has a
    /// backslash in it, the last bit that it ended with one, and whitespace after it if any.
    dirty: u64,
    odd_key: bool,
    quotes: usize,
    // These are only for `JOIN`.
    /// 1 if the last byte was a mark (or this is the beginning), and if it was a closing quote.
    marked: u64,
    closed: u64,
    /// Not zero if there was a string that doesn't have a mark on both sides.
    joined: u64,
    acc: isa::Acc,
    out: *mut u32,
}

/// Where the strings in a block are.
struct Strings {
    /// The first byte of the next block is escaped.
    escaped: u64,
    /// All ones if it is in a string.
    inside: u64,
    /// Unescaped quotes.
    quotes: u64,
    /// The bytes in strings, from their opening quotes up to, not including, their
    /// closing ones.
    bytes: u64,
    /// There is a backslash, or the block before ended in one or in a string that has one.
    any_backslash: bool,
}

/// Fails if a backslash is outside a string, with a mask of those that are.
#[inline(always)]
fn strings<const SPACED: bool>(m: &Masks, st: &State) -> Result<Strings, u64> {
    let mut quotes = m.quote;
    let mut escaped = st.escaped;
    let any_backslash = (m.backslash | escaped | st.dirty) != 0;
    if any_backslash {
        quotes &= !escaped_mask(m.backslash, &mut escaped);
    }
    let bytes = isa::parity::<SPACED>(quotes) ^ st.inside;
    if any_backslash && m.backslash & !bytes != 0 {
        return Err(m.backslash & !bytes);
    }
    Ok(Strings { escaped, inside: ((bytes as i64) >> 63) as u64, quotes, bytes, any_backslash })
}

impl State {
    #[inline(always)]
    fn add<const JOIN: bool>(&mut self, t: &Strings) {
        (self.escaped, self.inside) = (t.escaped, t.inside);
        if !JOIN {
            self.quotes += t.quotes.count_ones() as usize;
        }
    }
    /// Looks for strings with a backslash that are followed by a colon, maybe with whitespace in between.
    /// (As keys, those are only recognized by what they mean, not by what they look like.)
    #[inline(always)]
    fn find_odd_keys(&mut self, backslash: u64, t: &Strings, colons: u64, blank: u64) {
        // In `bytes` every string is a run of ones. A one added somewhere in a run is carried to the first
        // zero after it, which is where the closing quote is. (A second one in the same run changes
        // nothing about that.)
        let (sum, over) = t.bytes.overflowing_add(backslash);
        let (sum, over2) = sum.overflowing_add(self.dirty & 1);
        let ends = sum & !t.bytes & t.quotes;
        // Whitespace after that is skipped in the same way.
        let after = ends << 1 | self.dirty >> 63;
        let (sum, over3) = (after & blank).overflowing_add(blank);
        self.odd_key |= (sum | after) & !blank & colons != 0;
        self.dirty = (over | over2) as u64 | (ends >> 63 | over3 as u64) << 63;
    }
    /// Checks that before every opening quote and after every closing one there is a mark, or the
    /// beginning or end of the text. So every string is all there is between two marks, and what
    /// begins with a quote is a string and nothing else.
    #[inline(always)]
    fn join(&mut self, open: u64, close: u64, marks: u64) {
        let (after_mark, after_close) = (marks << 1 | self.marked, close << 1 | self.closed);
        (self.marked, self.closed) = (marks >> 63, close >> 63);
        self.joined |= open & !after_mark | after_close & !marks;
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

/// Why a block wasn't finished.
enum Stop {
    /// It contains whitespace.
    Space,
    Fail(ScanError, usize),
}

/// Scans the 64 bytes that are at `i` in the copy, or will be if `COPY`. `end` marks
/// the end of the text if it is in this block.
#[inline(always)]
unsafe fn step<const COPY: bool, const JOIN: bool>(st: &mut State, to: &Output, b: isa::Block, i: usize, end: u64) -> Result<(), Stop> {
    if COPY {
        b.store(to.text.add(i));
    }
    let m = b.masks();
    let t = match strings::<false>(&m, st) {
        Ok(t) => t,
        Err(stray) => return Err(Stop::Fail(ScanError::Stray, i + stray.trailing_zeros() as usize)),
    };
    if m.low & !t.bytes != 0 {
        if COPY {
            // (The state must not have changed yet.)
            return Err(Stop::Space);
        }
        let at = i + (m.low & !t.bytes).trailing_zeros() as usize;
        return Err(Stop::Fail(ScanError::ControlCharacter, at));
    }
    st.acc.add(b);
    st.add::<JOIN>(&t);
    if t.any_backslash {
        st.find_odd_keys(m.backslash, &t, b.colons(), 0);
        st.note_escape(to, i, i);
    }
    let marks = (m.mark & !t.bytes) | end;
    if JOIN {
        st.join(t.quotes & t.bytes, t.quotes & !t.bytes, marks);
    }
    st.out = isa::flatten(st.out, &st.acc, i, marks);
    st.acc.next_block();
    Ok(())
}

/// The last `len % 64` bytes of a text, padded with a letter to a whole block.
#[inline(always)]
unsafe fn last_block(src: *const u8, len: usize) -> isa::Block {
    let n = len % 64;
    if len >= 64 {
        // The last 64 bytes of the input, moved so that those of the block come first.
        let mut last = [b'x'; 128];
        (last.as_mut_ptr() as *mut [u8; 64]).write(*(src.add(len - 64) as *const [u8; 64]));
        isa::Block::load(last.as_ptr().add(64 - n))
    } else {
        let mut last = [b'x'; 64];
        core::ptr::copy_nonoverlapping(src, last.as_mut_ptr(), n);
        isa::Block::load(last.as_ptr())
    }
}

/// The last `left` bytes of the input (fewer than 80), padded with a letter.
#[inline(always)]
unsafe fn last_bytes(src: *const u8, len: usize, left: usize) -> [u8; 80] {
    let mut tail = [b'x'; 80];
    core::ptr::copy_nonoverlapping(src.add(len - left), tail.as_mut_ptr(), left);
    tail
}

/// Copies the input from `from` on, a multiple of 64, without the whitespace outside
/// strings. Returns the length of the copy, which is the same up to `from`.
///
/// Without an instruction to pack bytes this isn't worth doing while scanning.
#[inline(never)]
unsafe fn compact(src: *const u8, len: usize, from: usize, st: State, to: &Output) -> Result<usize, (ScanError, usize)> {
    let mut n = from;
    let after_mark = from == 0 || *st.out.sub(1) as usize == from - 1;
    let mut joints = Joints { run: false, text: !after_mark as u64 };
    let mut st = st;
    let mut i = from;
    loop {
        let left = len - i;
        let tail;
        let (p, valid) = if left >= 80 {
            // (`keep_runs` reads that much.)
            prefetch(src.wrapping_add(i + AHEAD));
            (src.add(i), !0)
        } else {
            tail = last_bytes(src, len, left);
            (tail.as_ptr(), if left >= 64 { !0 } else { (1u64 << left) - 1 })
        };
        let b = isa::Block::load(p);
        let (m, blank) = (b.masks(), b.blanks());
        let t = match strings::<true>(&m, &st) {
            Ok(t) => t,
            Err(stray) => return Err((ScanError::Stray, i + stray.trailing_zeros() as usize)),
        };
        st.add::<true>(&t);
        let blank = blank & !t.bytes;
        let joined = joints.step(!(blank | m.mark & !t.bytes), blank) & valid;
        if joined != 0 {
            return Err((ScanError::Stray, i + joined.trailing_zeros() as usize));
        }
        let keep = !blank & valid;
        if !to.moved.is_null() {
            Moved::set(to.moved, i, keep, n);
        }
        keep_runs(p, to.text.add(n), keep);
        n += keep.count_ones() as usize;
        i += 64;
        if left < 64 {
            break;
        }
    }
    Ok(n)
}

/// See [`Output`] for what this produces. With `JOIN` it also makes sure that every string is all
/// there is between two brackets, commas or colons. (There is a cheaper way to do that, but only if
/// all strings are looked at later.)
#[inline]
pub(crate) unsafe fn scan<const JOIN: bool>(src: *const u8, mut len: usize, to: Output) -> Result<ScanInfo, (ScanError, usize)> {
    let Output { text, idx, moved, .. } = to;
    let input = len;
    *idx = u32::MAX;
    let mut st = State {
        escaped: 0,
        inside: 0,
        any_backslash: false,
        dirty: 0,
        odd_key: false,
        quotes: 0,
        marked: 1,
        closed: 0,
        joined: 0,
        acc: isa::Acc::new(),
        out: idx.add(1),
    };

    // The input is often not in the nearest caches yet, and messages are too short
    // for the hardware to catch on before most of the misses have happened.
    let ahead = len.min(AHEAD);
    let mut j = 0;
    while j < ahead {
        prefetch(src.add(j));
        j += 64;
    }

    // What the later passes will need is fetched on the way, so many pieces per block. (Or nothing.)
    let (mut next, pieces) = (0, to.fetch.len());
    let per_block = if crate::de::likely(pieces == 0) { 0 } else { pieces.div_ceil((len / 64).max(1)) };

    // Copies and scans until some whitespace turns up. Then the rest is copied
    // without it, and the scan continues on the copy.
    macro_rules! run {
        ($copy:literal, $from:expr, $i:ident, $fetch:literal) => {
            loop {
                if $fetch {
                    let stop = (next + per_block).min(pieces);
                    while next < stop {
                        (*(to.fetch as *const crate::ahead::Piece).add(next)).fetch();
                        next += 1;
                    }
                }
                if $i + 64 <= len {
                    if $copy {
                        prefetch($from.wrapping_add($i + AHEAD));
                    }
                    if let Err(e) = step::<$copy, JOIN>(&mut st, &to, isa::Block::load($from.add($i)), $i, 0) {
                        break Err(e);
                    }
                    $i += 64;
                } else {
                    // Not earlier: this is the end of the input, which would have
                    // had no time to get into the cache.
                    break step::<$copy, JOIN>(&mut st, &to, last_block($from, len), $i, 1 << (len - $i));
                }
            }
        };
    }
    let mut i = 0;
    let mut spaced = false;
    let mut result = if crate::de::likely(pieces == 0) { run!(true, src, i, false) } else { run!(true, src, i, true) };
    while next < pieces {
        (*(to.fetch as *const crate::ahead::Piece).add(next)).fetch();
        next += 1;
    }
    if let Err(Stop::Space) = result {
        spaced = true;
        for b in 0..if moved.is_null() { 0 } else { i / 64 } {
            Moved::set(moved, 64 * b, !0, 64 * b);
        }
        len = compact(src, len, i, st, &to)?;
        result = run!(false, text as *const u8, i, false);
        if !moved.is_null() {
            Moved::finish(moved, input / 64 + 1);
        }
    }
    let back = |at: usize| if spaced { origin(core::slice::from_raw_parts(src, input), at) } else { at };
    match result {
        Err(Stop::Fail(e, at)) => return Err((e, back(at))),
        _ if st.inside != 0 => return Err((ScanError::Unterminated, back(len))),
        _ => {}
    }
    if JOIN && st.joined != 0 {
        return Err((ScanError::Stray, back(first_joint(core::slice::from_raw_parts(text, len)))));
    }
    if st.acc.any_control() {
        // Nothing below 0x21 was outside strings, so it is inside one.
        let at = core::slice::from_raw_parts(text, len).iter().position(|&c| c < 0x20);
        return Err((ScanError::ControlCharacter, back(at.unwrap_or(len))));
    }
    // NUL never matches a key and ends every run of digits.
    core::ptr::write_bytes(text.add(len), 0, PAD);
    // The end of the input is an entry already, the first sentinel.
    let entries = st.out.offset_from(idx) as usize - 2;
    for k in 0..SENTINELS {
        *st.out.add(k) = len as u32;
    }
    Ok(ScanInfo {
        len,
        entries,
        quotes: st.quotes,
        any_backslash: st.any_backslash,
        odd_key: st.odd_key,
        suspicious: st.acc.suspicious(),
        spaced,
    })
}

/// There is no quicker scan here for messages in which there is nothing unusual.
pub(crate) const BRIEF: usize = 0;
pub(crate) unsafe fn brief(_: *const u8, _: usize, _: &Output) -> usize {
    0
}
