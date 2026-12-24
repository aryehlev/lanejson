//! Passes 2 and 3: walk the index, look each key up, queue each scalar by type,
//! then convert the queues.
//!
//! The walker doesn't look at scalar values at all. It only writes down where
//! each one is and where it goes. That way the things that vary from message to
//! message (which optional fields are there, in which order, how long a list
//! is, how many digits a number has) change data rather than control flow, and
//! the CPU has very little left to mispredict.

use crate::ahead::{self, Ahead};
use crate::arch::skip::{self, Notes};
use crate::arch::{self, many, tiny, WIDE};
use crate::num;
use crate::queue::*;
use crate::scan::{self, FRONT, PAD};
use crate::schema::*;
use std::borrow::Cow;
use std::cell::{Cell, UnsafeCell};
use std::fmt;
use std::marker::PhantomData;
use std::mem;
use std::ptr;

#[doc(hidden)]
pub use crate::schema::Registry;
pub use crate::schema::{Builder, Group, Info, ListParts, ObjectBuilder, Optional};

/// Why a parse failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Syntax,
    ControlCharacter,
    Utf8,
    UnterminatedString,
    /// A value of the wrong type or out of range, or a malformed one.
    BadValue,
    DuplicateField,
    MissingField,
    UnknownField,
    TooDeep,
    Trailing,
    TooLong,
    /// A `&[T]` was to be read, which only [`Parser::parse_borrowed`] can do.
    NotBorrowed,
}

/// A parse error and the byte offset near which it was noticed. If there are
/// several, it isn't necessarily the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub offset: usize,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} near byte {}", self.kind, self.offset)
    }
}
impl std::error::Error for Error {}

/// State shared by one parse.
pub struct Cx<'de> {
    /// Padded copy of the input, without whitespace.
    pub(crate) buf: *const u8,
    /// The input itself; borrowed strings point here.
    pub(crate) src: *const u8,
    pub(crate) any_backslash: bool,
    /// Where, roughly. See [`scan::Output::escapes`].
    pub(crate) escapes: *const u64,
    /// That is only one word.
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    pub(crate) short: bool,
    /// The copy is missing whitespace, and this says where it was.
    pub(crate) moved: Option<*const scan::Moved>,
    /// First entry of the index, and the bytes at the indexed positions, if known.
    pub(crate) idx: *const u32,
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    pub(crate) kinds: *const u8,
    /// Number of entries, without the first.
    pub(crate) entries: usize,
    pub(crate) reg: *mut Registry,
    /// The scalars waiting to be converted, and how many there are.
    pub(crate) queue: *mut Queue,
    pub(crate) queued: Cell<usize>,
    /// Entry at which the queue has to be emptied.
    pub(crate) limit: Cell<*const u32>,
    /// Where decoded strings go if they can be borrowed from the parser, and the
    /// end of that memory.
    arena: Cell<*mut u8>,
    arena_end: *mut u8,
    /// Memory for lists that are borrowed from the parser. Null if they can't be.
    pub(crate) room: *mut Room,
    /// Keys and strings accounted for so far.
    strings: Cell<usize>,
    /// Whether what is skipped is checked later (or never), not on the spot.
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    pub(crate) defer: bool,
    /// Whether values are checked even if nobody wants them.
    pub(crate) strict: bool,
    /// The whole message is going to be checked again, so there is no need to look at unwanted scalars.
    recheck: Cell<bool>,
    /// Where to note what has been skipped. See `skip.rs`.
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    pub(crate) skipped: Cell<*mut u32>,
    /// Fields seen by the struct that was read last.
    pub(crate) seen: Cell<[u64; 4]>,
    /// There is a key with an escape in it, or `notes` isn't null. Either takes a slower walk.
    slowly: bool,
    /// The function that reads structs with few enough fields.
    objects: Objects,
    /// How keys are looked up. See [`key_hash`].
    by_start: bool,
    /// Keys are expected to come in the same order as before. How many didn't.
    in_order: bool,
    pub(crate) missed: Cell<usize>,
    /// Where to note which memory is used, if that is of interest this time, and which message this is then.
    notes: *mut ahead::Notes,
    message: u32,
    /// And what it is like.
    habits: Cell<Habits>,
    depth: Cell<u32>,
    err: Cell<Option<Error>>,
    _p: PhantomData<UnsafeCell<&'de [u8]>>,
}

/// The entry after a value that was read (or null, on failure), and null. Or the entry
/// where a struct starts that is still to be read, and where it goes.
#[doc(hidden)]
pub type Next = (*const u32, *mut u8);
/// Reads the value at an index entry, or prepares for reading it, as `Desc::how`
/// describes.
#[doc(hidden)]
pub type ReadFn<'de> = unsafe fn(&Cx<'de>, *const u32, *mut u8, *const u8) -> Next;

/// Levels of nesting allowed in recursive types and in values that are skipped.
pub(crate) const MAX_DEPTH: u32 = 128;
const FAIL: *const u32 = ptr::null();

/// A type that can be read from JSON. Implemented by `#[derive(FromJson)]`.
///
/// Types are either *scalars*, converted from the text of a single string,
/// number or literal by [`scalar`](Self::scalar), or *nested*, filled in by
/// [`walk`](Self::walk).
///
/// # Safety
/// * `empty` must not own heap memory unless `walk` fills it in place, because
///   values are written over it without dropping it. And then `OWNS` must be true.
/// * `walk` must leave a valid value (or one whose uninitialized parts are all
///   queued) in `dst` even when it fails.
pub unsafe trait FromJson<'de>: Sized {
    const SCALAR: bool;
    /// Whether an absent field is fine without `#[serde(default)]`.
    const OPTIONAL: bool = false;
    /// Whether [`scalar`](Self::scalar) accepts `null`.
    const NULLABLE: bool = false;
    /// The largest value, if this is an integer. Several of those can be converted at
    /// once, and are then passed to [`from_uint`](Self::from_uint).
    const UINT: Option<u64> = None;
    /// Whether this is a number that isn't an integer. [`from_float`](Self::from_float) makes one.
    #[doc(hidden)]
    const FLOAT: bool = false;
    /// Whether this is `f64`.
    #[doc(hidden)]
    const DOUBLE: bool = false;
    /// How many of those this consists of, if it is a tuple of nothing else.
    #[doc(hidden)]
    const NUMBERS: usize = 0;
    #[doc(hidden)]
    #[inline(always)]
    fn from_float(_: f64) -> Self {
        unreachable!()
    }
    /// Whether this is `true` or `false`. [`from_bool`](Self::from_bool) makes one.
    #[doc(hidden)]
    const BOOL: bool = false;
    #[doc(hidden)]
    #[inline(always)]
    fn from_bool(_: bool) -> Self {
        unreachable!()
    }
    /// Whether this is read by borrowing a string (one without escapes). [`borrowed`](Self::borrowed) does that.
    #[doc(hidden)]
    const BORROWS: bool = false;
    /// # Safety
    /// There have to be `n` bytes of UTF-8 at `p`.
    #[doc(hidden)]
    #[inline(always)]
    unsafe fn borrowed(_p: *const u8, _n: usize) -> Self {
        unreachable!()
    }
    /// Whether this is what values that nobody wants are "converted" to.
    #[doc(hidden)]
    const UNWANTED: bool = false;
    /// Whether an empty JSON array leaves [`empty()`](Self::empty) as it is.
    const LIST: bool = false;
    /// Whether this is a slice in memory that belongs to the parser.
    #[doc(hidden)]
    const LENT: bool = false;
    /// Whether what [`empty()`](Self::empty) returns owns heap memory. If not, its bytes can be copied to where it is
    /// needed.
    const OWNS: bool = false;
    /// Whether [`walk`](Self::walk) does nothing but call [`walk_object`].
    const OBJECT: bool = false;
    fn empty() -> Self;
    /// Describes a nested type to the parser.
    fn build(_: &mut Builder<'_>) {
        unreachable!()
    }
    /// If this is a plain struct or an optional one: the struct's description, and a
    /// function that prepares for reading it.
    #[doc(hidden)]
    fn nest(reg: &mut Registry) -> Option<(*const Info, ReadFn<'static>)> {
        unsafe fn enter(_: &Cx<'static>, kp: *const u32, dst: *mut u8, _: *const u8) -> Next {
            (kp, dst)
        }
        Self::OBJECT.then(|| (reg.info::<Self>(), enter as ReadFn<'static>))
    }
    /// If this is a plain struct, an optional one, or a list of plain structs: what there is to know about that.
    #[doc(hidden)]
    fn group(reg: &mut Registry) -> Option<Group> {
        Self::OBJECT.then(|| Group { inner: reg.info::<Self>(), list: None, optional: None })
    }
    /// The elements' lane and how to read them, if this is a `Vec` of scalars.
    #[doc(hidden)]
    fn list(_: &mut Registry) -> Option<(usize, ReadFn<'de>)> {
        None
    }
    /// Converts a scalar. `None` if the text isn't one.
    #[inline(always)]
    fn scalar(_: &mut Token<'_, 'de>) -> Option<Self> {
        None
    }
    /// The value of an integer that is at most `UINT`.
    #[inline(always)]
    fn from_uint(_: u64) -> Self {
        unreachable!()
    }
    /// Reads the object or array whose bracket is at index entry `kp` and
    /// returns the entry after it, or null on failure.
    ///
    /// # Safety
    /// `dst` must hold `empty()`, and `info` must describe `Self`.
    unsafe fn walk(_: &Cx<'de>, _: *const u32, _dst: *mut Self, _: &Info) -> *const u32 {
        FAIL
    }
}

#[cold]
#[inline(never)]
fn cold() {}
#[inline(always)]
pub(crate) fn likely(b: bool) -> bool {
    if !b {
        cold();
    }
    b
}
#[inline(always)]
pub(crate) fn unlikely(b: bool) -> bool {
    if b {
        cold();
    }
    b
}

// ----------------------------------------------------------- key comparison ---

/// Which of the bytes that count differ between a key and a descriptor.
#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy)]
pub(crate) struct Diff(u32);
#[cfg(target_arch = "x86_64")]
impl Diff {
    #[inline(always)]
    pub fn none(self) -> bool {
        self.0 == 0
    }
    /// Only the first byte differs.
    #[inline(always)]
    pub fn first(self) -> bool {
        self.0 == 1
    }
    /// No more than that.
    #[inline(always)]
    pub fn at_most_first(self) -> bool {
        self.0 <= 1
    }
    /// Only the first two bytes differ, if any.
    #[inline(always)]
    pub fn first_two(self) -> bool {
        self.0 <= 3
    }
}
#[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
#[inline(always)]
pub(crate) unsafe fn compare(p: *const u8, d: *const Desc) -> Diff {
    use core::arch::x86_64::*;
    let a = _mm256_loadu_si256(p as *const _);
    let b = _mm256_load_si256(d as *const __m256i);
    Diff(!(_mm256_movemask_epi8(_mm256_cmpeq_epi8(a, b)) as u32) & (*d).mask)
}
#[cfg(all(target_arch = "x86_64", not(target_feature = "avx2")))]
#[inline(always)]
pub(crate) unsafe fn compare(p: *const u8, d: *const Desc) -> Diff {
    use core::arch::x86_64::*;
    let l = d as *const __m128i;
    let a = _mm_movemask_epi8(_mm_cmpeq_epi8(_mm_loadu_si128(p as *const _), _mm_load_si128(l))) as u32;
    let b = _mm_movemask_epi8(_mm_cmpeq_epi8(_mm_loadu_si128(p.add(16) as *const _), _mm_load_si128(l.add(1)))) as u32;
    Diff(!(a | (b << 16)) & (*d).mask)
}
/// The same with all bits set in the bytes that differ, for the first 16 and the rest.
#[cfg(target_arch = "aarch64")]
#[derive(Clone, Copy)]
pub(crate) struct Diff(core::arch::aarch64::uint8x16_t, core::arch::aarch64::uint8x16_t);
#[cfg(target_arch = "aarch64")]
impl Diff {
    #[inline(always)]
    pub fn none(self) -> bool {
        use core::arch::aarch64::*;
        // Safety: every CPU of this architecture can do that.
        unsafe {
            let x = vorrq_u8(self.0, self.1);
            vgetq_lane_u64::<0>(vreinterpretq_u64_u8(vpmaxq_u8(x, x))) == 0
        }
    }
    /// Four bits per byte.
    #[inline(always)]
    fn bits(self) -> (u64, u64) {
        use core::arch::aarch64::*;
        // Safety: as above.
        let bits = |x| unsafe { vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(vreinterpretq_u16_u8(x)))) };
        (bits(self.0), bits(self.1))
    }
    #[inline(always)]
    pub fn first(self) -> bool {
        self.bits() == (0xF, 0)
    }
    #[inline(always)]
    pub fn at_most_first(self) -> bool {
        let (a, b) = self.bits();
        a <= 0xF && b == 0
    }
    #[inline(always)]
    pub fn first_two(self) -> bool {
        let (a, b) = self.bits();
        a <= 0xFF && b == 0
    }
}
#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub(crate) unsafe fn compare(p: *const u8, d: *const Desc) -> Diff {
    use core::arch::aarch64::*;
    const AT: [u8; 32] = {
        let mut t = [0u8; 32];
        let mut i = 0;
        while i < 32 {
            t[i] = i as u8;
            i += 1;
        }
        t
    };
    let n = vreinterpretq_u8_u32(vdupq_n_u32((*d).mask));
    let half = |i: usize| {
        let same = vceqq_u8(vld1q_u8(p.add(i)), vld1q_u8((d as *const u8).add(i)));
        vbicq_u8(vcgtq_u8(n, vld1q_u8(AT.as_ptr().add(i))), same)
    };
    Diff(half(0), half(16))
}

#[inline(always)]
unsafe fn slice<'a>(p: *const u8, n: usize) -> &'a [u8] {
    std::slice::from_raw_parts(p, n)
}

// ------------------------------------------------------------------- tokens ---

/// The text of one scalar.
pub struct Token<'c, 'de> {
    cx: &'c Cx<'de>,
    // Copies of fields of `cx`. That one has cells in it, so the compiler would
    // have to assume that any write can change it and keep reloading them.
    buf: *const u8,
    src: *const u8,
    /// Whether the message has any backslashes or whitespace, so that strings may
    /// need more work. A constant in most callers.
    rough: bool,
    start: usize,
    end: usize,
    strings: usize,
}

impl<'c, 'de> Token<'c, 'de> {
    #[inline(always)]
    fn new(cx: &'c Cx<'de>, start: usize, end: usize) -> Self {
        Token { cx, buf: cx.buf, src: cx.src, rough: cx.rough(), start, end, strings: 0 }
    }
    #[inline(always)]
    pub(crate) fn set(&mut self, span: u64) {
        let (before, end) = ends(span);
        (self.start, self.end) = (before.wrapping_add(1), end);
    }
    #[inline(always)]
    fn at(&self, i: usize) -> u8 {
        // Safety: tokens lie within the padded copy.
        unsafe { *self.buf.add(i) }
    }
    #[inline(always)]
    fn len(&self) -> usize {
        self.end.wrapping_sub(self.start)
    }
    #[inline(always)]
    fn word(&self, i: usize) -> u32 {
        unsafe { u32::from_le((self.buf.add(i) as *const u32).read_unaligned()) }
    }
    #[inline(always)]
    pub fn is_null(&self) -> bool {
        self.word(self.start) == u32::from_le_bytes(*b"null") && self.len() == 4
    }
    #[inline(always)]
    fn boolean(&self) -> Option<bool> {
        // Without a branch on which one it is.
        let yes = (self.word(self.start) == u32::from_le_bytes(*b"true")) & (self.len() == 4);
        let no = (self.at(self.start) == b'f') & (self.word(self.start + 1) == u32::from_le_bytes(*b"alse")) & (self.len() == 5);
        if likely(yes | no) {
            Some(yes)
        } else {
            None
        }
    }
    /// Checks that the token is a string, apart from escapes, and returns the length
    /// of its contents, still escaped.
    ///
    /// Checks the outer quotes only. That there are no others inside is checked
    /// for the whole message at once by comparing quote counts at the end.
    #[inline(always)]
    fn quoted(&mut self) -> Option<usize> {
        let ok = self.at(self.start) == b'"' && self.at(self.end.wrapping_sub(1)) == b'"' && self.len() >= 2;
        if !likely(ok) {
            return None;
        }
        self.strings += 1;
        Some(self.len() - 2)
    }
    /// The decoded contents of a string token, borrowed if it has no escapes.
    #[inline(always)]
    pub fn str(&mut self) -> Option<Cow<'de, str>> {
        let n = self.quoted()?;
        // Safety: the input is valid UTF-8 and quotes are character boundaries. The
        // copy has the same bytes, at the same place if there was no whitespace.
        unsafe {
            let mut at = self.start + 1;
            if unlikely(self.rough) {
                let p = self.buf.add(at);
                if self.cx.any_backslash && self.cx.maybe_escaped(at, at + n) && has_backslash(p, n) {
                    // The pieces come back in registers and are put together
                    // here; returning a `Cow` would send every string, escaped or
                    // not, through memory.
                    let owned = self.cx.arena.get().is_null();
                    let (d, len) = if owned { decode_new(p, n) } else { decode_kept(self.cx, p, n) };
                    if d.is_null() {
                        return None;
                    }
                    return Some(if owned {
                        Cow::Owned(String::from_raw_parts(d, len, n + STEP))
                    } else {
                        Cow::Borrowed(std::str::from_utf8_unchecked(slice(d, len)))
                    });
                }
                if let Some(moved) = self.cx.moved {
                    at = scan::Moved::origin(moved, at);
                }
            }
            Some(Cow::Borrowed(std::str::from_utf8_unchecked(slice(self.src.add(at), n))))
        }
    }
    /// Like [`str`](Self::str), for when the text is only looked at.
    #[inline(always)]
    pub fn text(&mut self) -> Option<Cow<'c, str>> {
        let n = self.quoted()?;
        // Safety: as above. The copy lives as long as the context.
        unsafe {
            let at = self.start + 1;
            let p = self.buf.add(at);
            if unlikely(self.rough) && self.cx.any_backslash && self.cx.maybe_escaped(at, at + n) && has_backslash(p, n) {
                let (d, len) = decode_new(p, n);
                if d.is_null() {
                    return None;
                }
                return Some(Cow::Owned(String::from_raw_parts(d, len, n + STEP)));
            }
            Some(Cow::Borrowed(std::str::from_utf8_unchecked(slice(p, n))))
        }
    }
    /// What is inside a string, if that is something else, like a number.
    #[inline(always)]
    pub fn unquote(&mut self) -> Option<Self> {
        self.quoted()?;
        Some(Token { start: self.start + 1, end: self.end - 1, strings: 0, ..*self })
    }
    /// An unsigned integer.
    #[inline(always)]
    fn uint<const LONG: bool>(&self, skip: usize) -> Option<u64> {
        unsafe { num::span_u64::<LONG>(self.buf.add(self.start + skip), self.len().wrapping_sub(skip)) }
    }
    #[inline(always)]
    fn float(&self) -> Option<f64> {
        // Safety: tokens lie within the padded copy.
        unsafe { num::float(self.buf.add(self.start), self.len()) }
    }
    /// Checks that the token is a valid string.
    #[inline(always)]
    fn check_str(&mut self) -> bool {
        let Some(n) = self.quoted() else { return false };
        // Safety: the string is within the copy.
        unsafe {
            let at = self.start + 1;
            let p = self.buf.add(at);
            !self.cx.any_backslash || !self.cx.maybe_escaped(at, at + n) || !has_backslash(p, n) || escapes_ok(p, n)
        }
    }
    /// Checks that the token is any valid scalar.
    #[inline(always)]
    fn check(&mut self) -> bool {
        if self.at(self.start) == b'"' {
            self.check_str()
        } else {
            self.check_plain()
        }
    }
    /// Checks that it is a valid scalar other than a string.
    #[inline(always)]
    fn check_plain(&self) -> bool {
        // Safety: tokens lie within the padded copy.
        self.len() != 0 && unsafe { num::is_plain(self.buf.add(self.start), self.len()) }
    }
}

/// Decodes a string with escapes into a new allocation of `n + STEP` bytes.
/// Returns null if an escape is malformed.
#[inline(never)]
unsafe fn decode_new(p: *const u8, n: usize) -> (*mut u8, usize) {
    let layout = std::alloc::Layout::array::<u8>(n + STEP).unwrap();
    let out = std::alloc::alloc(layout);
    if out.is_null() {
        std::alloc::handle_alloc_error(layout);
    }
    match unescape::<true>(p, n, out) {
        Some(len) => (out, len),
        None => {
            std::alloc::dealloc(out, layout);
            (ptr::null_mut(), 0)
        }
    }
}
/// Decodes a string with escapes into the parser's own memory, which has room for
/// every string in the input to be decoded once.
#[inline(never)]
unsafe fn decode_kept(cx: &Cx, p: *const u8, n: usize) -> (*mut u8, usize) {
    let out = cx.arena.get();
    if cx.arena_end as usize - (out as usize) < n + STEP {
        // Only if a hand-written `FromJson` decodes the same string repeatedly.
        return (ptr::null_mut(), 0);
    }
    match unescape::<true>(p, n, out) {
        Some(len) => {
            cx.arena.set(out.add(len));
            (out, len)
        }
        None => (ptr::null_mut(), 0),
    }
}
/// Whether all escapes in a string follow JSON's grammar. (Which, unlike decoding,
/// has no objection to half a surrogate pair.)
#[inline(never)]
pub(crate) unsafe fn escapes_ok(p: *const u8, n: usize) -> bool {
    unescape::<false>(p, n, ptr::null_mut()).is_some()
}

/// Whether any of the `n` bytes at `p` is a backslash. May read 63 bytes too many.
#[inline(always)]
unsafe fn has_backslash(p: *const u8, n: usize) -> bool {
    let mut i = 0;
    while i < n {
        let m = backslashes(p.add(i));
        if m != 0 {
            return i + first_set(m) < n;
        }
        i += STEP;
    }
    false
}

/// Bytes handled per step when looking for backslashes.
#[cfg(not(all(target_arch = "x86_64", target_feature = "avx512bw")))]
const STEP: usize = 16;
#[cfg(all(target_arch = "x86_64", target_feature = "avx512bw"))]
const STEP: usize = 64;

#[cfg(all(target_arch = "x86_64", target_feature = "avx512bw"))]
#[inline(always)]
unsafe fn backslashes(p: *const u8) -> u64 {
    use core::arch::x86_64::*;
    _mm512_cmpeq_epi8_mask(_mm512_loadu_si512(p as *const _), _mm512_set1_epi8(b'\\' as i8))
}
#[cfg(all(target_arch = "x86_64", not(target_feature = "avx512bw")))]
#[inline(always)]
unsafe fn backslashes(p: *const u8) -> u64 {
    use core::arch::x86_64::*;
    _mm_movemask_epi8(_mm_cmpeq_epi8(_mm_loadu_si128(p as *const _), _mm_set1_epi8(b'\\' as i8))) as u64
}
#[cfg(target_arch = "aarch64")]
#[inline(always)]
unsafe fn backslashes(p: *const u8) -> u64 {
    use core::arch::aarch64::*;
    let m = vceqq_u8(vld1q_u8(p), vdupq_n_u8(b'\\'));
    vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(vreinterpretq_u16_u8(m))))
}
/// Index of the first match in the result of `backslashes`.
#[inline(always)]
fn first_set(m: u64) -> usize {
    m.trailing_zeros() as usize / if cfg!(target_arch = "aarch64") { 4 } else { 1 }
}

/// What a one-letter escape stands for, or 0.
static ESCAPE: [u8; 256] = {
    let mut t = [0; 256];
    t[b'"' as usize] = b'"';
    t[b'\\' as usize] = b'\\';
    t[b'/' as usize] = b'/';
    t[b'b' as usize] = 8;
    t[b'f' as usize] = 12;
    t[b'n' as usize] = 10;
    t[b'r' as usize] = 13;
    t[b't' as usize] = 9;
    t
};

/// Decodes the escapes in the `n` bytes at `p`, and returns the decoded length. Without
/// `WRITE` it only checks their grammar.
///
/// # Safety
/// The bytes must be valid UTF-8, followed by `PAD` more readable ones, and there
/// must be room for `n + STEP` bytes at `out`.
#[cfg(not(all(target_arch = "x86_64", target_feature = "avx512bw", target_feature = "avx512vbmi", target_feature = "avx512vbmi2")))]
#[inline(never)]
unsafe fn unescape<const WRITE: bool>(p: *const u8, n: usize, out: *mut u8) -> Option<usize> {
    let (mut s, end) = (p, p.add(n));
    let mut d = out;
    while s < end {
        // Whole blocks at a time; what comes after a backslash is overwritten.
        if WRITE {
            ptr::copy_nonoverlapping(s, d, STEP);
        }
        let m = backslashes(s);
        let k = if m == 0 { STEP } else { first_set(m) };
        s = s.add(k);
        d = d.wrapping_add(k);
        if m == 0 || s >= end {
            continue;
        }
        let c = ESCAPE[*s.add(1) as usize];
        if likely(c != 0) {
            if WRITE {
                *d = c;
            }
            d = d.wrapping_add(1);
            s = s.add(2);
        } else {
            let (written, read) = unicode_escape::<WRITE>(s, d)?;
            d = d.wrapping_add(written);
            s = s.add(read);
        }
        // A backslash is never the last byte of a string: it would have escaped
        // the closing quote. So this can't have gone past the end.
    }
    // The last block may have copied more than the string.
    Some((d as usize - out as usize) - (s as usize - end as usize))
}

/// What hexadecimal digits are worth. For others the high bit is set.
#[allow(dead_code)]
static HEX: [u8; 128] = {
    let mut t = [0x80; 128];
    let mut i = 0;
    while i < 16 {
        t[b"0123456789abcdef"[i] as usize] = i as u8;
        t[b"0123456789ABCDEF"[i] as usize] = i as u8;
        i += 1;
    }
    t
};

/// The same with all short escapes in a block at once, however many there are.
///
/// JSON within a JSON string, or HTML, has one every few characters.
#[cfg(all(target_arch = "x86_64", target_feature = "avx512bw", target_feature = "avx512vbmi", target_feature = "avx512vbmi2"))]
#[inline(never)]
unsafe fn unescape<const WRITE: bool>(p: *const u8, n: usize, out: *mut u8) -> Option<usize> {
    use core::arch::x86_64::*;
    let low = _mm512_loadu_si512(ESCAPE.as_ptr() as *const _);
    let high = _mm512_loadu_si512(ESCAPE.as_ptr().add(64) as *const _);
    let hex = (_mm512_loadu_si512(HEX.as_ptr() as *const _), _mm512_loadu_si512(HEX.as_ptr().add(64) as *const _));
    let (mut i, mut len) = (0, 0);
    // The first byte of the block belongs to an escape that began in the last one.
    let mut split = 0;
    // The first ones are digits of an escape that has been decoded with the last block.
    let mut digits = 0;
    while i < n {
        let v = _mm512_loadu_si512(p.add(i) as *const _);
        let left = n - i;
        let text = (if left < 64 { (1 << left) - 1 } else { !0 }) & !digits;
        let backslash = _mm512_cmpeq_epi8_mask(v, _mm512_set1_epi8(b'\\' as i8)) & text;
        if backslash | split | digits == 0 {
            if WRITE {
                _mm512_storeu_si512(out.add(len) as *mut _, v);
            }
            len += left.min(64);
            i += 64;
            continue;
        }
        let begins_escaped = split;
        let escaped = scan::escaped_mask(backslash, &mut split);
        if !WRITE && left < 64 {
            // (This may not be a string.)
            split = escaped >> left & 1;
        }
        let escaped = escaped & text;
        // What every character would stand for after a backslash. (This looks at seven
        // bits only.)
        let mut meaning = _mm512_permutex2var_epi8(low, v, high);
        let short = _mm512_test_epi8_mask(meaning, meaning) & !_mm512_movepi8_mask(v);
        let mut now = text;
        let mut long = escaped & !short;
        digits = 0;
        if long != 0 {
            // `\u0000` to `\u007f`, which is what `<`, `>` and `&` often look like. The digits are looked up
            // for every place where they could be.
            let at = |by: usize| _mm512_loadu_si512(p.add(i + by) as *const _);
            let zeros =
                _mm512_cmpeq_epi8_mask(at(1), _mm512_set1_epi8(b'0' as i8)) & _mm512_cmpeq_epi8_mask(at(2), _mm512_set1_epi8(b'0' as i8));
            let (tens, ones) = (at(3), at(4));
            let one = _mm512_permutex2var_epi8(hex.0, ones, hex.1);
            let fine = _mm512_testn_epi8_mask(_mm512_or_si512(ones, one), _mm512_set1_epi8(0x80u8 as i8));
            let below_8 = _mm512_cmpeq_epi8_mask(_mm512_and_si512(tens, _mm512_set1_epi8(0xF8u8 as i8)), _mm512_set1_epi8(b'0' as i8));
            // (The digit is moved to where the next byte begins, where nothing is left of it.)
            let c = _mm512_or_si512(_mm512_and_si512(_mm512_slli_epi16::<4>(tens), _mm512_set1_epi8(0x70)), one);
            let ascii = long & _mm512_cmpeq_epi8_mask(v, _mm512_set1_epi8(b'u' as i8)) & zeros & below_8 & fine;
            long &= !ascii;
            if unlikely(long != 0) {
                // Only up to the backslash before the first of those.
                now &= ((1 << long.trailing_zeros()) - 1) >> 1;
            }
            meaning = _mm512_mask_mov_epi8(meaning, ascii, c);
            // Escapes are longer than this, so that no two of these are the same.
            let four = (ascii & now) as u128 * 0b11110;
            now &= !(four as u64);
            digits = (four >> 64) as u64;
        }
        let keep = now & !(backslash & !escaped);
        if WRITE {
            let v = _mm512_mask_mov_epi8(v, escaped, meaning);
            _mm512_storeu_si512(out.add(len) as *mut _, _mm512_maskz_compress_epi8(keep, v));
        }
        len += keep.count_ones() as usize;
        i += 64;
        if unlikely(long != 0) {
            let at = p.add(i - 64 + long.trailing_zeros() as usize).sub(1);
            debug_assert!(long & 1 == 0 || begins_escaped != 0);
            let (written, read) = unicode_escape::<WRITE>(at, out.wrapping_add(len))?;
            len += written;
            i = at.offset_from(p) as usize + read;
            (split, digits) = (0, 0);
        }
    }
    if !WRITE && unlikely(split != 0) {
        // This isn't a string, but some blocks of a message. What was escaped comes after them.
        let last = p.add(n - 1);
        if ESCAPE[*last.add(1) as usize] == 0 {
            unicode_escape::<false>(last, ptr::null_mut())?;
        }
    }
    Some(len)
}

/// Decodes the `\uXXXX` (or pair of them) at `s` to `d`. Returns the lengths of the
/// result and of the escape. Without `WRITE` any four digits will do.
#[cold]
unsafe fn unicode_escape<const WRITE: bool>(s: *const u8, d: *mut u8) -> Option<(usize, usize)> {
    let hex4 = |s: *const u8| -> Option<u32> {
        if *s != b'\\' || *s.add(1) != b'u' {
            return None;
        }
        let digit = |i: usize| HEX[*s.add(i) as usize & 127] as u32 | (*s.add(i) as u32 & 0x80);
        let (a, b, c, d) = (digit(2), digit(3), digit(4), digit(5));
        ((a | b | c | d) < 0x80).then_some(a << 12 | b << 8 | c << 4 | d)
    };
    let hi = hex4(s)?;
    if !WRITE {
        return Some((0, 6));
    }
    let (c, read) = if !(0xD800..0xDC00).contains(&hi) {
        (hi, 6)
    } else {
        let lo = hex4(s.add(6))?;
        if !(0xDC00..0xE000).contains(&lo) {
            return None;
        }
        (0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00), 12)
    };
    Some((char::from_u32(c)?.encode_utf8(&mut *(d as *mut [u8; 4])).len(), read))
}

// -------------------------------------------------------------------- queue ---

/// Converts scalars. If one can't be, [`fill`] is called for it and the rest, so that either way none is
/// left without a value.
pub(crate) unsafe fn convert<'de, T: FromJson<'de>>(cx: &Cx<'de>, which: Tokens) -> bool {
    if T::UNWANTED {
        return check_unwanted(cx, which);
    }
    // (With fewer it takes less time to do them one by one.)
    if WIDE && which.n > 2 {
        if let Some(ok) = eights::<T>(cx, which) {
            return ok;
        }
    }
    if T::BOOL {
        return bools::<T>(cx, which);
    }
    // Two copies of the loop, so that the usual one has no trace of the rest.
    if unlikely(cx.rough()) {
        convert_loop::<T>(cx, which, true)
    } else {
        convert_loop::<T>(cx, which, false)
    }
}
/// `true` or `false`, or null, without a branch that depends on which. (That is hard to predict.)
unsafe fn bools<'de, T: FromJson<'de>>(cx: &Cx<'de>, which: Tokens) -> bool {
    let spans = ptr::addr_of!((*cx.queue).spans).cast::<u64>();
    let dsts = ptr::addr_of!((*cx.queue).dsts).cast::<*mut T>();
    let mut fine = true;
    for i in which {
        let (before, end) = ends(*spans.add(i));
        let text = u64::from_le((cx.buf.add(before + 1) as *const u64).read_unaligned());
        let n = end - before - 1;
        let is = |word: &[u8]| {
            (n == word.len())
                & (text << (64 - 8 * word.len()) == word.iter().rev().fold(0, |w, &c| w << 8 | c as u64) << (64 - 8 * word.len()))
        };
        let (yes, no, null) = (is(b"true"), is(b"false"), T::NULLABLE & is(b"null"));
        fine = scalar(fine & (yes | no | null));
        let v = core::hint::select_unpredictable(null, T::empty(), T::from_bool(yes));
        (*dsts.add(i)).write(v);
    }
    if unlikely(!fine) {
        // Once more, to find out which one is wrong.
        return convert_loop::<T>(cx, which, true);
    }
    true
}
/// The same with eight at a time however many there are, if they can be.
pub(crate) unsafe fn several<'de, T: FromJson<'de>>(cx: &Cx<'de>, which: Tokens) -> bool {
    if T::BOOL {
        return bools::<T>(cx, which);
    }
    if !WIDE || T::UNWANTED {
        return convert::<T>(cx, which);
    }
    eights::<T>(cx, which).unwrap_or_else(|| convert_loop::<T>(cx, which, true))
}
/// Converts eight at a time. Not if this is a type for which there is no way to do that.
#[inline(always)]
unsafe fn eights<'de, T: FromJson<'de>>(cx: &Cx<'de>, which: Tokens) -> Option<bool> {
    if let Some(max) = T::UINT {
        return Some(many::uints::<T>(cx, which, max));
    }
    if T::FLOAT {
        return Some(many::numbers::<T>(cx, which));
    }
    if T::BORROWS && likely(cx.moved.is_none()) {
        return Some(many::strs::<T>(cx, which));
    }
    None
}
#[inline(always)]
unsafe fn convert_loop<'de, T: FromJson<'de>>(cx: &Cx<'de>, mut which: Tokens, rough: bool) -> bool {
    let mut tok = Token { rough, ..Token::new(cx, 0, 0) };
    let spans = ptr::addr_of!((*cx.queue).spans).cast::<u64>();
    let dsts = ptr::addr_of!((*cx.queue).dsts).cast::<*mut T>();
    loop {
        let left = which;
        let Some(i) = which.next() else { break };
        tok.set(*spans.add(i));
        match T::scalar(&mut tok) {
            Some(v) => put(cx, tok.start, *dsts.add(i), v),
            None => {
                cx.fail(ErrorKind::BadValue, tok.start);
                fill::<T>(cx, left);
                return false;
            }
        }
    }
    cx.count(tok.strings);
    true
}
/// Puts a scalar that starts at a position where it belongs.
#[inline(always)]
unsafe fn put<T>(cx: &Cx, start: usize, to: *mut T, v: T) {
    if mem::needs_drop::<T>() && cx.byte(start.wrapping_sub(1)) == b':' {
        // This is `empty()`, unless a key was there twice, which will be noticed only later.
        ptr::drop_in_place(to);
    }
    to.write(v);
}
/// The same for a single one. (But if this fails, its target may still be without a value.)
pub(crate) unsafe fn single<'de, T: FromJson<'de>>(cx: &Cx<'de>, span: u64, to: *mut u8) -> bool {
    if T::UNWANTED {
        return unwanted(cx, span);
    }
    let to = to as *mut T;
    // First what is easy, as in most messages everything is. This way nothing has to be saved for later here.
    let (before, end) = ends(span);
    let (start, n) = (before + 1, end - before - 1);
    let p = cx.buf.add(start);
    if T::BORROWS {
        if likely(*p == b'"' && *p.add(n).sub(1) == b'"' && n > 1) {
            let mut at = start + 1;
            let mut fine = true;
            if unlikely(cx.rough()) {
                fine = !cx.any_backslash || !cx.maybe_escaped(at, at + n - 2);
                if let Some(moved) = cx.moved {
                    at = scan::Moved::origin(moved, at);
                }
            }
            if likely(fine) {
                if cx.strict {
                    cx.count(1);
                }
                to.write(T::borrowed(cx.src.add(at), n - 2));
                return true;
            }
        }
    } else if let Some(max) = T::UINT {
        if let Some(v) = num::digits(p, n, max) {
            to.write(T::from_uint(v));
            return true;
        }
    } else if T::FLOAT {
        if let Some(v) = num::short_float(p, n) {
            to.write(T::from_float(v));
            return true;
        }
    }
    single_slowly(cx, span, to)
}
#[inline(never)]
unsafe fn single_slowly<'de, T: FromJson<'de>>(cx: &Cx<'de>, span: u64, to: *mut T) -> bool {
    let mut tok = Token::new(cx, 0, 0);
    tok.set(span);
    let Some(v) = T::scalar(&mut tok) else {
        cx.fail(ErrorKind::BadValue, tok.start);
        return false;
    };
    put(cx, tok.start, to, v);
    if cx.strict {
        cx.count(tok.strings);
    }
    true
}
/// What is around the colon that is before a value.
#[inline(always)]
unsafe fn around(cx: &Cx, before: usize) -> [u8; 3] {
    (cx.buf.add(before - 1) as *const [u8; 3]).read()
}
/// Checks a scalar that nobody wants, and that there is a key before it. Accounts for that as well,
/// which nobody else has.
pub(crate) unsafe fn unwanted(cx: &Cx, span: u64) -> bool {
    if cx.recheck.get() {
        return true;
    }
    let (before, end) = ends(span);
    let a = around(cx, before);
    let mut tok = Token::new(cx, before + 1, end);
    if unlikely(a[0] != b'"' || a[1] != b':' || end - before < 2 || cx.strict && !tok.check()) {
        cx.fail(ErrorKind::BadValue, before);
        return false;
    }
    cx.count(1 + tok.strings);
    true
}
/// The same for several.
unsafe fn check_unwanted(cx: &Cx, which: Tokens) -> bool {
    if cx.recheck.get() {
        return true;
    }
    let spans = ptr::addr_of!((*cx.queue).spans).cast::<u64>();
    // Strings and others are checked separately, as it is hard to predict which comes next.
    let split = ptr::addr_of_mut!((*cx.queue).split).cast::<u16>();
    let (mut strings, mut others, mut fine) = (0, ROOM, true);
    for i in which {
        let (before, end) = ends(*spans.add(i));
        let a = around(cx, before);
        fine = scalar(fine) & (a[0] == b'"') & (a[1] == b':') & (end - before > 1);
        *split.add(strings) = i as u16;
        *split.add(others - 1) = i as u16;
        let string = a[2] == b'"';
        strings += string as usize;
        others -= !string as usize;
    }
    if unlikely(!fine) {
        return { which }.all(|i| unwanted(cx, *spans.add(i)));
    }
    if !cx.strict {
        return true;
    }
    let mut tok = Token::new(cx, 0, 0);
    for (from, to, string) in [(0, strings, true), (others, ROOM, false)] {
        for k in from..to {
            tok.set(*spans.add(*split.add(k) as usize));
            if unlikely(!if string { tok.check_str() } else { tok.check_plain() }) {
                cx.fail(ErrorKind::BadValue, tok.start);
                return false;
            }
        }
    }
    cx.count(strings + ROOM - others + tok.strings);
    true
}
/// Keeps the compiler from working on several at once, which takes a lot of code. Getting that into the
/// cache can take longer than the loop does.
#[inline(always)]
fn scalar(x: bool) -> bool {
    let mut y = x as u64;
    // Safety: this does nothing.
    unsafe { std::arch::asm!("/* {0} */", inout(reg) y, options(pure, nomem, nostack, preserves_flags)) };
    y != 0
}
/// Gives the targets of scalars valid values, now that they aren't going to be converted.
///
/// Members of objects have one already: `empty()`, or, if a key was there twice, what has been read for
/// the first one. That may own memory, so it has to stay. Only elements of lists have none yet.
#[cold]
#[inline(never)]
pub(crate) unsafe fn fill<'de, T: FromJson<'de>>(cx: &Cx<'de>, which: Tokens) {
    for i in which {
        // (Only what is in an object or list gets into the queue, so there always is something before it.)
        if cx.byte(ends((*cx.queue).spans[i]).0) != b':' {
            ((*cx.queue).dsts[i] as *mut T).write(T::empty());
        }
    }
}
/// Reads a scalar without queueing it. Unlike with nested values, `kp` is the entry
/// before it.
pub(crate) unsafe fn walk_direct<'de, T: FromJson<'de>>(cx: &Cx<'de>, kp: *const u32, dst: *mut u8, _: *const u8) -> Next {
    (if cx.direct(kp, dst as *mut T) { kp.add(1) } else { FAIL }, ptr::null_mut())
}

impl<'de> Cx<'de> {
    /// One for a text at `buf` that is the same as the input, has no escapes, and of which nothing else is
    /// known.
    #[inline(always)]
    fn new(buf: *const u8) -> Self {
        Cx {
            buf,
            src: buf,
            any_backslash: false,
            escapes: ptr::null(),
            short: true,
            moved: None,
            idx: ptr::null(),
            kinds: ptr::null(),
            entries: 0,
            arena: Cell::new(ptr::null_mut()),
            arena_end: ptr::null_mut(),
            room: ptr::null_mut(),
            reg: ptr::null_mut(),
            queue: ptr::null_mut(),
            queued: Cell::new(0),
            limit: Cell::new(ptr::null()),
            strings: Cell::new(0),
            defer: false,
            strict: false,
            recheck: Cell::new(false),
            skipped: Cell::new(ptr::null_mut()),
            seen: Cell::new([0; 4]),
            slowly: false,
            objects: objects::<Few, true, 0>,
            by_start: false,
            in_order: false,
            missed: Cell::new(0),
            message: 0,
            habits: Cell::new(Habits::default()),
            notes: ptr::null_mut(),
            depth: Cell::new(0),
            err: Cell::new(None),
            _p: PhantomData,
        }
    }
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    #[inline(always)]
    pub(crate) fn slowly(&self) -> bool {
        self.slowly
    }
    #[inline(always)]
    unsafe fn byte(&self, i: usize) -> u8 {
        *self.buf.add(i)
    }
    /// Accounts for `n` keys or strings, and with them for two quotes each.
    #[inline(always)]
    pub(crate) fn count(&self, n: usize) {
        self.strings.set(self.strings.get() + n);
    }
    /// Records an error, keeping the first one.
    #[cold]
    #[inline(never)]
    pub fn fail(&self, kind: ErrorKind, offset: usize) -> *const u32 {
        if self.err.get().is_none() {
            self.err.set(Some(Error { kind, offset }));
        }
        FAIL
    }
    #[inline(always)]
    pub(crate) unsafe fn as_static(&self) -> &Cx<'static> {
        mem::transmute::<&Cx<'de>, &Cx<'static>>(self)
    }
    // ------------------------------------------------------- what is where ---

    #[inline(always)]
    fn rough(&self) -> bool {
        self.any_backslash || self.moved.is_some()
    }
    /// Where the text that follows index entry `kp` starts.
    #[inline(always)]
    unsafe fn start(&self, kp: *const u32) -> usize {
        // (The first entry is -1.)
        (*kp).wrapping_add(1) as usize
    }
    /// Whether there is nothing between an entry and the next.
    #[inline(always)]
    unsafe fn blank(&self, kp: *const u32) -> bool {
        self.start(kp) == *kp.add(1) as usize
    }
    /// The key or scalar between an entry and the next.
    #[inline(always)]
    unsafe fn token(&self, kp: *const u32) -> Token<'_, 'de> {
        Token::new(self, self.start(kp), *kp.add(1) as usize)
    }

    // -------------------------------------------------------------- queue ---

    /// Queues the scalar after entry `kp`, or converts it if its type has no lane.
    #[inline(always)]
    unsafe fn push<T: FromJson<'de>>(&self, lane: Option<u32>, dst: *mut T, kp: *const u32) -> bool {
        let Some(lane) = lane else { return self.direct(kp, dst) };
        let at = self.cursor();
        Queue::write(self.queue, at, lane as u8, dst as *mut u8, span(kp));
        self.queued.set(at + 1);
        true
    }
    /// Converts the scalar after entry `kp` on the spot. On failure `dst` is left as
    /// it was.
    unsafe fn direct<T: FromJson<'de>>(&self, kp: *const u32, dst: *mut T) -> bool {
        let mut tok = self.token(kp);
        match T::scalar(&mut tok) {
            Some(v) => dst.write(v),
            None => {
                self.fail(ErrorKind::BadValue, tok.start);
                return false;
            }
        }
        self.count(tok.strings);
        true
    }
    /// Empties the queue if it might fill up before the next call, with the
    /// walk having got to `kp`. Must be called at least once per nested value.
    ///
    /// Conversions can allocate, and reading a field twice would leak what the
    /// first one allocated. So there must be no undetected duplicates now.
    #[inline(always)]
    pub(crate) unsafe fn make_room(&self, kp: *const u32) -> bool {
        if unlikely(kp >= self.limit.get()) {
            self.limit.set(kp.wrapping_add(BATCH));
            return self.settle();
        }
        true
    }
    /// Converts everything queued so far. The queue is empty afterwards, and
    /// everything that was in it has a valid value, even on failure.
    #[inline(never)]
    pub(crate) unsafe fn settle(&self) -> bool {
        self.each_lane(true)
    }
    /// The same without converting anything.
    #[cold]
    unsafe fn abandon(&self) {
        self.each_lane(false);
    }
    #[inline(always)]
    unsafe fn each_lane(&self, mut ok: bool) -> bool {
        let n = self.queued.replace(0);
        if unlikely(n > ROOM) {
            // This is what `make_room` is there to prevent.
            std::process::abort();
        }
        let lanes = (*self.reg).lanes.as_slice();
        let names = ptr::addr_of!((*self.queue).lanes).cast::<u8>();
        if !WIDE && !self.strict {
            // (These get there, but don't count.)
            Queue::take(self.queue, UNWANTED as u8);
        }
        // (If it is easy to predict what comes next this is quicker, unless some of them take long when they are alone.)
        if (n <= SINGLE || self.in_order && (n <= CHUNK || !(*self.reg).slow)) && ok {
            if !WIDE {
                (0..lanes.len()).for_each(|i| _ = Queue::take(self.queue, i as u8));
            }
            // (Nothing is loaded here in one piece that has just been stored in several, which would have to
            // wait until it has got to the cache.)
            for i in 0..n {
                // (There can be some among them that aren't scalars. See `flow.rs`.)
                if *names.add(i) >= NONE || !self.strict && *names.add(i) == UNWANTED as u8 {
                    continue;
                }
                let lane = lanes.get_unchecked(*names.add(i) as usize);
                let (span, to) = ((*self.queue).spans[i], (*self.queue).dsts[i]);
                if unlikely(!self.notes.is_null()) {
                    self.note_tokens(Tokens::one(&(i as u16)), lane.single as usize);
                }
                if unlikely(!(lane.single)(self.as_static(), span, to)) {
                    for at in (i..n).filter(|&at| *names.add(at) < NONE) {
                        (lanes[*names.add(at) as usize].fill)(self.as_static(), Tokens::one(&(at as u16)));
                    }
                    return false;
                }
            }
            return true;
        }
        if n == 0 {
            return ok;
        }
        if WIDE {
            end(self.queue, n);
        }
        // Most of them can be converted together, unless something else is to be found out.
        let together = WIDE && ok && self.moved.is_none() && self.notes.is_null();
        if together {
            ok = many::families(self, &(*self.reg).families, n);
        } else if unlikely(!self.notes.is_null()) {
            // (Most messages of this kind will be read in that way.)
            many::note_code(self);
        }
        // Always in the same order, so that it is easy to predict what comes next.
        for (i, lane) in lanes.iter().enumerate().skip(!self.strict as usize) {
            if together && lane.family {
                continue;
            }
            let which = if WIDE { pick(self.queue, n, i as u8) } else { Queue::take(self.queue, i as u8) };
            if which.is_empty() {
                continue;
            }
            if unlikely(!self.notes.is_null()) {
                self.note_tokens(which, lane.convert as usize);
            }
            if likely(ok) {
                ok = (lane.convert)(self.as_static(), which);
            } else {
                (lane.fill)(self.as_static(), which);
            }
        }
        ok
    }
    /// Memory for `n` values that lives as long as the parser isn't used again, or null if nothing can be
    /// borrowed from it.
    #[inline(always)]
    pub(crate) unsafe fn lend<T>(&self, n: usize) -> *mut T {
        if unlikely(self.room.is_null()) {
            return ptr::null_mut();
        }
        (*self.room).take(n)
    }
    /// Notes what a message is like.
    fn habit(&self, change: impl FnOnce(&mut Habits)) {
        let mut h = self.habits.get();
        change(&mut h);
        self.habits.set(h);
    }
    /// Notes that some memory is used.
    unsafe fn note(&self, at: usize, kind: u8) {
        if !self.notes.is_null() {
            (*self.notes).push((at, kind));
        }
    }
    /// The same for the first lines of a function.
    pub(crate) unsafe fn note_code(&self, at: usize, lines: usize) {
        (0..lines).for_each(|i| self.note(at + 64 * i, ahead::OTHER));
    }
    /// The same for tokens that are about to be converted, and the function that does it.
    #[cold]
    #[inline(never)]
    unsafe fn note_tokens(&self, which: Tokens, convert: usize) {
        for i in which {
            self.note(ptr::addr_of!((*self.queue).lanes) as usize + i, ahead::OTHER);
            self.note(ptr::addr_of!((*self.queue).spans) as usize + 8 * i, ahead::OTHER);
            self.note(ptr::addr_of!((*self.queue).dsts) as usize + 8 * i, ahead::OTHER);
        }
        self.note_code(convert, 6);
        self.note_code(Self::settle as *const () as usize, 16);
    }

    // ------------------------------------------------------------- values ---

    /// Steps over the closing bracket at entry `kp`.
    #[inline(always)]
    pub(crate) unsafe fn close(&self, kp: *const u32) -> *const u32 {
        if unlikely(!self.blank(kp)) {
            return self.fail(ErrorKind::Syntax, *kp as usize + 1);
        }
        kp.add(1)
    }

    /// Counts a level of nesting, for everything through which a type can contain
    /// itself: boxes, lists and maps. False if there are too many.
    #[inline(always)]
    fn push_depth(&self) -> bool {
        let d = self.depth.get() + 1;
        self.depth.set(d);
        d <= MAX_DEPTH
    }
    #[inline(always)]
    unsafe fn maybe_escaped(&self, from: usize, to: usize) -> bool {
        scan::maybe_escaped(self.escapes, from, to)
    }
    #[inline(always)]
    fn pop_depth(&self) {
        self.depth.set(self.depth.get() - 1);
    }

    /// Reads the nested value after entry `kp`. Like everything that reads values,
    /// this returns the entry after the value, or null on failure.
    #[inline(always)]
    unsafe fn nested(&self, kp: *const u32, dst: *mut u8, info: *const Info) -> *const u32 {
        if likely(self.blank(kp)) {
            let walk = (*info).walk.get().unwrap_unchecked();
            return walk(self.as_static(), kp.add(1), dst, info as *const u8).0;
        }
        self.null(kp, info)
    }
    #[inline(never)]
    unsafe fn null(&self, kp: *const u32, info: *const Info) -> *const u32 {
        if (*info).nullable.get() && self.token(kp).is_null() {
            return kp.add(1);
        }
        self.fail(ErrorKind::BadValue, self.start(kp))
    }

    /// Checks and drops the value after entry `kp`.
    #[inline(always)]
    unsafe fn skip(&self, kp: *const u32) -> *const u32 {
        if self.blank(kp) {
            return self.skip_nested(kp.add(1));
        }
        let mut tok = self.token(kp);
        if unlikely(self.strict && !tok.check()) {
            return self.fail(ErrorKind::BadValue, tok.start);
        }
        self.count(tok.strings);
        kp.add(1)
    }
    /// The same for a nested value whose opening bracket is at entry `kp`.
    #[inline(always)]
    pub(crate) unsafe fn skip_nested(&self, kp: *const u32) -> *const u32 {
        // This only finds the end. The rest is done later, for all such values together.
        let next = skip::skip(self, kp);
        if likely(!next.is_null()) {
            return next;
        }
        self.skip_slowly(kp)
    }
    /// Skips a nested value and checks it, bracket by bracket.
    #[inline(never)]
    unsafe fn skip_slowly(&self, mut kp: *const u32) -> *const u32 {
        let open = *kp as usize;
        let end = match self.byte(open) {
            b'{' => b'}',
            b'[' => b']',
            _ => return self.fail(ErrorKind::Syntax, open),
        };
        if !self.push_depth() {
            return self.fail(ErrorKind::TooDeep, open);
        }
        if self.byte(*kp.add(1) as usize) == end && self.blank(kp) {
            self.pop_depth();
            return self.close(kp.add(1));
        }
        loop {
            if end == b'}' {
                self.count(1);
                if self.byte(*kp.add(1) as usize) != b':' || !self.token(kp).check_str() {
                    return self.fail(ErrorKind::Syntax, self.start(kp));
                }
                kp = kp.add(1);
            }
            kp = if self.blank(kp) { self.skip_slowly(kp.add(1)) } else { self.skip(kp) };
            if kp.is_null() {
                return kp;
            }
            let at = *kp as usize;
            match self.byte(at) {
                b',' => {}
                c if c == end => break,
                _ => return self.fail(ErrorKind::Syntax, at),
            }
        }
        self.pop_depth();
        self.close(kp)
    }

    /// Looks up the key after entry `kp` the ordinary way. Returns the number of its descriptor, which is 0
    /// if it isn't a field, or none on failure.
    #[inline(never)]
    pub(crate) unsafe fn slow_key(&self, kp: *const u32, names: &mut Names) -> Option<usize> {
        let start = self.start(kp);
        let key = if self.byte(*kp.add(1) as usize) == b':' { self.token(kp).str() } else { None };
        let Some(k) = key else {
            self.fail(ErrorKind::Syntax, start);
            return None;
        };
        if let Some(&i) = names.by_name.get(k.as_bytes()) {
            return Some(i);
        }
        if names.deny_unknown {
            self.fail(ErrorKind::UnknownField, start);
            return None;
        }
        // Unless it is written in an unusual way it has only come here because it was taken for a field.
        // That can be avoided, but not before the next message.
        if !self.slowly && names.other(k.as_bytes()) {
            (*self.reg).stale = true;
        }
        Some(0)
    }

    /// Skips a key that isn't a field and its value, which is nested. `kp` is the entry before the key. All that
    /// is known of that is that it begins with a quote.
    #[inline(always)]
    pub(crate) unsafe fn skip_member(&self, kp: *const u32) -> *const u32 {
        let c = *kp.add(1) as usize;
        if unlikely(self.byte(c) != b':' || self.byte(c - 1) != b'"') {
            return self.fail(ErrorKind::Syntax, c);
        }
        self.count(1);
        self.skip_nested(kp.add(2))
    }
}

/// What a `null` is read as where there may be one instead of a nested value: nothing.
pub(crate) struct Null;
unsafe impl<'de> FromJson<'de> for Null {
    const SCALAR: bool = true;
    fn empty() -> Self {
        Null
    }
    #[inline(always)]
    fn scalar(t: &mut Token<'_, 'de>) -> Option<Self> {
        t.is_null().then_some(Null)
    }
}
/// What any other scalar would be read as in that place.
pub(crate) struct Wrong;
unsafe impl<'de> FromJson<'de> for Wrong {
    const SCALAR: bool = true;
    fn empty() -> Self {
        Wrong
    }
}

/// What becomes of a scalar that nobody wants: it is checked. See [`check_unwanted`].
pub(crate) struct Ignored;
unsafe impl<'de> FromJson<'de> for Ignored {
    const SCALAR: bool = true;
    const UNWANTED: bool = true;
    #[inline(always)]
    fn empty() -> Self {
        Ignored
    }
}

// ------------------------------------------------------------------ structs ---

/// Reads a struct described by `info` into `dst`.
///
/// # Safety
/// As for [`FromJson::walk`].
#[inline]
pub unsafe fn walk_object<'de>(cx: &Cx<'de>, kp: *const u32, dst: *mut u8, info: &Info) -> *const u32 {
    walk_objects(cx, kp, dst, dst, 0, info).0
}

/// Reads structs that follow one another in an array, from the one whose bracket is at
/// entry `kp` on. They go to `dst`, `dst + size` and so on, all of which must hold
/// `empty()`. Stops at `last` or when what follows isn't another struct.
///
/// Returns the entry after the last one read, or null, and where that one is.
#[inline(always)]
unsafe fn walk_objects<'de>(cx: &Cx<'de>, kp: *const u32, dst: *mut u8, last: *mut u8, size: usize, info: &Info) -> (*const u32, *mut u8) {
    any_objects(cx, kp, dst, last, size, info.object.get(), info.wide.get())
}
#[inline(always)]
unsafe fn any_objects<'de>(
    cx: &Cx<'de>,
    kp: *const u32,
    dst: *mut u8,
    last: *mut u8,
    size: usize,
    obj: *const Object,
    wide: bool,
) -> (*const u32, *mut u8) {
    if unlikely(wide) {
        objects::<Many, true, 0>(cx.as_static(), kp, dst, last, size, obj)
    } else {
        (cx.objects)(cx.as_static(), kp, dst, last, size, obj)
    }
}

/// Which fields of a struct have been read, and how many were read in total. If
/// the total is higher than the number of distinct ones there was a duplicate.
pub(crate) trait Seen: Copy {
    const NONE: Self;
    /// Whether there can be more than 64 fields.
    const WIDE: bool = false;
    /// The same for a walk with notes of the memory used, and which gives keys that aren't fields a
    /// second look.
    type Slowly: Seen;
    const SLOWLY: bool = false;
    /// Adds a member, and whether these were [`MEMBERS`] since `NONE` or [`again`](Self::again).
    fn add(self, mark: u64) -> (Self, bool);
    /// Begins to count to that anew. By now it has to be clear that there is no duplicate.
    fn again(self) -> Self;
    /// Those of up to 64 fields that haven't been read, and [`REPORT`].
    fn missing(self, required: u64) -> u64;
    /// How many of them were fields.
    fn count(self) -> usize;
    fn duplicate(self) -> bool;
    fn bits(self) -> [u64; 4];
}
/// Fields a struct can have and still be tracked in one register.
pub(crate) const FEW: usize = 47;
/// The first of the bits in which those are counted. (The one between is for [`REPORT`] and never set.)
const COUNT: usize = FEW + 1;
/// `Desc::mark` for a field, or for a key that isn't one but whose value is queued.
pub(crate) fn mark(field: Option<u8>, wide: bool) -> u64 {
    match (field, wide) {
        (Some(field), false) => 1 << field | 1 << COUNT | 1 << 56,
        (None, false) => 1 << 56,
        (Some(field), true) => field as u64 | 1 << 8 | 1 << 40,
        (None, true) => 1 << 40,
    }
}
/// The sum of the marks of all members read: one bit for each field, then how many of them were read,
/// and how many members, including those that aren't fields.
///
/// The sum of `n` powers of two has `n` bits set only if they are all different, so a duplicate shows
/// up as a count that is higher than the number of bits. (What the bits carry over makes it even
/// higher.) The last part starts high enough to overflow after [`MEMBERS`], which costs nothing to
/// notice. That is soon enough for the count: until then it can't get higher than the 47 different ones
/// there may have been before, plus 130 (some more than [`MEMBERS`]), plus what is carried over: two for four of
/// the highest bit.
#[derive(Clone, Copy)]
pub(crate) struct Few(u64);
const _: () = assert!(FEW + (MEMBERS + ROW / 2 + 2) * 3 / 2 < 256);
impl Seen for Few {
    type Slowly = Slowly<Few>;
    const NONE: Self = Few((256 - MEMBERS as u64) << 56);
    #[inline(always)]
    fn add(self, mark: u64) -> (Self, bool) {
        let (sum, over) = self.0.overflowing_add(mark);
        (Few(sum), over)
    }
    #[inline(always)]
    fn again(self) -> Self {
        Few(self.0 << 8 >> 8 | Self::NONE.0)
    }
    #[inline(always)]
    fn missing(self, required: u64) -> u64 {
        required & !self.0
    }
    #[inline(always)]
    fn count(self) -> usize {
        (self.0 >> COUNT) as usize & 0xFF
    }
    #[inline(always)]
    fn duplicate(self) -> bool {
        (self.0 << (64 - COUNT)).count_ones() as usize != self.count()
    }
    #[inline(always)]
    fn bits(self) -> [u64; 4] {
        [self.0 & ((1 << FEW) - 1), 0, 0, 0]
    }
}
impl Few {
    /// The same as what `add` says, but for a few members after that as well.
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    #[inline(always)]
    pub fn crowded(self) -> bool {
        self.0 < Self::NONE.0
    }
}
/// The bits, and both counts.
#[derive(Clone, Copy)]
struct Many([u64; 4], u32, u32);
impl Seen for Many {
    const WIDE: bool = true;
    type Slowly = Slowly<Many>;
    const NONE: Self = Many([0; 4], 0, 0);
    #[inline(always)]
    fn add(mut self, mark: u64) -> (Self, bool) {
        let one = mark >> 8 & 1;
        self.0[(mark >> 6) as usize & 3] |= one << (mark & 63);
        self.1 += one as u32;
        self.2 += (mark >> 40) as u32;
        (self, self.2 >= MEMBERS as u32)
    }
    #[inline(always)]
    fn again(self) -> Self {
        Many(self.0, self.1, 0)
    }
    #[inline(always)]
    fn missing(self, required: u64) -> u64 {
        required & !self.0[0]
    }
    #[inline(always)]
    fn count(self) -> usize {
        self.1 as usize
    }
    #[inline(always)]
    fn duplicate(self) -> bool {
        self.0.iter().map(|w| w.count_ones()).sum::<u32>() != self.1
    }
    #[inline(always)]
    fn bits(self) -> [u64; 4] {
        self.0
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Slowly<S>(S);
impl<S: Seen> Seen for Slowly<S> {
    const WIDE: bool = S::WIDE;
    type Slowly = Self;
    const SLOWLY: bool = true;
    const NONE: Self = Slowly(S::NONE);
    fn add(self, mark: u64) -> (Self, bool) {
        let (s, over) = self.0.add(mark);
        (Slowly(s), over)
    }
    fn again(self) -> Self {
        Slowly(self.0.again())
    }
    fn missing(self, required: u64) -> u64 {
        self.0.missing(required)
    }
    fn count(self) -> usize {
        self.0.count()
    }
    fn duplicate(self) -> bool {
        self.0.duplicate()
    }
    fn bits(self) -> [u64; 4] {
        self.0.bits()
    }
}

/// A struct whose reading was interrupted by one inside it.
#[derive(Clone, Copy)]
struct Frame<S> {
    dst: *mut u8,
    obj: *const Object,
    seen: S,
    next: *const Desc,
}
/// Levels of structs within structs that are read without a call.
const FRAMES: usize = 12;
/// Ways to find out which field a key is for.
pub(crate) const IN_ORDER: u8 = 1;
pub(crate) const SHORT: u8 = 2;
pub(crate) const LONG: u8 = 3;
type Objects = unsafe fn(&Cx<'static>, *const u32, *mut u8, *mut u8, usize, *const Object) -> (*const u32, *mut u8);

/// The loops over the members of structs, and over the structs in a list.
///
/// Plain scalars, empty lists and structs within the struct are handled here;
/// everything else is in `member`. Keeping the number of live variables down to what
/// fits in callee-saved registers is what makes this fast: a single spill puts a
/// store and a reload on the path from one iteration to the next.
///
/// There are three ways to find out which field a key is for, which is what `HOW` is about. With [`IN_ORDER`] it is
/// compared with the one that usually comes next, which is right almost always if messages come from one program.
/// The others are to look it up, which takes twice as long, but doesn't depend on that. See `key_hash` for the
/// difference between those.
///
/// With `STRICT` the values of keys that aren't fields are queued as well, to be checked.
#[inline(never)]
pub(crate) unsafe fn objects<S: Seen, const STRICT: bool, const HOW: u8>(
    cx: &Cx<'static>,
    mut kp: *const u32,
    mut dst: *mut u8,
    last: *mut u8,
    size: usize,
    mut obj: *const Object,
) -> (*const u32, *mut u8) {
    if !S::SLOWLY && unlikely(cx.slowly) {
        cx.note_code(objects::<S, STRICT, HOW> as *const () as usize, 42);
        return objects::<S::Slowly, STRICT, 0>(cx, kp, dst, last, size, obj);
    }
    let in_order = HOW == IN_ORDER;
    // (Where the compiler can't know better it is counted.)
    let all = if S::SLOWLY || S::WIDE { cx.strict } else { STRICT };
    let count = all || in_order || S::SLOWLY || S::WIDE;
    let buf = cx.buf;
    let queue = cx.queue;
    let mut frames = [const { mem::MaybeUninit::<Frame<S>>::uninit() }; FRAMES];
    let mut depth = 0;

    let fail = (FAIL, dst);
    if !cx.make_room(kp) {
        return fail;
    }
    // Where the next scalar goes in the queue.
    let mut cur = cx.cursor();
    let mut seen = S::NONE;
    // The key that is expected next.
    let mut next = ptr::null();
    macro_rules! failed {
        ($kind:ident, $at:expr) => {{
            cx.queued.set(cur);
            cx.fail(ErrorKind::$kind, $at);
            return fail;
        }};
    }
    macro_rules! add {
        ($d:expr, $p:expr) => {
            let over;
            (seen, over) = seen.add((*$d).mark);
            if unlikely(over) {
                cx.queued.set(cur);
                if !crowded(cx, seen, $p) {
                    return fail;
                }
                seen = seen.again();
                cur = cx.cursor();
            }
        };
    }
    // Whether a struct starts at `kp`, or this one goes on there after one inside it. (This is always clear where
    // it is set, so the compiler can turn it into jumps.)
    let mut starts = true;
    'object: loop {
        let mut empty = false;
        if starts {
            // It is described by `obj` and goes to `dst`.
            if S::SLOWLY {
                cx.note(obj as usize, ahead::TABLE);
            }
            seen = S::NONE;
            if in_order {
                next = Object::descs(obj).add(1);
            }
            if unlikely(*buf.add(*kp as usize) != b'{' || *buf.add(*kp.add(1) as usize) == b'}') {
                kp = empty_object(cx, kp);
                if kp.is_null() {
                    cx.queued.set(cur);
                    return fail;
                }
                empty = true;
            }
        }
        while likely(!empty) {
            // `p` is the byte before the key's opening quote, `c` its colon.
            let p = *kp as usize;
            let c = *kp.add(1) as usize;
            let key = buf.add(p + 1);
            let (mut d, mut diff);
            if in_order {
                d = next;
                diff = compare(key, d);
                next = next.add(1);
                if unlikely(!diff.at_most_first()) {
                    cx.missed.set(cx.missed.get() + 1);
                    d = find::<HOW>(cx, obj, p, c);
                    diff = compare(key, d);
                    next = if d == Object::descs(obj) { next.sub(1) } else { d.add(1) };
                    if unlikely(*buf.add(c) != b':') {
                        failed!(Syntax, c);
                    }
                }
            } else {
                d = find::<HOW>(cx, obj, p, c);
                diff = compare(key, d);
            }
            // Keys that aren't fields get a second look if this is the version for that.
            let mut look = false;
            if S::SLOWLY {
                cx.note(d as usize, ahead::TABLE);
                if !matches!((*d).lit[0], b'"' | NOT_PLAIN_OTHER) {
                    cx.note_code((*d).how.nothing, 8);
                }
                look = d == Object::descs(obj);
            }
            // Whether the value is nested is hard to predict. So this is the first thing to find out, and in
            // the quickest way: what kind of field it is only turns out much later. (But if keys come as
            // expected there is no need to look. What isn't a scalar can't be converted.)
            let nested = *buf.add(c + 1) & !0x20 == b'[';
            let mut scalar = !nested;
            if in_order {
                scalar |= diff.none() & ((*d).how.lane as u8 != UNWANTED as u8);
            }
            if likely(scalar) {
                if likely(diff.none() && !look) {
                    // (A key without a colon looks like one that isn't known.)
                    if !in_order && unlikely(*buf.add(c) != b':') {
                        failed!(Syntax, c);
                    }
                    add!(d, p);
                    let lane = (*d).how.lane as u8;
                    if S::SLOWLY {
                        cx.habit(|h| {
                            h.scalars += 1;
                            h.unwanted += (lane == UNWANTED as u8) as u32;
                        });
                    }
                    Queue::write(queue, cur, lane, dst.add((*d).off as usize), span(kp.add(1)));
                    cur += if all { 1 } else { (lane != UNWANTED as u8) as usize };
                    kp = kp.add(2);
                    if likely(*buf.add(*kp as usize) == b',') {
                        continue;
                    }
                    break;
                }
                let kind = (*d).lit[0];
                let known = diff.first() & (*key == b'"');
                if known && kind == NOT_PLAIN_NULLABLE && *(buf.add(c + 1) as *const [u8; 4]) == *b"null" && *kp.add(2) as usize == c + 5 {
                    // `null` instead of something nested, which is what is there already.
                    add!(d, p);
                    kp = kp.add(2);
                } else if known && kind == NOT_PLAIN_OTHER {
                    // Nobody wants it anyway.
                    add!(d, p);
                    Queue::write(queue, cur, UNWANTED as u8, dst, span(kp.add(1)));
                    cur += all as usize;
                    kp = kp.add(2);
                } else {
                    cx.queued.set(cur);
                    (kp, seen) = member::<S>(cx, kp, dst, obj, seen);
                    if unlikely(kp.is_null()) || !cx.make_room(kp) {
                        return fail;
                    }
                    cur = cx.cursor();
                }
            } else if likely(diff.at_most_first() & (*key == b'"')) && (diff.first() || (*d).how.nothing == UNWANTED as usize) && !look {
                add!(d, p);
                // Nested values can own memory, so this has to be ruled out before going further.
                if unlikely(seen.duplicate()) {
                    failed!(DuplicateField, p);
                }
                if S::SLOWLY {
                    cx.habit(|h| h.rows += 1);
                }
                let kind = (*d).lit[0];
                if (buf.add(c + 1) as *const [u8; 2]).read() == *b"[]"
                    && matches!(kind, NOT_PLAIN_LIST | NOT_PLAIN_LENT)
                    && *kp.add(4) as usize == c + 3
                {
                    // An empty list, which is what is there already.
                    kp = kp.add(4);
                } else if let Some(n) = if WIDE && !S::SLOWLY && kind == NOT_PLAIN_LENT {
                    many::lend(cx, kp.add(2), cur, dst.add((*d).off as usize), (*d).target as usize)
                } else {
                    None
                } {
                    // A short list of scalars.
                    cur += n;
                    kp = kp.add(n + 3);
                    if unlikely(kp >= cx.limit.get()) {
                        cx.queued.set(cur);
                        if !cx.make_room(kp) {
                            return fail;
                        }
                        cur = cx.cursor();
                    }
                } else {
                    // One call for everything there is, as it is hard to predict
                    // which kind of value comes next.
                    cx.queued.set(cur);
                    let mut inner = ptr::null_mut();
                    if (*d).how.nothing == UNWANTED as usize {
                        kp = cx.skip_member(kp);
                        if S::SLOWLY && !kp.is_null() {
                            cx.habit(|h| h.skipped += *kp - c as u32);
                        }
                    } else {
                        let field = dst.add((*d).off as usize);
                        (kp, inner) = ((*d).how.walk)(cx, kp.add(2), field, (*d).target);
                    }
                    if !inner.is_null() {
                        let object = (*d).target as *const Object;
                        if likely(depth < FRAMES && kp < cx.limit.get()) {
                            let f = frames.get_unchecked_mut(depth).as_mut_ptr();
                            (*f).dst = dst;
                            (*f).obj = obj;
                            (*f).seen = seen;
                            if in_order {
                                (*f).next = next;
                            }
                            depth += 1;
                            dst = inner;
                            obj = object;
                            cur = cx.cursor();
                            starts = true;
                            continue 'object;
                        }
                        (kp, _) = objects::<S, STRICT, HOW>(cx, kp, inner, inner, 0, object);
                    }
                    if unlikely(kp.is_null()) || !cx.make_room(kp) {
                        return fail;
                    }
                    cur = cx.cursor();
                }
            } else {
                cx.queued.set(cur);
                (kp, seen) = member::<S>(cx, kp, dst, obj, seen);
                if unlikely(kp.is_null()) || !cx.make_room(kp) {
                    return fail;
                }
                cur = cx.cursor();
            }
            if *buf.add(*kp as usize) != b',' {
                break;
            }
        }
        // The end of this struct, and maybe of those around it.
        loop {
            if S::SLOWLY {
                cx.habit(|h| h.rows += 1);
            }
            kp = finish::<S>(cx, kp, obj, seen, count);
            if unlikely(kp.is_null()) {
                cx.queued.set(cur);
                return fail;
            }
            if depth == 0 {
                // On to the next one if there is one and there is room for it.
                if dst != last && *buf.add(*kp as usize) == b',' && *kp.add(1) == *kp + 1 && kp < cx.limit.get() {
                    kp = kp.add(1);
                    dst = dst.add(size);
                    starts = true;
                    continue 'object;
                }
                cx.queued.set(cur);
                return (kp, dst);
            }
            depth -= 1;
            let f = frames.get_unchecked(depth).as_ptr();
            (dst, obj, seen) = ((*f).dst, (*f).obj, (*f).seen);
            if in_order {
                next = (*f).next;
            }
            // (The structs around this one may have many more members.)
            if unlikely(kp >= cx.limit.get()) {
                cx.queued.set(cur);
                if !cx.make_room(kp) {
                    return fail;
                }
                cur = cx.cursor();
            }
            if *buf.add(*kp as usize) == b',' {
                starts = false;
                continue 'object;
            }
        }
    }
}

/// The version of this that takes notes and gives keys that aren't fields a second look.
#[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
#[inline(always)]
pub(crate) unsafe fn slow_objects<const STRICT: bool>(
    cx: &Cx<'static>,
    kp: *const u32,
    dst: *mut u8,
    last: *mut u8,
    size: usize,
    obj: *const Object,
) -> (*const u32, *mut u8) {
    objects::<Slowly<Few>, STRICT, 0>(cx, kp, dst, last, size, obj)
}
/// The one of these functions that is best for a message.
#[inline(always)]
fn choose(strict: bool, how: u8, long_rows: bool) -> Objects {
    use arch::walk::structs;
    if WIDE && long_rows {
        return match (strict, how) {
            (false, IN_ORDER) => structs::<false, IN_ORDER>,
            (false, SHORT) => structs::<false, SHORT>,
            (false, _) => structs::<false, LONG>,
            (true, IN_ORDER) => structs::<true, IN_ORDER>,
            (true, SHORT) => structs::<true, SHORT>,
            (true, _) => structs::<true, LONG>,
        };
    }
    match (strict, how) {
        (false, IN_ORDER) => objects::<Few, false, IN_ORDER>,
        (false, SHORT) => objects::<Few, false, SHORT>,
        (false, _) => objects::<Few, false, LONG>,
        (true, IN_ORDER) => objects::<Few, true, IN_ORDER>,
        (true, SHORT) => objects::<Few, true, SHORT>,
        (true, _) => objects::<Few, true, LONG>,
    }
}

/// Looks up a key. Returns the only descriptor that can be right.
#[inline(always)]
pub(crate) unsafe fn find<const HOW: u8>(cx: &Cx, obj: *const Object, p: usize, c: usize) -> *const Desc {
    // (Only one of these isn't known to the compiler, for when it doesn't matter.)
    let hash = if HOW == SHORT || HOW != LONG && cx.by_start { key_hash::<true>(cx.buf, p, c) } else { key_hash::<false>(cx.buf, p, c) };
    (obj as *const Desc).add(*(*obj).index.add((*obj).hash.slot(hash)) as usize)
}

/// For when a struct has had so many members, up to the one after position `p`, that the queues may be
/// full: empties them if there is no duplicate.
#[cold]
#[inline(never)]
pub(crate) unsafe fn crowded<S: Seen>(cx: &Cx, seen: S, p: usize) -> bool {
    if seen.duplicate() {
        cx.fail(ErrorKind::DuplicateField, p);
        return false;
    }
    cx.settle()
}

/// Everything about the end of an object, starting with making sure it is one.
#[inline(always)]
pub(crate) unsafe fn finish<S: Seen>(cx: &Cx, kp: *const u32, obj: *const Object, seen: S, count: bool) -> *const u32 {
    let at = *kp as usize;
    if unlikely(cx.byte(at) != b'}') {
        return cx.fail(ErrorKind::Syntax, at);
    }
    if unlikely(seen.duplicate()) {
        return cx.fail(ErrorKind::DuplicateField, at);
    }
    if count {
        cx.count(seen.count());
    }
    let missing = seen.missing((*obj).required);
    if S::WIDE {
        let bits = seen.bits();
        let names = (*(*(*obj).info).names.get()).as_ref().unwrap_unchecked();
        if missing != 0 || (1..4).any(|i| names.required[i] & !bits[i] != 0) {
            return cx.fail(ErrorKind::MissingField, at);
        }
        cx.seen.set(bits);
    } else if unlikely(missing != 0) {
        if missing != REPORT {
            return cx.fail(ErrorKind::MissingField, at);
        }
        cx.seen.set(seen.bits());
    }
    cx.close(kp)
}

#[cold]
#[inline(never)]
pub(crate) unsafe fn empty_object(cx: &Cx, kp: *const u32) -> *const u32 {
    let open = *kp as usize;
    if cx.byte(open) != b'{' {
        return cx.fail(ErrorKind::BadValue, open);
    }
    cx.close(kp)
}

/// Reads one member of a struct, whatever it is. `kp` is the entry before its key.
#[inline(never)]
pub(crate) unsafe fn member<'de, S: Seen>(cx: &Cx<'de>, kp: *const u32, dst: *mut u8, obj: *const Object, seen: S) -> (*const u32, S) {
    let bad = (FAIL, seen);
    let (p, c) = (*kp as usize, *kp.add(1) as usize);
    let names = &mut **(*(*(*obj).info).names.get()).as_mut().unwrap_unchecked();
    let descs = Object::descs(obj);
    let mut i = find::<0>(cx, obj, p, c).offset_from(descs) as usize;
    if unlikely(i == 0 || !is_key(cx, kp, descs.add(i), names, i)) {
        i = match cx.slow_key(kp, names) {
            Some(i) => i,
            None => return bad,
        };
    }
    let (d, more) = (*descs.add(i), names.more[i]);
    let (seen, _) = seen.add(d.mark);
    // See `objects` for why this can't wait.
    if unlikely(seen.duplicate()) {
        cx.fail(ErrorKind::DuplicateField, p);
        return bad;
    }
    let seen = seen.again();
    let kp = kp.add(1);
    if i == 0 || more.kind == K_OTHER {
        if i == 0 && unlikely(!cx.notes.is_null()) {
            let when = (*cx.notes).len();
            names.stranger(slice(cx.buf.add(p + 2), c.saturating_sub(p + 3)), cx.blank(kp), when, cx.message);
        }
        cx.count(1);
        let end = cx.skip(kp);
        if unlikely(cx.slowly) && !end.is_null() {
            let nested = cx.blank(kp);
            cx.habit(|h| {
                if nested {
                    h.rows += 1;
                    h.skipped += *end - c as u32;
                } else {
                    h.scalars += 1;
                    h.unwanted += 1;
                }
            });
        }
        return (end, seen);
    }
    let field = dst.add(d.off as usize);
    let kp = match more.kind {
        K_SCALAR => {
            let at = cx.cursor();
            Queue::write(cx.queue, at, d.how.lane as u8, field, span(kp));
            cx.queued.set(at + 1);
            kp.add(1)
        }
        K_DIRECT => (d.how.walk)(cx.as_static(), kp, field, ptr::null()).0,
        _ if cx.blank(kp) => {
            let (kp, inner) = (d.how.walk)(cx.as_static(), kp.add(1), field, d.target);
            if inner.is_null() {
                kp
            } else {
                objects::<S, true, 0>(cx.as_static(), kp, inner, inner, 0, d.target as *const Object).0
            }
        }
        K_NESTED => cx.null(kp, more.info),
        _ => cx.fail(ErrorKind::BadValue, cx.start(kp)),
    };
    (kp, seen)
}

/// Whether the key after entry `kp` is that of field number `i`, which `d` describes.
#[inline(always)]
pub(crate) unsafe fn is_key(cx: &Cx, kp: *const u32, d: *const Desc, names: &Names, i: usize) -> bool {
    let (p, c) = (*kp as usize, *kp.add(1) as usize);
    let key = cx.buf.add(p + 1);
    let more = &names.more[i];
    let len = more.len as usize;
    if len != c - p || cx.byte(c) != b':' {
        return false;
    }
    if len > LIT {
        return slice(key, len - 1) == slice(names.text.as_ptr().add(more.text as usize), len - 1);
    }
    // The first two bytes of the descriptor may be markers.
    compare(key, d).first_two() && *key == b'"' && *key.add(1) == more.second
}

impl Cx<'_> {
    /// Whether the struct just read by [`walk_object`] contained field `n`.
    #[inline(always)]
    pub fn saw(&self, n: usize) -> bool {
        self.seen.get()[n / 64] >> (n % 64) & 1 != 0
    }
}

// ------------------------------------------------------------------- arrays ---

/// Where a list is kept.
trait List<T>: Sized {
    fn new() -> Self;
    /// Memory for at least `n` elements and for how many exactly. Or null.
    unsafe fn make(cx: &Cx, n: usize) -> (*mut T, usize);
    /// Makes `at` a list of the `n` elements at `p`, where there is memory for `cap`.
    unsafe fn put(at: *mut Self, p: *mut T, n: usize, cap: usize);
    /// Leaves only the first `n` elements of a list.
    unsafe fn shorten(at: *mut Self, n: usize);
    /// Moves the `n` elements of a list to where there is memory for at least `cap`. Returns the same as
    /// `make`.
    unsafe fn grow(cx: &Cx, at: *mut Self, p: *mut T, n: usize, cap: usize) -> (*mut T, usize);
}
impl<T> List<T> for Vec<T> {
    fn new() -> Self {
        Vec::new()
    }
    #[inline(always)]
    unsafe fn make(_: &Cx, n: usize) -> (*mut T, usize) {
        let mut v = mem::ManuallyDrop::new(Vec::with_capacity(n));
        (v.as_mut_ptr(), v.capacity())
    }
    #[inline(always)]
    unsafe fn put(at: *mut Self, p: *mut T, n: usize, cap: usize) {
        // (What was there before is the same list, or empty.)
        at.write(Vec::from_raw_parts(p, n, cap));
    }
    #[inline(always)]
    unsafe fn shorten(at: *mut Self, n: usize) {
        (*at).truncate(n);
    }
    #[inline(always)]
    unsafe fn grow(_: &Cx, at: *mut Self, _: *mut T, n: usize, cap: usize) -> (*mut T, usize) {
        (*at).reserve_exact(cap - n);
        ((*at).as_mut_ptr(), (*at).capacity())
    }
}
impl<'a, T: Copy> List<T> for &'a [T] {
    fn new() -> Self {
        &[]
    }
    #[inline(always)]
    unsafe fn make(cx: &Cx, n: usize) -> (*mut T, usize) {
        (cx.lend(n), n)
    }
    #[inline(always)]
    unsafe fn put(at: *mut Self, p: *mut T, n: usize, _: usize) {
        at.write(std::slice::from_raw_parts(p, n));
    }
    #[inline(always)]
    unsafe fn shorten(at: *mut Self, n: usize) {
        let all: &'a [T] = at.read();
        at.write(all.get_unchecked(..n));
    }
    #[inline(always)]
    unsafe fn grow(cx: &Cx, _: *mut Self, p: *mut T, n: usize, cap: usize) -> (*mut T, usize) {
        let q: *mut T = cx.lend(cap);
        if !q.is_null() {
            ptr::copy_nonoverlapping(p, q, n);
        }
        (q, cap)
    }
}

unsafe impl<'de, T: FromJson<'de>> FromJson<'de> for Vec<T> {
    const SCALAR: bool = false;
    const LIST: bool = true;
    #[inline(always)]
    fn empty() -> Self {
        Vec::new()
    }
    fn build(b: &mut Builder<'_>) {
        b.child::<T>();
    }
    fn list(reg: &mut Registry) -> Option<(usize, ReadFn<'de>)> {
        let lane = if T::SCALAR { reg.lane::<T>()? } else { return None };
        Some((elements(lane as usize, size_of::<T>(), align_of::<T>()), walk_list::<T, Self>))
    }
    fn group(reg: &mut Registry) -> Option<Group> {
        // (Those without a size have no memory, and more than there is room for.)
        if !T::OBJECT || size_of::<T>() == 0 {
            return None;
        }
        Some(Group { inner: reg.info::<T>(), list: Some(ListParts::new(true)?), optional: None })
    }
    #[inline]
    unsafe fn walk(cx: &Cx<'de>, kp: *const u32, dst: *mut Self, info: &Info) -> *const u32 {
        walk_nested::<T, Self>(cx, kp, dst, info)
    }
}
/// A list in memory that belongs to the parser, which is faster than one of its own. Only for
/// [`Parser::parse_borrowed`] and [`Parser::parse_borrowed_into`].
unsafe impl<'de: 'a, 'a, T: FromJson<'de> + Copy> FromJson<'de> for &'a [T] {
    const SCALAR: bool = false;
    const LIST: bool = true;
    const LENT: bool = true;
    #[inline(always)]
    fn empty() -> Self {
        &[]
    }
    fn build(b: &mut Builder<'_>) {
        b.child::<T>();
    }
    fn list(reg: &mut Registry) -> Option<(usize, ReadFn<'de>)> {
        let lane = if T::SCALAR { reg.lane::<T>()? } else { return None };
        Some((elements(lane as usize, size_of::<T>(), align_of::<T>()), walk_list::<T, Self>))
    }
    fn group(reg: &mut Registry) -> Option<Group> {
        if !T::OBJECT || size_of::<T>() == 0 {
            return None;
        }
        Some(Group { inner: reg.info::<T>(), list: Some(ListParts::new(false)?), optional: None })
    }
    #[inline]
    unsafe fn walk(cx: &Cx<'de>, kp: *const u32, dst: *mut Self, info: &Info) -> *const u32 {
        walk_nested::<T, Self>(cx, kp, dst, info)
    }
}

/// Reads a list of anything into `dst`, which is empty.
#[inline(always)]
unsafe fn walk_nested<'de, T: FromJson<'de>, L: List<T>>(cx: &Cx<'de>, mut kp: *const u32, dst: *mut L, info: &Info) -> *const u32 {
    let elem: *const Info = info.inner.get();
    if T::SCALAR {
        let lane = (*elem).lane.get().map_or(LANES, |l| l as usize);
        return walk_list::<T, L>(cx, kp, dst as *mut u8, lane as *const u8).0;
    }
    let open = *kp as usize;
    if unlikely(cx.byte(open) != b'[') {
        return cx.fail(ErrorKind::BadValue, open);
    }
    if cx.byte(*kp.add(1) as usize) == b']' && cx.blank(kp) {
        return cx.close(kp.add(1));
    }
    if WIDE && T::NUMBERS != 0 && cx.notes.is_null() {
        let kp = match T::NUMBERS {
            1 => number_lists::<T, L, 1>(cx, kp, dst),
            2 => number_lists::<T, L, 2>(cx, kp, dst),
            3 => number_lists::<T, L, 3>(cx, kp, dst),
            _ => number_lists::<T, L, 4>(cx, kp, dst),
        };
        if likely(!kp.is_null()) {
            return kp;
        }
    }
    if unlikely(!cx.push_depth()) {
        return cx.fail(ErrorKind::TooDeep, open);
    }
    let hint = info.hint.get() as usize;
    let (mut p, mut cap) = L::make(cx, hint.clamp(1, 4096));
    if unlikely(p.is_null()) {
        return cx.fail(ErrorKind::NotBorrowed, open);
    }
    // Elements read, and those that have been made. The list is in `dst` from the start: queued scalars
    // point into it, so it must stay reachable (and alive) if something fails.
    let (mut n, mut made) = (0, 0);
    // A few at a time, so that a whole run of structs can be read in one go.
    let run = T::OBJECT && size_of::<T>() != 0 && hint >= RUN;
    loop {
        if n == made {
            if n == cap {
                // Growing moves the elements, so settle what points at them first.
                if !cx.settle() {
                    return FAIL;
                }
                (p, cap) = L::grow(cx, dst, p, n, 2 * cap);
                if unlikely(p.is_null()) {
                    return cx.fail(ErrorKind::NotBorrowed, open);
                }
            }
            made = if run { (n + 1 + 1024 / size_of::<T>().max(1)).min(cap) } else { n + 1 };
            for i in n..made {
                p.add(i).write(T::empty());
            }
            L::put(dst, p, made, cap);
        }
        let e = p.add(n) as *mut u8;
        kp = if T::OBJECT && likely(cx.blank(kp)) {
            let last = p.add(made - 1) as *mut u8;
            let (kp, at) = any_objects(cx, kp.add(1), e, last, size_of::<T>(), info.inner_object.get(), info.inner_wide.get());
            if size_of::<T>() != 0 {
                n = (at as *mut T).offset_from(p) as usize;
            }
            kp
        } else {
            cx.nested(kp, e, elem)
        };
        if unlikely(kp.is_null()) || !cx.make_room(kp) {
            return FAIL;
        }
        n += 1;
        let at = *kp as usize;
        let ch = cx.byte(at);
        if ch != b',' {
            if likely(ch == b']') {
                break;
            }
            return cx.fail(ErrorKind::Syntax, at);
        }
    }
    cx.pop_depth();
    L::shorten(dst, n);
    // Room for too many costs less than running out of it, unless it is a lot.
    let less = if hint * size_of::<T>() > 4096 { hint.div_ceil(8) } else { hint / 8 };
    info.hint.set(n.max(hint - less).min(u32::MAX as usize) as u32);
    cx.close(kp)
}

/// Reads a list of lists of `N` numbers, such as those in GeoJSON, if there is nothing else in it. Null if that isn't
/// so, and then nothing has happened.
#[inline(always)]
unsafe fn number_lists<'de, T: FromJson<'de>, L: List<T>, const N: usize>(cx: &Cx<'de>, kp: *const u32, dst: *mut L) -> *const u32 {
    let n = many::count_pairs::<N>(cx, kp);
    if n == 0 {
        return FAIL;
    }
    let (out, cap) = L::make(cx, n);
    if unlikely(out.is_null()) {
        return FAIL;
    }
    // (All of them have a value, even if it is the wrong one.)
    for i in 0..n {
        out.add(i).write(T::empty());
    }
    let fine = many::pairs::<N>(cx, kp, out as *mut f64, n);
    L::put(dst, out, n, cap);
    if unlikely(!fine) {
        // Once more, to find out what is wrong.
        ptr::drop_in_place(dst);
        dst.write(L::new());
        cx.err.set(None);
        return FAIL;
    }
    kp.add(n * (N + 2) + 1)
}

/// Length from which on it pays to read a list of structs in one go.
const RUN: usize = 4;

/// Number of elements in the list of scalars that opens at `kp`, or 0 if it
/// contains anything else.
#[inline(always)]
unsafe fn list_len(cx: &Cx, kp: *const u32) -> usize {
    // One entry per element: a comma, or the closing bracket for the last.
    let mut n = 1;
    #[cfg(all(target_arch = "x86_64", target_feature = "avx512bw", target_feature = "avx512vl"))]
    if WIDE {
        use core::arch::x86_64::*;
        let k = cx.kinds.offset(kp.offset_from(cx.idx)).add(1);
        let other = _mm256_cmpneq_epi8_mask(_mm256_loadu_si256(k as *const _), _mm256_set1_epi8(b',' as i8));
        n += other.trailing_zeros() as usize;
    }
    loop {
        match cx.byte(*kp.add(n) as usize) {
            b']' => return n,
            b',' => n += 1,
            _ => return 0,
        }
    }
}

/// Queues the `n` list elements after entry `kp`, which go to `out`. Writes a
/// multiple of eight, so that short lists of different lengths take the same path;
/// the surplus is overwritten later.
#[inline(always)]
unsafe fn queue_list<T>(cx: &Cx, lane: u8, kp: *const u32, out: *mut T, n: usize) {
    let at = cx.cursor();
    cx.queued.set(at + n);
    let lanes = ptr::addr_of_mut!((*cx.queue).lanes).cast::<u8>().add(at);
    let spans = ptr::addr_of_mut!((*cx.queue).spans).cast::<u64>().add(at);
    let dsts = ptr::addr_of_mut!((*cx.queue).dsts).cast::<*mut T>().add(at);
    let before = ptr::addr_of_mut!((*cx.queue).before).cast::<u16>();
    let mut i = 0;
    loop {
        (lanes.add(i) as *mut [u8; 8]).write([lane; 8]);
        if !WIDE {
            // All but the first come after one another.
            for j in at + i..at + i + 8 {
                before.add(j).write(j.wrapping_sub(1) as u16);
            }
        }
        #[cfg(all(target_arch = "x86_64", target_feature = "avx512f", target_feature = "avx512vl"))]
        {
            use core::arch::x86_64::*;
            // Every entry is the end of one and the beginning of the next.
            let k = _mm512_permutexvar_epi32(
                _mm512_setr_epi32(0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8),
                _mm512_loadu_si512(kp.add(i) as *const _),
            );
            _mm512_storeu_si512(spans.add(i) as *mut _, k);
            let w = size_of::<T>() as i64;
            let steps = _mm512_setr_epi64(0, w, 2 * w, 3 * w, 4 * w, 5 * w, 6 * w, 7 * w);
            _mm512_storeu_si512(dsts.add(i) as *mut _, _mm512_add_epi64(_mm512_set1_epi64(out.wrapping_add(i) as i64), steps));
        }
        #[cfg(not(all(target_arch = "x86_64", target_feature = "avx512f", target_feature = "avx512vl")))]
        for j in i..i + 8 {
            spans.add(j).write(span(kp.add(j)));
            dsts.add(j).write(out.wrapping_add(j));
        }
        i += 8;
        if likely(i >= n) {
            break;
        }
    }
    if !WIDE {
        let last = Queue::last(cx.queue, lane);
        before.add(at).write(*last);
        *last = (at + n - 1) as u16;
    }
}

/// Reads a list of scalars into the `Vec<T>` at `dst`. `lane` is that of `T`, or
/// [`LANES`] if it has none.
#[inline(never)]
unsafe fn walk_list<'de, T: FromJson<'de>, L: List<T>>(cx: &Cx<'de>, kp: *const u32, dst: *mut u8, lane: *const u8) -> Next {
    let (dst, lane) = (dst as *mut L, lane_of(lane as usize));
    let done = |kp: *const u32| (kp, ptr::null_mut());
    let open = *kp as usize;
    if unlikely(cx.byte(open) != b'[') {
        return done(cx.fail(ErrorKind::BadValue, open));
    }
    // (In this order, as many lists have one element, and then a closing bracket is next as well.)
    if unlikely(cx.blank(kp)) && cx.byte(*kp.add(1) as usize) == b']' {
        return done(cx.close(kp.add(1)));
    }
    let n = list_len(cx, kp);
    if unlikely(n == 0) {
        return done(cx.fail(ErrorKind::BadValue, open));
    }
    if unlikely(n > LIST || lane == LANES) {
        return done(long_list(cx, kp, dst, n));
    }
    let (out, cap) = L::make(cx, n);
    if unlikely(out.is_null()) {
        return done(cx.fail(ErrorKind::NotBorrowed, open));
    }
    queue_list(cx, lane as u8, kp, out, n);
    // The elements are queued, so they count as initialized.
    L::put(dst, out, n, cap);
    done(cx.close(kp.add(n)))
}

/// Converts a long list on the spot.
#[inline(never)]
unsafe fn long_list<'de, T: FromJson<'de>, L: List<T>>(cx: &Cx<'de>, kp: *const u32, dst: *mut L, n: usize) -> *const u32 {
    let (out, cap) = L::make(cx, n);
    if unlikely(out.is_null()) {
        return cx.fail(ErrorKind::NotBorrowed, *kp as usize);
    }
    if WIDE && many::reads::<T>(cx) {
        let i = many::list::<T>(cx, kp, out, n);
        L::put(dst, out, i, cap);
        return if likely(i == n) { cx.close(kp.add(n)) } else { cx.fail(ErrorKind::BadValue, cx.start(kp.add(i))) };
    }
    let mut tok = Token::new(cx, 0, 0);
    for i in 0..n {
        tok.start = cx.start(kp.add(i));
        tok.end = *kp.add(i + 1) as usize;
        match T::scalar(&mut tok) {
            Some(x) => out.add(i).write(x),
            None => {
                L::put(dst, out, i, cap);
                return cx.fail(ErrorKind::BadValue, tok.start);
            }
        }
    }
    cx.count(tok.strings);
    L::put(dst, out, n, cap);
    cx.close(kp.add(n))
}

/// Fixed-length arrays, like serde's tuples.
macro_rules! tuple {
    ($n:literal; $($i:tt $t:ident)*) => {
        unsafe impl<'de, $($t: FromJson<'de>),*> FromJson<'de> for ($($t,)*) {
            const SCALAR: bool = false;
            const OWNS: bool = false $(|| $t::OWNS)*;
            const NUMBERS: usize = {
                let mut all = true;
                $(all &= $t::DOUBLE && mem::offset_of!(Self, $i) == 8 * $i;)*
                if all && size_of::<Self>() == 8 * $n { $n } else { 0 }
            };
            #[inline(always)]
            fn empty() -> Self { ($($t::empty(),)*) }
            fn build(b: &mut Builder<'_>) { $(b.child::<$t>();)* }
            #[inline]
            unsafe fn walk(cx: &Cx<'de>, mut kp: *const u32, dst: *mut Self, info: &Info) -> *const u32 {
                let kids = &*info.kids.get();
                if unlikely(cx.byte(*kp as usize) != b'[') { return cx.fail(ErrorKind::BadValue, *kp as usize); }
                if !cx.make_room(kp) { return FAIL; }
                $(
                    let want = if $i + 1 == $n { b']' } else { b',' };
                    let slot = ptr::addr_of_mut!((*dst).$i);
                    if $t::SCALAR {
                        if !cx.push::<$t>((*kids[$i]).lane.get(), slot, kp) { return FAIL; }
                        kp = kp.add(1);
                    } else {
                        kp = cx.nested(kp, slot as *mut u8, kids[$i]);
                        if unlikely(kp.is_null()) || !cx.make_room(kp) { return FAIL; }
                    }
                    if unlikely(cx.byte(*kp as usize) != want) { return cx.fail(ErrorKind::BadValue, *kp as usize); }
                )*
                cx.close(kp)
            }
        }
    };
}
tuple!(1; 0 A);
tuple!(2; 0 A 1 B);
tuple!(3; 0 A 1 B 2 C);
tuple!(4; 0 A 1 B 2 C 3 D);

// ----------------------------------------------------------------- wrappers ---

unsafe impl<'de, T: FromJson<'de>> FromJson<'de> for Option<T> {
    const SCALAR: bool = T::SCALAR;
    const OPTIONAL: bool = true;
    const NULLABLE: bool = T::SCALAR;
    const UINT: Option<u64> = T::UINT;
    #[inline(always)]
    fn from_uint(v: u64) -> Self {
        Some(T::from_uint(v))
    }
    const BORROWS: bool = T::BORROWS;
    #[inline(always)]
    unsafe fn borrowed(p: *const u8, n: usize) -> Self {
        Some(T::borrowed(p, n))
    }
    const FLOAT: bool = T::FLOAT;
    #[inline(always)]
    fn from_float(v: f64) -> Self {
        Some(T::from_float(v))
    }
    const BOOL: bool = T::BOOL;
    #[inline(always)]
    fn from_bool(v: bool) -> Self {
        Some(T::from_bool(v))
    }
    #[inline(always)]
    fn empty() -> Self {
        None
    }
    fn build(b: &mut Builder<'_>) {
        b.nullable();
        b.child::<T>();
    }
    #[inline(always)]
    fn scalar(t: &mut Token<'_, 'de>) -> Option<Self> {
        if T::NULLABLE && t.is_null() {
            return Some(None);
        }
        match T::scalar(t) {
            Some(v) => Some(Some(v)),
            None => {
                cold();
                if t.is_null() {
                    Some(None)
                } else {
                    None
                }
            }
        }
    }
    fn nest(reg: &mut Registry) -> Option<(*const Info, ReadFn<'static>)> {
        unsafe fn enter<'de, T: FromJson<'de>>(_: &Cx<'static>, kp: *const u32, dst: *mut u8, _: *const u8) -> Next {
            let dst = dst as *mut Option<T>;
            dst.write(Some(T::empty()));
            match &mut *dst {
                Some(v) => (kp, v as *mut T as *mut u8),
                None => std::hint::unreachable_unchecked(),
            }
        }
        T::OBJECT.then(|| (reg.info::<T>(), enter::<T> as ReadFn<'static>))
    }
    fn group(reg: &mut Registry) -> Option<Group> {
        unsafe fn some<'de, T: FromJson<'de>>(to: *mut u8) {
            (to as *mut Option<T>).write(Some(T::empty()));
        }
        unsafe fn none<T>(to: *mut u8) {
            (to as *mut Option<T>).write(None);
        }
        T::OBJECT.then(|| {
            let it = Some(T::empty());
            let offset = it.as_ref().map_or(0, |v| v as *const T as usize - &it as *const Self as usize);
            Group {
                inner: reg.info::<T>(),
                list: None,
                optional: Some(Optional { some: some::<T>, none: none::<T>, size: size_of::<Self>(), offset }),
            }
        })
    }
    #[inline]
    unsafe fn walk(cx: &Cx<'de>, kp: *const u32, dst: *mut Self, info: &Info) -> *const u32 {
        // Filled in inside the `Some`, so big structs are never copied.
        dst.write(Some(T::empty()));
        match &mut *dst {
            Some(v) => T::walk(cx, kp, v, &*info.inner.get()),
            None => std::hint::unreachable_unchecked(),
        }
    }
}

unsafe impl<'de, T: FromJson<'de>> FromJson<'de> for Box<T> {
    const SCALAR: bool = false;
    const OWNS: bool = true;
    const OPTIONAL: bool = T::OPTIONAL;
    /// Allocates; `walk` fills the allocation in.
    fn empty() -> Self {
        Box::new(T::empty())
    }
    fn build(b: &mut Builder<'_>) {
        assert!(!T::SCALAR, "boxed scalars aren't supported");
        b.child::<T>();
    }
    #[inline(never)]
    unsafe fn walk(cx: &Cx<'de>, kp: *const u32, dst: *mut Self, info: &Info) -> *const u32 {
        if !cx.push_depth() {
            return cx.fail(ErrorKind::TooDeep, *kp as usize);
        }
        let kp = T::walk(cx, kp, &mut **dst, &*info.inner.get());
        cx.pop_depth();
        kp
    }
}

// --------------------------------------------------------------------- maps ---

/// Map keys: strings, or anything parsed from one.
pub trait FromKey<'de>: Sized {
    fn from_key(k: Cow<'de, str>) -> Option<Self>;
}
impl<'de> FromKey<'de> for String {
    #[inline(always)]
    fn from_key(k: Cow<'de, str>) -> Option<Self> {
        Some(k.into_owned())
    }
}
impl<'de: 'a, 'a> FromKey<'de> for &'a str {
    /// Fails if the key contained escapes, like serde.
    #[inline(always)]
    fn from_key(k: Cow<'de, str>) -> Option<Self> {
        match k {
            Cow::Borrowed(s) => Some(s),
            Cow::Owned(_) => None,
        }
    }
}
impl<'de: 'a, 'a> FromKey<'de> for Cow<'a, str> {
    #[inline(always)]
    fn from_key(k: Cow<'de, str>) -> Option<Self> {
        Some(k)
    }
}

/// Reads an object into a list of pairs, in order.
unsafe fn walk_pairs<'de, K: FromKey<'de>, V: FromJson<'de>>(
    cx: &Cx<'de>,
    mut kp: *const u32,
    out: &mut Vec<(K, V)>,
    info: &Info,
) -> *const u32 {
    let elem: *const Info = info.inner.get();
    let open = *kp as usize;
    if unlikely(cx.byte(open) != b'{') {
        return cx.fail(ErrorKind::BadValue, open);
    }
    if cx.byte(*kp.add(1) as usize) == b'}' && cx.blank(kp) {
        return cx.close(kp.add(1));
    }
    if unlikely(!cx.push_depth()) {
        return cx.fail(ErrorKind::TooDeep, open);
    }
    let mut strings = 0;
    loop {
        let start = cx.start(kp);
        let key = if cx.byte(*kp.add(1) as usize) == b':' { cx.token(kp).str() } else { None };
        let Some(key) = key else { return cx.fail(ErrorKind::Syntax, start) };
        let Some(key) = K::from_key(key) else { return cx.fail(ErrorKind::BadValue, start) };
        kp = kp.add(1);
        if V::SCALAR {
            let mut tok = cx.token(kp);
            match V::scalar(&mut tok) {
                Some(x) => out.push((key, x)),
                None => return cx.fail(ErrorKind::BadValue, tok.start),
            }
            strings += tok.strings;
            kp = kp.add(1);
        } else {
            if out.len() == out.capacity() {
                if !cx.settle() {
                    return FAIL;
                }
                out.reserve(out.len().max(4));
            }
            out.push((key, V::empty()));
            let slot: *mut V = &mut out.last_mut().unwrap_unchecked().1;
            kp = cx.nested(kp, slot as *mut u8, elem);
            if unlikely(kp.is_null()) || !cx.make_room(kp) {
                return FAIL;
            }
        }
        let at = *kp as usize;
        match cx.byte(at) {
            b',' => {}
            b'}' => break,
            _ => return cx.fail(ErrorKind::Syntax, at),
        }
    }
    cx.pop_depth();
    cx.count(out.len() + strings);
    cx.close(kp)
}

macro_rules! map {
    ($t:ty, $($g:tt)*) => {
        unsafe impl<'de, $($g)*, V: FromJson<'de>> FromJson<'de> for $t {
            const SCALAR: bool = false;
            #[inline(always)]
            fn empty() -> Self { Self::default() }
            fn build(b: &mut Builder<'_>) { b.child::<V>(); }
            unsafe fn walk(cx: &Cx<'de>, kp: *const u32, dst: *mut Self, info: &Info) -> *const u32 {
                // Collected first: queued scalars need an address that stays put.
                let mut pairs: Vec<(K, V)> = Vec::new();
                // Dropped before `pairs` is.
                let guard = Abandon(cx);
                let kp = walk_pairs(cx, kp, &mut pairs, info);
                if kp.is_null() || (!V::SCALAR && !cx.settle()) {
                    return FAIL;
                }
                mem::forget(guard);
                (*dst).extend(pairs);
                kp
            }
        }
    };
}
map!(std::collections::BTreeMap<K, V>, K: FromKey<'de> + Ord);
map!(std::collections::HashMap<K, V, S>, K: FromKey<'de> + Eq + std::hash::Hash, S: std::hash::BuildHasher + Default);

// ------------------------------------------------------------------ scalars ---

macro_rules! scalar {
    ($t:ty, $empty:expr, |$tok:ident| $read:expr $(, $more:item)*) => {
        unsafe impl<'de> FromJson<'de> for $t {
            const SCALAR: bool = true;
            #[inline(always)]
            fn empty() -> Self {
                $empty
            }
            #[inline(always)]
            fn scalar($tok: &mut Token<'_, 'de>) -> Option<Self> {
                $read
            }
            $($more)*
        }
    };
}
macro_rules! int {
    ($($t:ty: $signed:literal)*) => {$(
        scalar!($t, 0, |t| {
            let neg = $signed && t.at(t.start) == b'-';
            let v = t.uint::<{ size_of::<$t>() > 2 }>(neg as usize)?;
            if likely(v <= <$t>::MAX as u64 + neg as u64) { Some((if neg { v.wrapping_neg() } else { v }) as $t) } else { None }
        }, const UINT: Option<u64> = Some(<$t>::MAX as u64);, #[inline(always)] fn from_uint(v: u64) -> Self { v as $t });
    )*};
}
int!(u8: false u16: false u32: false u64: false usize: false);
int!(i8: true i16: true i32: true i64: true isize: true);
scalar!(
    f64,
    0.0,
    |t| t.float(),
    const FLOAT: bool = true;,
    const DOUBLE: bool = true;,
    #[inline(always)]
    fn from_float(v: f64) -> Self {
        v
    }
);
scalar!(f32, 0.0, |t| t.float32());
scalar!(
    bool,
    false,
    |t| t.boolean(),
    const BOOL: bool = true;,
    #[inline(always)]
    fn from_bool(v: bool) -> Self {
        v
    }
);
/// Accepts only `null`, like serde.
unsafe impl<'de> FromJson<'de> for () {
    const SCALAR: bool = true;
    const NULLABLE: bool = true;
    #[inline(always)]
    fn empty() -> Self {}
    #[inline(always)]
    fn scalar(t: &mut Token<'_, 'de>) -> Option<Self> {
        if t.is_null() {
            Some(())
        } else {
            None
        }
    }
}
scalar!(String, String::new(), |t| t.text().map(Cow::into_owned));

impl Token<'_, '_> {
    #[inline(always)]
    fn float32(&self) -> Option<f32> {
        // Going through f64 would round twice.
        self.float()?;
        let s = unsafe { slice(self.buf.add(self.start), self.len()) };
        unsafe { std::str::from_utf8_unchecked(s) }.parse().ok()
    }
}

unsafe impl<'de: 'a, 'a> FromJson<'de> for &'a str {
    const SCALAR: bool = true;
    const BORROWS: bool = true;
    #[inline(always)]
    unsafe fn borrowed(p: *const u8, n: usize) -> Self {
        std::str::from_utf8_unchecked(slice(p, n))
    }
    #[inline(always)]
    fn empty() -> Self {
        ""
    }
    /// Fails if the string contains escapes, like serde, unless the parser was
    /// asked to keep decoded strings (see [`Parser::parse_borrowed`]).
    #[inline(always)]
    fn scalar(t: &mut Token<'_, 'de>) -> Option<Self> {
        match t.str() {
            Some(Cow::Borrowed(s)) => Some(s),
            _ => None,
        }
    }
}
unsafe impl<'de: 'a, 'a> FromJson<'de> for Cow<'a, str> {
    const SCALAR: bool = true;
    #[inline(always)]
    fn empty() -> Self {
        Cow::Borrowed("")
    }
    #[inline(always)]
    fn scalar(t: &mut Token<'_, 'de>) -> Option<Self> {
        t.str()
    }
}

impl Info {
    /// Takes note of whether it was right for most keys of a message that they come in the usual order.
    #[inline(always)]
    fn keep_order(&self, cx: &Cx) {
        // (There are a bit more than two entries for each.)
        let way = if cx.missed.get() * 12 <= cx.entries { 1 } else { -1 };
        self.in_order.set((self.in_order.get() + way).min(TRIES));
    }
}

// ------------------------------------------------------------------- parser ---

/// Memory that is handed out piece by piece, and all taken back at once.
#[derive(Default)]
pub(crate) struct Room {
    pub(crate) next: usize,
    pub(crate) end: usize,
    /// What it consists of. The last one is in use, the others are full. (Each begins with a line, as `same.rs` takes the lines
    /// that are in use for its own.)
    chunks: Vec<Vec<mem::MaybeUninit<Line>>>,
}
impl Room {
    #[inline(always)]
    fn clear(&mut self) {
        if unlikely(self.chunks.len() > 1) {
            // One that is large enough for everything.
            let n = self.chunks.iter().map(Vec::capacity).sum();
            self.chunks.clear();
            self.add(n);
        }
        // (Not 0, so that even a value without a size gets an address.)
        self.next = self.chunks.first().map_or(64, |c| c.as_ptr() as usize);
    }
    /// Which part of it is in use, if that is in one piece.
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    pub(crate) fn used(&self) -> Option<(usize, usize)> {
        match &self.chunks[..] {
            [] => Some((0, 0)),
            [c] => Some((c.as_ptr() as usize, self.next)),
            _ => None,
        }
    }
    /// Memory for `bytes` of them that begins with a line. Nothing else is in use.
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    #[inline(always)]
    pub(crate) fn block(&mut self, bytes: usize) -> usize {
        loop {
            let at = (self.next + 63) & !63;
            if likely(at + bytes <= self.end) {
                self.next = at + bytes;
                return at;
            }
            self.more(bytes + 64);
        }
    }
    fn add(&mut self, lines: usize) {
        let c = Vec::with_capacity(lines);
        self.next = c.as_ptr() as usize;
        self.end = self.next + size_of::<Line>() * c.capacity();
        self.chunks.push(c);
    }
    /// Memory for `n` values.
    #[inline(always)]
    fn take<T>(&mut self, n: usize) -> *mut T {
        loop {
            let at = (self.next + align_of::<T>() - 1) & !(align_of::<T>() - 1);
            let end = at.saturating_add(n.saturating_mul(size_of::<T>()));
            if likely(end <= self.end) {
                self.next = end;
                return at as *mut T;
            }
            self.more(n * size_of::<T>() + align_of::<T>());
        }
    }
    #[cold]
    #[inline(never)]
    fn more(&mut self, bytes: usize) {
        let last = self.chunks.last().map_or(64, Vec::capacity);
        self.add((2 * last).max(bytes / size_of::<Line>() + 1));
    }
}

/// All that is needed to read tiny messages. Little of it depends on the message.
#[repr(C, align(64))]
struct Little {
    text: [u8; FRONT + tiny::LONGEST + PAD],
    cx: Cx<'static>,
    last: tiny::Last,
}
impl Little {
    #[cold]
    fn new() -> Box<Little> {
        let mut t = Box::new(Little { text: [0; FRONT + tiny::LONGEST + PAD], cx: Cx::new(ptr::null()), last: tiny::Last::new() });
        t.cx.buf = unsafe { t.text.as_ptr().add(FRONT) };
        t
    }
}

/// Reusable parser: buffers and type tables.
///
/// Creating one is cheap, but the tables are built the first time a type is
/// parsed, so keep one per thread rather than one per message.
pub struct Parser {
    buf: Vec<u8>,
    idx: Vec<u32>,
    kinds: Vec<u8>,
    tiny: Option<Box<Little>>,
    links: arch::flow::Links,
    /// Messages for which nothing is expected of the scan for simple ones, as there was something in one of the last that isn't in
    /// those: whitespace, a backslash or something else than ASCII.
    unusual: u8,
    notes: Notes,
    check_unknown: bool,
    escapes: Vec<u64>,
    moved: Vec<scan::Moved>,
    arena: Vec<u8>,
    queue: Box<mem::MaybeUninit<Queue>>,
    room: Room,
    ahead: Ahead,
    reg: Registry,
    /// See [`only`](Self::only).
    only: u8,
}

// Safety: the pointers in it are to its own memory, or left over from earlier parses.
unsafe impl Send for Parser {}
unsafe impl Sync for Parser {}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

/// Makes sure nothing is left in the queue, whether because of an error or a
/// panic, so that the value being filled in is safe to drop.
struct Abandon<'c, 'de>(&'c Cx<'de>);
impl Drop for Abandon<'_, '_> {
    fn drop(&mut self) {
        unsafe { self.0.abandon() }
    }
}

/// What [`Parser::read`] has to know about what a value is returned in: its size, and how to make an empty one. Both return where the
/// value in it is. The second one drops what was there before.
struct Made {
    size: usize,
    make: unsafe fn(*mut u8) -> *mut u8,
    reset: unsafe fn(*mut u8) -> *mut u8,
}
/// What a value is returned in.
trait Holds<T> {
    /// The number of [`Info::wholes`].
    const WHICH: usize;
    fn hold(v: T) -> Self;
    /// The value in it. There has to be one.
    fn held(&mut self) -> &mut T;
}
impl<T> Holds<T> for Result<T, Error> {
    const WHICH: usize = 0;
    #[inline(always)]
    fn hold(v: T) -> Self {
        Ok(v)
    }
    #[inline(always)]
    fn held(&mut self) -> &mut T {
        let Ok(v) = self else { unreachable!() };
        v
    }
}
impl<T> Holds<T> for Option<T> {
    const WHICH: usize = 1;
    #[inline(always)]
    fn hold(v: T) -> Self {
        Some(v)
    }
    #[inline(always)]
    fn held(&mut self) -> &mut T {
        let Some(v) = self else { unreachable!() };
        v
    }
}

/// What `Parser::fill` should read.
#[derive(Clone, Copy)]
enum Target {
    Nothing,
    Scalar(WalkFn),
    Nested(*const Info),
}

impl Parser {
    pub fn new() -> Self {
        Parser {
            buf: Vec::new(),
            idx: Vec::new(),
            kinds: Vec::new(),
            tiny: None,
            links: arch::flow::Links::new(),
            unusual: 0,
            notes: Notes::default(),
            check_unknown: true,
            escapes: Vec::new(),
            moved: Vec::new(),
            arena: Vec::new(),
            queue: Queue::new(),
            room: Room::default(),
            ahead: Ahead::new(),
            reg: Registry::new(),
            only: 0,
        }
    }

    /// Sets whether the values of keys that a struct has no field for are checked, which is the
    /// default.
    ///
    /// Without that they are only skipped, which is faster, but mistakes in them can go unnoticed.
    pub fn check_unknown(&mut self, yes: bool) -> &mut Self {
        self.check_unknown = yes;
        self
    }

    /// For tests, which can't wait until one of the ways to read a message takes less time than the others: a new parser
    /// takes the same one for all that can be read like that.
    ///
    /// 0 is what it does otherwise, 1 is the usual way, 2 the same after a quicker scan, 3 is that of `flow.rs`, 4 that of
    /// `same.rs`, or 3 if there was none with the same structure yet, and 5 the same with 2.
    #[doc(hidden)]
    pub fn only(&mut self, way: u8) -> &mut Self {
        self.only = way;
        if way != 0 {
            self.reg.no_tiny = true;
            self.ahead.never();
        }
        self
    }

    /// Checks that `input` is valid JSON.
    pub fn validate(&mut self, input: &[u8]) -> Result<(), Error> {
        match unsafe { self.fill(input, ptr::null_mut(), Target::Nothing, false, ptr::null()) } {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Parses one JSON document.
    ///
    /// Strings are borrowed from `input` where the type allows it. Those with
    /// escapes can't be, so `Cow` fields allocate for them and `&str` fields
    /// report an error; see [`parse_borrowed`](Self::parse_borrowed).
    #[inline]
    pub fn parse<'de, T: FromJson<'de>>(&mut self, input: &'de [u8]) -> Result<T, Error> {
        self.by_value(input, false)
    }

    /// Like [`parse`](Self::parse), but strings and lists can also be borrowed from memory
    /// that belongs to the parser.
    ///
    /// This way `&str` fields accept any string and `Cow` fields never allocate. It is
    /// also faster if there is whitespace. And a list can be a `&[T]` instead of a `Vec<T>`,
    /// if `T` is `Copy`, so that nothing at all has to be allocated or freed. But the parser
    /// can't be used again until the result is gone.
    ///
    /// ```
    /// # use lanejson::{FromJson, Parser};
    /// #[derive(FromJson, Clone, Copy)]
    /// struct Imp<'a> {
    ///     id: &'a str,
    ///     #[serde(default)]
    ///     api: &'a [u8],
    /// }
    ///
    /// let mut parser = Parser::new();
    /// let imps: &[Imp] = parser.parse_borrowed(br#"[{"id": "1", "api": [3, 5]}, {"id": "\u0032"}]"#)?;
    /// assert_eq!((imps[0].api, imps[1].id), (&[3, 5][..], "2"));
    /// # Ok::<(), lanejson::Error>(())
    /// ```
    #[inline]
    pub fn parse_borrowed<'de, T: FromJson<'de>>(&'de mut self, input: &'de [u8]) -> Result<T, Error> {
        self.by_value(input, true)
    }

    /// Like [`parse`](Self::parse), but the value is made in a place that the caller
    /// provides, instead of being copied there.
    ///
    /// Worth it for small messages and big structs. What was in `out` before is
    /// dropped, and it is `None` after an error.
    #[inline]
    pub fn parse_into<'o, 'de, T: FromJson<'de>>(&mut self, input: &'de [u8], out: &'o mut Option<T>) -> Result<&'o mut T, Error> {
        self.in_place(input, out, false)
    }

    /// [`parse_borrowed`](Self::parse_borrowed) and [`parse_into`](Self::parse_into)
    /// in one.
    #[inline]
    pub fn parse_borrowed_into<'o, 'de, T: FromJson<'de>>(
        &'de mut self,
        input: &'de [u8],
        out: &'o mut Option<T>,
    ) -> Result<&'o mut T, Error> {
        self.in_place(input, out, true)
    }

    // The two that follow are not inlined because a value returned by an ordinary
    // call is written to where the caller wants it, but inlined it is copied.

    #[inline(never)]
    fn by_value<'de, T: FromJson<'de>>(&mut self, input: &'de [u8], keep: bool) -> Result<T, Error> {
        let mut out = Err(Error { kind: ErrorKind::Syntax, offset: 0 });
        if let Some(e) = self.run::<T, _>(input, &mut out, keep) {
            out = Err(e);
        }
        out
    }
    #[inline(never)]
    fn in_place<'o, 'de, T: FromJson<'de>>(&mut self, input: &'de [u8], out: &'o mut Option<T>, keep: bool) -> Result<&'o mut T, Error> {
        *out = None;
        if let Some(e) = self.run::<T, _>(input, out, keep) {
            *out = None;
            return Err(e);
        }
        // Safety: it was filled in just now.
        Ok(unsafe { out.as_mut().unwrap_unchecked() })
    }
    /// Unless there is an error `out` holds a value afterwards.
    #[inline(always)]
    fn run<'de, T: FromJson<'de>, H: Holds<T>>(&mut self, input: &'de [u8], out: &mut H, keep: bool) -> Option<Error> {
        let info = self.reg.info::<T>();
        if WIDE && T::OBJECT && input.len().wrapping_sub(1) < tiny::LONGEST && !self.reg.stale {
            // Safety: the tables don't change until there are other ones.
            unsafe {
                if let Some(tiny) = &*(*info).tiny.get() {
                    *out = H::hold(T::empty());
                    let strict = self.check_unknown || (*info).habits.get().check;
                    let Little { cx, last, .. } = &mut **self.tiny.get_or_insert_with(Little::new);
                    (cx.src, cx.strict) = (input.as_ptr(), strict);
                    match tiny::read(cx, tiny, self.reg.lanes.as_ptr(), input, out.held() as *mut T as *mut u8, last, !keep) {
                        Some(true) => return None,
                        // (Some of it may have been read.)
                        Some(false) => *out = H::hold(T::empty()),
                        None => {}
                    }
                }
            }
        }
        unsafe fn make<'de, T: FromJson<'de>, H: Holds<T>>(to: *mut u8) -> *mut u8 {
            let to = to as *mut H;
            to.write(H::hold(T::empty()));
            (*to).held() as *mut T as *mut u8
        }
        unsafe fn reset<'de, T: FromJson<'de>, H: Holds<T>>(to: *mut u8) -> *mut u8 {
            let to = &mut *(to as *mut H);
            *to = H::hold(T::empty());
            to.held() as *mut T as *mut u8
        }
        if T::SCALAR {
            *out = H::hold(T::empty());
            let f: ReadFn<'de> = walk_direct::<T>;
            // Safety: only the lifetime changes, and it is `'de` again when called. This is where a valid value is.
            return unsafe {
                self.fill(input, out.held() as *mut T as *mut u8, Target::Scalar(mem::transmute::<ReadFn<'de>, WalkFn>(f)), keep, info)
            };
        }
        // Safety: there is a valid value at `out` at any time, and descriptions of types live as long as the parser.
        unsafe {
            self.read(
                input,
                out as *mut H as *mut u8,
                info,
                H::WHICH,
                Made { size: size_of::<H>(), make: make::<T, H>, reset: reset::<T, H> },
                keep,
            )
        }
    }

    /// Reads a message in one of several ways. `out` is what the value is returned in, and `which` kind of that.
    #[inline(never)]
    unsafe fn read(&mut self, input: &[u8], out: *mut u8, info: *const Info, which: usize, made: Made, keep: bool) -> Option<Error> {
        let len = input.len();
        // (If most of what is needed isn't in the caches any more, that is only known in advance for the usual way, which also
        // needs less.)
        if !WIDE || self.ahead.idle() || unlikely(self.reg.stale) {
            return self.fill(input, (made.reset)(out), Target::Nested(info), keep, info);
        }
        let known = &*info;
        let Some(root) = self.reg.flow.root(known) else {
            return self.fill(input, (made.reset)(out), Target::Nested(info), keep, info);
        };
        let whole = &mut (*known.wholes.get())[which];
        if unlikely(whole.is_none()) {
            *whole = Some(Box::new(Whole::new(known, made.size, made.make)));
        }
        let whole: &Whole = whole.as_deref().unwrap_unchecked();
        let strict = self.check_unknown as usize;
        let choice = &mut (*whole.ways.get())[strict][(len > 1 << 11) as usize + (len > 1 << 15) as usize];
        // Short messages may have the same structure as one before.
        let mut same = len <= arch::same::LONGEST && (*whole.shapes[strict].get()).awake();
        let (mut flow, begin) = if same { (choice.second(), None) } else { choice.next() };
        if unlikely(self.only != 0) {
            flow = matches!(self.only, 3 | 4);
            same = len <= arch::same::LONGEST && matches!(self.only, 2 | 4 | 5);
            (*whole.shapes[strict].get()).always(if self.only == 2 { u8::MAX } else { 1 });
        }
        if same || flow {
            if likely(self.quick(input, out, known, root, whole, keep, flow, same)) {
                if let Some(begin) = begin {
                    choice.took(begin, len);
                }
                return None;
            }
            if !same {
                choice.failed();
            }
        }
        let e = self.fill(input, (made.reset)(out), Target::Nested(info), keep, info);
        if unlikely(begin.is_some()) && !flow && e.is_none() {
            choice.took(begin.unwrap_unchecked(), len);
        }
        e
    }

    /// Reads a message in the quickest way, unless something about it is unusual or wrong. If this returns false it has to be done
    /// in the usual way, and `out` holds something that has to be dropped. See `flow.rs` for how this is done, and `same.rs`.
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    unsafe fn quick(
        &mut self,
        input: &[u8],
        out: *mut u8,
        info: &Info,
        root: arch::flow::Root,
        whole: &Whole,
        keep: bool,
        flow: bool,
        same: bool,
    ) -> bool {
        let len = input.len();
        if unlikely(len >= (u32::MAX - 4096) as usize) {
            return false;
        }
        self.ahead.quickly(&mut self.reg);
        if unlikely(!self.has_room(len)) {
            self.grow(len);
        }
        self.room.clear();
        let mut to = self.scan_output(len);
        let mut scan =
            scan::ScanInfo { len, entries: 0, quotes: 0, any_backslash: false, odd_key: false, suspicious: false, spaced: false };
        if len <= arch::scan::BRIEF && self.unusual == 0 {
            scan.entries = arch::scan::brief(input.as_ptr(), len, &to);
        }
        if unlikely(scan.entries == 0) {
            if keep {
                // Strings will be borrowed from the copy, so where they came from doesn't matter.
                to.moved = ptr::null_mut();
            }
            if !self.look(input, &to, &mut scan) {
                return false;
            }
        }
        let mut arena = ptr::null_mut();
        if keep && unlikely(scan.any_backslash) {
            self.arena.clear();
            self.arena.reserve(len + STEP);
            arena = self.arena.as_mut_ptr();
        }
        let strict = self.check_unknown;
        let in_order = !flow && info.in_order.get() > 0;
        let cx = Cx {
            src: if scan.spaced && keep { to.text } else { input.as_ptr() },
            any_backslash: scan.any_backslash,
            short: len <= 4096,
            moved: if scan.spaced && !keep { Some(to.moved) } else { None },
            entries: scan.entries,
            arena: Cell::new(arena),
            arena_end: arena.wrapping_add(self.arena.capacity()),
            room: if keep { &mut self.room } else { ptr::null_mut() },
            reg: &mut self.reg,
            queue: self.queue.as_mut_ptr(),
            limit: Cell::new(to.idx.add(BATCH)),
            defer: WIDE && (!strict || scan.entries > skip::FEW),
            strict,
            skipped: Cell::new(self.notes.skipped()),
            objects: choose(strict, if in_order { IN_ORDER } else { SHORT }, info.habits.get().long_rows),
            by_start: true,
            in_order,
            escapes: to.escapes,
            kinds: to.kinds,
            idx: to.idx,
            ..Cx::new(to.text)
        };
        let guard = Abandon(&cx);
        self.links.learn = None;
        // (Not if what is borrowed is somewhere else than what is read.)
        if same && scan.entries < arch::same::MOST && cx.moved.is_none() {
            match arch::same::read(&cx, whole, out) {
                arch::same::Way::Done(fine) => {
                    mem::forget(guard);
                    return fine;
                }
                arch::same::Way::Usual(learn) => self.links.learn = learn,
            }
        }
        if flow || self.links.learn.is_some() {
            return match arch::flow::read(&cx, &mut self.links, root, whole, out) {
                Some(true) => {
                    mem::forget(guard);
                    !strict || self.notes.check(&cx, false, skip::JOINED)
                }
                Some(false) => false,
                None => {
                    mem::forget(guard);
                    false
                }
            };
        }
        arch::flow::copy(whole.start(), out, whole.size);
        // The first entry stands for what is before the document.
        let kp = cx.nested(cx.idx, out.add(whole.at), info);
        let all = strict && self.notes.all(&cx, false);
        cx.recheck.set(all);
        if unlikely(kp.is_null()) || !cx.settle() {
            return false;
        }
        mem::forget(guard);
        if in_order {
            info.keep_order(&cx);
        }
        ptr::eq(kp, cx.idx.add(cx.entries + 1)) && (!strict || self.notes.check(&cx, all, skip::JOINED))
    }
    /// Takes note of what was found in a message.
    #[inline(always)]
    fn expect(&mut self, info: &scan::ScanInfo) {
        let unusual = info.spaced | info.any_backslash | info.suspicious;
        self.unusual = if unusual { (self.unusual + 4).min(16) } else { self.unusual.saturating_sub(1) };
    }
    /// The scan for messages that are long or in which there is something unusual.
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    #[inline(never)]
    unsafe fn look(&mut self, input: &[u8], to: &scan::Output, info: &mut scan::ScanInfo) -> bool {
        match arch::scan::scan::<true>(input.as_ptr(), input.len(), *to) {
            Ok(i) => *info = i,
            Err(_) => return false,
        }
        self.expect(info);
        !info.odd_key && (!info.suspicious || simdutf8::basic::from_utf8(input).is_ok())
    }

    /// Reads `input` into `dst`, which holds a valid value before and after.
    #[inline(never)]
    unsafe fn fill(&mut self, input: &[u8], dst: *mut u8, target: Target, keep: bool, info: *const Info) -> Option<Error> {
        let len = input.len();
        if len >= (u32::MAX - 4096) as usize {
            return Some(Error { kind: ErrorKind::TooLong, offset: 0 });
        }
        if unlikely(!self.has_room(len)) {
            self.grow(len);
        }
        self.room.clear();
        let (mut fetch, notes) = self.ahead.begin(len, &mut self.reg);
        if unlikely(self.reg.stale) {
            fetch = &[];
            self.reg.lay_out();
            self.ahead.plan(&self.reg);
        }
        let mut strict = self.check_unknown || info.is_null();
        if !info.is_null() {
            strict |= (*info).habits.get().check;
        }
        let mut out = self.scan_output(len);
        out.fetch = fetch;
        if keep {
            // Strings will be borrowed from the copy, so where they came from doesn't matter.
            out.moved = ptr::null_mut();
        }
        let (buf, idx) = (out.text, out.idx);
        let scan = match if strict {
            arch::scan::scan::<false>(input.as_ptr(), len, out)
        } else {
            arch::scan::scan::<true>(input.as_ptr(), len, out)
        } {
            Ok(i) => i,
            Err((e, offset)) => {
                let kind = match e {
                    scan::ScanError::ControlCharacter => ErrorKind::ControlCharacter,
                    scan::ScanError::Stray => ErrorKind::Syntax,
                    scan::ScanError::Unterminated => ErrorKind::UnterminatedString,
                };
                return Some(Error { kind, offset });
            }
        };
        self.expect(&scan);
        if unlikely(scan.suspicious) {
            if let Err(e) = simdutf8::compat::from_utf8(input) {
                return Some(Error { kind: ErrorKind::Utf8, offset: e.valid_up_to() });
            }
        }
        let (mut in_order, mut long_rows) = (false, false);
        if !info.is_null() {
            in_order = (*info).in_order.get() > 0;
            long_rows = (*info).habits.get().long_rows;
        }
        let mut arena = ptr::null_mut();
        if keep && scan.any_backslash {
            self.arena.clear();
            self.arena.reserve(len + STEP);
            arena = self.arena.as_mut_ptr();
        }
        let cx = Cx {
            src: if scan.spaced && keep { buf } else { input.as_ptr() },
            any_backslash: scan.any_backslash,
            short: len <= 4096,
            // Strings can be borrowed from the copy if they can from the parser.
            moved: if scan.spaced && !keep { Some(out.moved) } else { None },
            entries: scan.entries,
            arena: Cell::new(arena),
            arena_end: arena.wrapping_add(self.arena.capacity()),
            room: if keep { &mut self.room } else { ptr::null_mut() },
            reg: &mut self.reg,
            queue: self.queue.as_mut_ptr(),
            limit: Cell::new(idx.add(BATCH)),
            defer: WIDE && (!strict || scan.entries > skip::FEW),
            strict,
            skipped: Cell::new(self.notes.skipped()),
            slowly: !notes.is_null() || scan.odd_key,
            objects: choose(strict, if in_order { IN_ORDER } else { SHORT + !self.reg.short as u8 }, long_rows),
            by_start: self.reg.short,
            in_order,
            message: self.ahead.message(),
            notes,
            escapes: out.escapes,
            kinds: out.kinds,
            idx,
            ..Cx::new(buf)
        };
        let guard = Abandon(&cx);
        let nothing = matches!(target, Target::Nothing);
        // The first entry stands for what is before the document.
        let kp = match target {
            Target::Nothing => cx.skip(idx),
            Target::Nested(info) => cx.nested(idx, dst, info),
            Target::Scalar(read) => read(cx.as_static(), idx, dst, ptr::null()).0,
        };
        let all = strict && self.notes.all(&cx, nothing);
        cx.recheck.set(all);
        let ok = !kp.is_null() && cx.settle();
        // Positions in the copy mean nothing to the caller.
        let fail = |e: Error| {
            let offset = if scan.spaced { scan::origin(input, e.offset) } else { e.offset };
            Some(Error { offset, ..e })
        };
        if unlikely(!ok) {
            return fail(cx.err.get().unwrap_or(Error { kind: ErrorKind::Syntax, offset: 0 }));
        }
        // The queue is empty now.
        mem::forget(guard);
        if unlikely(!notes.is_null()) && !info.is_null() {
            cx.habit(|h| h.bytes += len as u32);
            (*info).habits.set((*info).habits.get().add(cx.habits.get()));
        }
        if in_order {
            (*info).keep_order(&cx);
        }
        if unlikely(!ptr::eq(kp, idx.add(scan.entries + 1))) {
            return fail(Error { kind: ErrorKind::Trailing, offset: *kp as usize });
        }
        if !strict {
            return None;
        }
        if likely(self.notes.check(&cx, all, scan.quotes)) {
            if all {
                return None;
            }
        } else {
            // Once more, to find out what is wrong and where.
            cx.strings.set(0);
            if cx.skip_slowly(idx.add(1)).is_null() {
                return fail(cx.err.get().unwrap_or(Error { kind: ErrorKind::Syntax, offset: 0 }));
            }
        }
        // Every unescaped quote belongs to a key or to a string value. More than
        // that means some token had extra quotes inside it.
        if unlikely(scan.quotes != 2 * cx.strings.get()) {
            return Some(Error { kind: ErrorKind::Syntax, offset: len });
        }
        None
    }

    /// Whether the buffers are big enough for `len` bytes of input.
    #[inline(always)]
    fn has_room(&self, len: usize) -> bool {
        // `--cfg exact_buffers` is for finding overruns with a sanitizer.
        self.buf.capacity() >= FRONT + len + PAD + 64 && self.idx.capacity() >= scan::index_capacity(len) && !cfg!(exact_buffers)
    }
    #[inline(always)]
    fn scan_output(&mut self, len: usize) -> scan::Output {
        scan::Output {
            text: self.buf.as_mut_ptr().wrapping_add(FRONT),
            idx: self.idx.as_mut_ptr(),
            kinds: self.kinds.as_mut_ptr(),
            escapes: self.escapes.as_mut_ptr(),
            words: scan::escapes_capacity(len),
            moved: self.moved.as_mut_ptr(),
            fetch: &[],
        }
    }
    #[cold]
    fn grow(&mut self, len: usize) {
        let len = if cfg!(exact_buffers) { len } else { (FRONT + len + PAD + 64).next_power_of_two() - FRONT - PAD - 64 };
        // (With AVX-512 what comes after the text is written in whole blocks.)
        self.buf = Vec::with_capacity(FRONT + len + PAD + 64);
        // The first bytes may be read (and ignored) by key hashing.
        self.buf.extend_from_slice(&[0; FRONT]);
        self.idx = Vec::with_capacity(scan::index_capacity(len));
        self.moved = Vec::with_capacity(scan::Moved::capacity(len));
        self.escapes = Vec::with_capacity(scan::escapes_capacity(len));
        if scan::KINDS {
            self.kinds = Vec::with_capacity(scan::index_capacity(len));
            self.notes.grow(scan::index_capacity(len));
            self.links.grow(scan::index_capacity(len));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Escapes of all kinds, valid or not, at all distances from each other.
    #[test]
    fn unescaping() {
        let parts = [
            "\\\"",
            "\\\\",
            "\\/",
            "\\b",
            "\\f",
            "\\n",
            "\\r",
            "\\t",
            "\\u0041",
            "\\u00e9",
            "\\u20AC",
            "\\ud83d\\ude00",
            "a",
            "b",
            "uuuu",
            "é",
            "€",
            "😀",
            "0123456789",
            "a long piece of ordinary text without any escapes in it, longer than a block of 64 bytes",
        ];
        let bad = ["\\ud83d", "\\ude00", "\\u12g4", "\\u", "\\x", "\\â", "\\€", "\\U0041", "\\ud83d\\n", "\\ud83dude00", "\\ud83d\\u0041"];
        let mut seed = 1u64;
        let mut random = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) as usize % n
        };
        for round in 0..if cfg!(debug_assertions) { 20_000 } else { 200_000 } {
            let mut text = String::new();
            for _ in 0..random(40) {
                // Mostly short escapes, to have many of them in one block.
                text += parts[if random(3) == 0 { random(parts.len()) } else { random(8) }];
                if round % 4 == 0 && random(20) == 0 {
                    text += bad[random(bad.len())];
                }
            }
            let expected: Option<String> = serde_json::from_str(&format!("\"{text}\"")).ok();
            let mut padded = text.clone().into_bytes();
            padded.push(b'"');
            padded.resize(text.len() + PAD, b'\\');
            let mut out = vec![0; text.len() + STEP];
            unsafe {
                let len = unescape::<true>(padded.as_ptr(), text.len(), out.as_mut_ptr());
                assert_eq!(len.map(|n| &out[..n]), expected.as_ref().map(|s| s.as_bytes()), "{text}");
                // Grammar only: `IgnoredAny` doesn't look at what the digits mean either.
                let valid = serde_json::from_str::<serde::de::IgnoredAny>(&format!("\"{text}\"")).is_ok();
                assert_eq!(unescape::<false>(padded.as_ptr(), text.len(), ptr::null_mut()).is_some(), valid, "{text}");
            }
        }
    }
}
