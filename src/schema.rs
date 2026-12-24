//! Run-time descriptions of the target types, built once per type and parser.
//!
//! The walker is an interpreter over these tables rather than generated code
//! per struct. That keeps the hot loop small enough to stay in the micro-op
//! cache and gives the branch predictor a handful of branches to learn instead
//! of one per field.
//!
//! In a program that does other things in between, the tables have left the nearest caches
//! each time a message comes in. So what the loop needs is all in one piece of memory, apart from the
//! rest, and in the order in which it is needed. It can be fetched in one go while the message is
//! being scanned. See `ahead.rs`.

use crate::ahead::Uses;
use crate::arch::{self, many, tiny};
use crate::de::{Cx, FromJson, Next, ReadFn};
use crate::queue::{Tokens, LANES};
use std::any::TypeId;
use std::cell::{Cell, UnsafeCell};
use std::collections::HashMap;
use std::marker::PhantomData;
use std::mem;

pub(crate) const LIT: usize = 32;

/// The value goes into a conversion queue.
pub(crate) const K_SCALAR: u8 = 0;
/// The value is an object or array handled by `Info::walk`.
pub(crate) const K_NESTED: u8 = 1;
/// The value is a list of scalars. Read like `K_NESTED`, but the target is the
/// elements' lane and size, see [`elements`].
pub(crate) const K_LIST: u8 = 2;
/// A scalar of a type that has no queue; `how` converts it.
pub(crate) const K_DIRECT: u8 = 4;
/// The key isn't one of a field, but has been seen often.
pub(crate) const K_OTHER: u8 = 8;

/// What to do with the value of one key. One cache line, and only what the hot
/// loop needs; the rest is in [`More`].
#[repr(C, align(64))]
#[derive(Clone, Copy)]
pub(crate) struct Desc {
    /// The first bytes of `"key":`. The hot loop handles plain scalars with keys
    /// that fit, and tells them apart by comparing just this: everything else has
    /// [`NOT_PLAIN`] or [`NOT_NESTED`] in place of the first bytes.
    pub lit: [u8; LIT],
    /// The lane of a plain scalar, or the function that reads the value.
    pub how: How,
    /// What goes with `how`: the [`Object`] for a struct that the loop itself reads, what [`elements`] makes for a
    /// list of scalars, and the `*const Info` for everything else but plain scalars.
    pub target: *const u8,
    /// Which bytes of `lit` count: one bit for each. Or, on ARM, how many do, in each of these four
    /// bytes.
    pub mask: u32,
    /// Offset of the field in the struct.
    pub off: u32,
    /// What to add to [`Seen`](crate::de) when the field is read.
    pub mark: u64,
}
const _: () = assert!(mem::size_of::<Desc>() == 64);

/// The same for `flow.rs`, which needs to know less.
#[repr(C, align(64))]
#[derive(Clone, Copy)]
pub(crate) struct Flow {
    pub lit: [u8; LIT],
    pub mask: u32,
    pub off: u32,
    /// One bit for the field, and one to count it.
    pub mark: u64,
    /// What is in it. (Nothing is known in what isn't one of the structs that are read.)
    pub target: *const Struct,
    /// The lane, by the type of the value.
    pub lanes: [u8; 6],
    /// Number of the [`Make`] for what is in it, if that isn't a scalar.
    pub make: u16,
}
const _: () = assert!(mem::size_of::<Flow>() == 64);
/// Lanes for what isn't a scalar. (They have numbers that types can't have.)
pub(crate) const NONE: u8 = 0xF0;
pub(crate) const LIST_LANE: u8 = 0xF1;
pub(crate) const BAD: u8 = 0xF2;
/// Something that `Info::walk` reads.
pub(crate) const NESTED: u8 = 0xF3;
/// In place of the first byte of a key that is too long to be compared as a whole.
pub(crate) const LONG_KEY: u8 = 0xFE;
/// A struct, and a list of them.
pub(crate) const STRUCT: u8 = 0xFE;
pub(crate) const STRUCTS: u8 = 0xFF;

/// In place of the number of a slot for keys that have none.
pub(crate) const NO_SLOT: u16 = u16::MAX;
/// A struct for `flow.rs`. After it comes a descriptor for each slot.
#[repr(C, align(64))]
pub(crate) struct Struct {
    pub hash: KeyHash,
    pub required: u64,
    /// None if nothing is known about it.
    pub info: *const Info,
    pub nothing: *const Nothing,
    /// What an empty one looks like, and its size.
    pub empty: *const u8,
    pub size: usize,
}
impl Struct {
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    #[inline(always)]
    pub fn slots(this: *const Struct) -> *const Flow {
        this.wrapping_add(1) as *const Flow
    }
}
/// The struct about which nothing is known.
#[repr(C, align(64))]
pub(crate) struct Nothing {
    pub object: Struct,
    pub unknown: Flow,
}

/// How to make what is in a field.
#[derive(Clone, Copy)]
pub(crate) struct Make {
    /// What turns `None` into an empty struct if everything else about that is in place already: eight bytes, which of
    /// them count, and where they go. And where the struct itself is then.
    pub word: u64,
    pub mask: u8,
    pub at: u32,
    pub inner: u32,
    /// For a list of structs: how it is stored, and what an empty struct looks like. And its size, its alignment less
    /// one, and which fields it has to have.
    pub list: ListParts,
    pub empty: *const u8,
    pub size: usize,
    pub align: usize,
    pub required: u64,
    /// How to read a list of scalars, and whether it can be borrowed.
    pub walk: WalkFn,
    pub elements: usize,
    pub lent: bool,
    /// Its type.
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    pub info: *const Info,
}
/// How a list is stored: where in it are its address, its length and how many there is room for.
#[derive(Clone, Copy, Default)]
pub struct ListParts {
    pub(crate) at: u8,
    pub(crate) len: u8,
    pub(crate) cap: u8,
    /// It has memory of its own, from the global allocator.
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    pub(crate) owned: bool,
}
impl ListParts {
    /// For a list of three elements at address 8, where there is room for five.
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    #[inline(always)]
    pub(crate) unsafe fn put(self, to: *mut u8, (mem, n): (*mut u8, usize)) {
        if crate::de::likely(!mem.is_null()) {
            *(to.add(self.cap as usize) as *mut usize) = n;
            *(to.add(self.len as usize) as *mut usize) = n;
            *(to.add(self.at as usize) as *mut *mut u8) = mem;
        }
    }
    pub(crate) fn of(it: &[usize], owned: bool) -> Option<ListParts> {
        let find = |x| it.iter().position(|&w| w == x).map(|i| 8 * i as u8);
        let (at, len) = (find(8)?, find(3)?);
        Some(ListParts { at, len, cap: if owned { find(5)? } else { len }, owned })
    }
    /// That of a `Vec`, or of a slice.
    pub(crate) fn new(owned: bool) -> Option<ListParts> {
        // Safety: these aren't used, and nothing is freed.
        unsafe {
            if owned {
                let v = mem::ManuallyDrop::new(Vec::from_raw_parts(8 as *mut u8, 3, 5));
                Self::of(&mem::transmute_copy::<_, [usize; 3]>(&v), true)
            } else {
                Self::of(&mem::transmute::<&[u8], [usize; 2]>(std::slice::from_raw_parts(8 as *const u8, 3)), false)
            }
        }
    }
}
/// A struct, or a list of them.
#[derive(Clone, Copy)]
pub struct Group {
    pub(crate) inner: *const Info,
    pub(crate) list: Option<ListParts>,
    pub(crate) optional: Option<Optional>,
}
/// How to make an optional struct: one that is there but empty, and none. Its size, and where in it the struct is.
#[derive(Clone, Copy)]
pub struct Optional {
    pub(crate) some: unsafe fn(*mut u8),
    pub(crate) none: unsafe fn(*mut u8),
    pub(crate) size: usize,
    pub(crate) offset: usize,
}
unsafe fn walk_nothing(_: &Cx<'static>, _: *const u32, _: *mut u8, _: *const u8) -> Next {
    (std::ptr::null(), std::ptr::null_mut())
}
/// The lane of values that nobody wants. It is there from the start.
pub(crate) const UNWANTED: u32 = 0;
#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) union How {
    pub lane: u32,
    pub walk: WalkFn,
    pub nothing: usize,
}

/// Stands in for the opening quote of keys whose values are nested.
pub(crate) const NOT_PLAIN: u8 = 0xFF;
/// The same for lists, which need nothing done if they are empty, and for what needs nothing done if it is `null`.
pub(crate) const NOT_PLAIN_LIST: u8 = 0xFD;
pub(crate) const NOT_PLAIN_NULLABLE: u8 = 0xFC;
/// And for keys that aren't fields.
pub(crate) const NOT_PLAIN_OTHER: u8 = 0xFB;
/// And for lists of scalars in memory that belongs to the parser.
pub(crate) const NOT_PLAIN_LENT: u8 = 0xFA;
/// Stands in for the second byte of keys that need a closer look. (None of these
/// bytes occur in valid UTF-8.)
pub(crate) const NOT_NESTED: u8 = 0xFE;

/// The lane, the size and the alignment (less one) of the elements of a list, all in one number.
pub(crate) const fn elements(lane: usize, size: usize, align: usize) -> usize {
    assert!(lane <= LANES && align <= 1 << 16);
    // (Lists of anything larger are read in the other way.)
    if size > u16::MAX as usize {
        return lane;
    }
    lane | size << 8 | (align - 1) << 32
}
pub(crate) const fn lane_of(elements: usize) -> usize {
    elements & 0xFF
}

/// The rarely needed half of a descriptor.
#[derive(Clone, Copy)]
pub(crate) struct More {
    pub kind: u8,
    /// Second byte of `"key":`, which `Desc::lit` may have a marker for.
    pub second: u8,
    /// Length of `"key":`.
    pub len: u16,
    /// Where in `Names::text` a long key is.
    pub text: u32,
    /// The field's type.
    pub info: *const Info,
}

/// Slots that fit into an [`Object`] itself.
const SMALL: usize = 32;

/// A struct as the hot loop sees it, in one cache line. Its descriptors follow: one for all keys that aren't known,
/// then one for each that is, in the order in which they usually come, and at last one that never is the right one.
#[repr(C, align(64))]
pub(crate) struct Object {
    /// For each slot where the only descriptor is that can be right: so many lines after this one.
    pub index: *const u8,
    pub hash: KeyHash,
    /// Fields that must be there, one bit each (the first 64 of them if there are more), and
    /// [`REPORT`] unless there are more.
    pub required: u64,
    /// Everything else there is to know about it.
    pub info: *const Info,
    small: [u8; SMALL],
}
const _: () = assert!(mem::size_of::<Object>() == 64);
/// Someone will ask which fields were present.
pub(crate) const REPORT: u64 = 1 << crate::de::FEW;

impl Object {
    /// The descriptors.
    #[inline(always)]
    pub fn descs(this: *const Object) -> *const Desc {
        this.wrapping_add(1) as *const Desc
    }
}

/// Reads the value at an index entry into the given place, or prepares for that. The
/// last argument is `Desc::target`.
pub type WalkFn = ReadFn<'static>;

/// How to read one type.
#[repr(C, align(64))]
pub struct Info {
    pub(crate) walk: Cell<Option<WalkFn>>,
    /// The struct, if it is one, and whether it has too many fields to keep track of them in one register.
    pub(crate) object: Cell<*const Object>,
    /// The first type in it, if there is one, and `object` of that.
    pub(crate) inner: Cell<*const Info>,
    pub(crate) inner_object: Cell<*const Object>,
    /// Lane of a scalar type, if it has one.
    pub(crate) lane: Cell<Option<u32>>,
    /// Recent array length, to size the next allocation.
    pub(crate) hint: Cell<u32>,
    pub(crate) wide: Cell<bool>,
    pub(crate) inner_wide: Cell<bool>,
    /// If messages are of this type: whether keys come in the same order each time, and how sure that is. (Above 0
    /// it is worth a try.)
    pub(crate) in_order: Cell<i8>,
    /// And what they are like otherwise.
    pub(crate) habits: Cell<Habits>,
    /// A nested type that also accepts `null`.
    pub(crate) nullable: Cell<bool>,
    pub(crate) kids: UnsafeCell<Vec<*const Info>>,
    /// If it is a struct.
    pub(crate) names: UnsafeCell<Option<Box<Names>>>,
    /// What there is to know about a struct for `tiny.rs`, if it can be read in that way.
    pub(crate) tiny: UnsafeCell<Option<Box<tiny::Tiny>>>,
    /// Its size, and how to make an empty one.
    pub(crate) size: usize,
    pub(crate) align: usize,
    /// Not if that owns memory, which can't be copied.
    pub(crate) empty: Option<unsafe fn(*mut u8)>,
    /// What there is to know if it is a struct or a list of those. And in the latter case the number of the [`Make`] for
    /// it.
    group: Cell<Option<Group>>,
    list: Cell<Option<u16>>,
    /// The struct for `flow.rs`, if it can be read in that way.
    pub(crate) flow: Cell<*const Struct>,
    /// An empty one in what [`Parser::parse`](crate::Parser::parse) returns, and in what
    /// [`Parser::parse_into`](crate::Parser::parse_into) fills in.
    pub(crate) wholes: UnsafeCell<[Option<Box<Whole>>; 2]>,
}
/// See [`Info::wholes`].
#[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
pub(crate) struct Whole {
    lines: Vec<Line>,
    pub size: usize,
    /// Where in it the value is.
    pub at: usize,
    /// What is known about the structure of messages, separately for those of which everything is to be checked.
    pub shapes: [UnsafeCell<Box<arch::same::Shapes>>; 2],
    /// Whether to read them step by step or as in `flow.rs`. The same, by how long they are.
    pub ways: UnsafeCell<[[crate::ahead::Choice; 3]; 2]>,
}
#[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
impl Whole {
    /// `make` writes one of `size` bytes, and returns where the value in it is.
    #[cold]
    pub unsafe fn new(info: &Info, size: usize, make: unsafe fn(*mut u8) -> *mut u8) -> Whole {
        let mut lines = vec![Line([0; 64]); size / 64 + 2];
        let p = lines.as_mut_ptr() as *mut u8;
        let at = make(p).offset_from(p) as usize;
        let s = info.flow.get();
        if !s.is_null() {
            // (Only what doesn't mean anything yet is different.)
            std::ptr::copy_nonoverlapping((*s).empty, p.add(at), info.size);
        }
        Whole { lines, size, at, shapes: [(); 2].map(|_| UnsafeCell::new(arch::same::Shapes::new())), ways: Default::default() }
    }
    #[inline(always)]
    pub fn start(&self) -> *const u8 {
        self.lines.as_ptr() as *const u8
    }
}

impl Info {
    /// Which fields it has to have, if it is a struct with few enough of them.
    unsafe fn required(&self) -> u64 {
        (*self.names.get()).as_ref().map_or(0, |n| n.required[0])
    }
}

/// What messages of one type are like, and what follows from that.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Habits {
    /// Rows of members with scalars that end with something nested, or with the end of the struct, and how many such
    /// members there are in them, in this sample.
    pub rows: u32,
    pub scalars: u32,
    /// How many of those nobody wants, and how many bytes of nested values.
    pub unwanted: u32,
    pub skipped: u32,
    pub bytes: u32,
    /// Such rows are long. See `walk.rs`.
    pub long_rows: bool,
    /// There is so little that nobody wants that it is best to check it, even if it doesn't have to be. Without
    /// that the scan has more to do.
    pub check: bool,
}
impl Habits {
    /// Adds what was found in one message.
    pub fn add(self, m: Habits) -> Habits {
        Habits {
            rows: self.rows.saturating_add(m.rows),
            scalars: self.scalars.saturating_add(m.scalars),
            unwanted: self.unwanted.saturating_add(m.unwanted),
            skipped: self.skipped.saturating_add(m.skipped),
            bytes: self.bytes.saturating_add(m.bytes),
            ..self
        }
    }
    /// After the sample.
    fn decide(self) -> Habits {
        if self.bytes == 0 {
            // There were none.
            return self;
        }
        let checks = 8 * self.unwanted as u64 + 8 * self.skipped as u64;
        Habits { long_rows: self.scalars as u64 >= 3 * self.rows as u64, check: checks < self.bytes as u64 / 16, ..Habits::default() }
    }
}

/// Messages of one type in which keys can come in another order than expected until that isn't expected anymore.
pub(crate) const TRIES: i8 = 8;

/// A key and what it stands for.
struct Field {
    name: Box<[u8]>,
    kind: u8,
    /// Its place among the fields. The same for all names of a field.
    bit: u8,
    off: u32,
    how: How,
    target: Target,
    info: *const Info,
    list: bool,
    /// It is one of scalars that is borrowed from the parser.
    lent: bool,
    /// What there is to know if it is a struct, or a list of those.
    group: Option<Group>,
    uses: Uses,
}
/// See [`Desc::target`].
#[derive(Clone, Copy)]
enum Target {
    Lane(usize),
    Struct(*const Info),
    Type(*const Info),
}

/// The keys of a struct. Used to build its tables, and to look up those that aren't written the usual way.
pub(crate) struct Names {
    fields: Vec<Field>,
    /// Descriptor numbers.
    pub by_name: HashMap<Box<[u8]>, usize>,
    /// By descriptor number.
    pub more: Vec<More>,
    /// Keys that don't fit in `Desc::lit`, quoted.
    pub text: Vec<u8>,
    /// Keys that aren't fields but were taken for one until they were compared.
    others: Vec<Box<[u8]>>,
    /// Keys that aren't fields and came up in the last sample.
    strangers: Vec<Stranger>,
    pub deny_unknown: bool,
    /// Someone will ask which fields were present.
    pub report: bool,
    pub required: [u64; 4],
    /// How to turn the hash of a key into a slot, and into how many bits.
    hash: Option<(KeyHash, u32)>,
    /// By descriptor number: the slot in `flow.rs`.
    pub slots: Vec<u16>,
    uses: Uses,
    /// The same for keys that aren't fields.
    others_uses: Uses,
}

/// See [`Names::strangers`].
struct Stranger {
    name: Box<[u8]>,
    /// Whether its value was a list or a struct, the last time.
    nested: bool,
    uses: Uses,
    /// The last message with one.
    last: u32,
}

/// How a struct turns the hash of a key into the number of a slot.
#[derive(Clone, Copy)]
pub(crate) struct KeyHash(u64);

impl KeyHash {
    /// The `n`th of many ways to get a number of this many bits.
    fn new(n: usize, bits: u32) -> KeyHash {
        // (The first ones are to take neighboring bits.)
        let mut r = (n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        r = (r ^ r >> 32).wrapping_mul(0xD6E8_FEB8_6659_FD93);
        r ^= r >> 32;
        if cfg!(all(target_arch = "x86_64", target_feature = "bmi2")) {
            if n <= 32 - bits as usize {
                return KeyHash(((1 << bits) - 1) << n);
            }
            let mut m = 0u64;
            while m.count_ones() < bits {
                m |= 1 << (r & 31);
                r = r.rotate_right(5).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ r >> 7;
            }
            KeyHash(m)
        } else {
            KeyHash(r << 32 >> 32 | 1 | (32 - bits as u64) << 32)
        }
    }
    /// The slot number for a hash.
    #[inline(always)]
    pub fn slot(self, hash: u32) -> usize {
        #[cfg(all(target_arch = "x86_64", target_feature = "bmi2"))]
        {
            unsafe { core::arch::x86_64::_pext_u32(hash, self.0 as u32) as usize }
        }
        #[cfg(not(all(target_arch = "x86_64", target_feature = "bmi2")))]
        {
            (hash.wrapping_mul(self.0 as u32) >> ((self.0 >> 32) as u32 & 31)) as usize
        }
    }
}

/// Hashes the key whose opening quote is at `buf[p + 1]` and colon at `buf[c]`.
///
/// There are two ways. The `SHORT` one uses the first seven bytes and the length. If that isn't enough to tell all
/// fields of each struct apart, there is one that uses the first three bytes, four from the middle, the last two
/// and the length. With that there is no need to cut anything off: for a key of any length (but zero) these bytes
/// all lie within `"key":`.
#[inline(always)]
pub(crate) unsafe fn key_hash<const SHORT: bool>(buf: *const u8, p: usize, c: usize) -> u32 {
    let n = c.wrapping_sub(p);
    let q = buf.wrapping_add(p);
    if SHORT {
        let first = (q.wrapping_add(1) as *const u64).read_unaligned().to_le();
        // (It doesn't matter what comes of longer ones, as long as it is always the same.)
        #[cfg(all(target_arch = "x86_64", target_feature = "bmi2"))]
        let first = core::arch::x86_64::_bzhi_u64(first, 8 * (n as u32).wrapping_sub(1));
        #[cfg(not(all(target_arch = "x86_64", target_feature = "bmi2")))]
        let first = if n > 8 { first } else { first << (72 - 8 * n as u32 & 63) };
        return mix(n as u32, first);
    }
    let first = (q.wrapping_add(1) as *const u32).read_unaligned().to_le();
    let mid = (q.wrapping_add(n >> 1).wrapping_sub(1) as *const u32).read_unaligned().to_le();
    let last = (buf.wrapping_add(c).wrapping_sub(3) as *const u16).read_unaligned().to_le();
    #[cfg(all(target_arch = "x86_64", target_feature = "sse4.2"))]
    {
        use core::arch::x86_64::*;
        _mm_crc32_u32(n as u32, first) ^ _mm_crc32_u32(last as u32, mid).rotate_right(16)
    }
    #[cfg(all(target_arch = "aarch64", target_feature = "crc"))]
    {
        use core::arch::aarch64::*;
        __crc32cw(n as u32, first) ^ __crc32cw(last as u32, mid).rotate_right(16)
    }
    #[cfg(not(any(all(target_arch = "x86_64", target_feature = "sse4.2"), all(target_arch = "aarch64", target_feature = "crc"))))]
    {
        let u = (first as u64 | (mid as u64) << 32) ^ (last as u64) << 24 ^ (n as u64) << 56;
        (u.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as u32
    }
}
/// Mixes eight bytes and a number.
#[inline(always)]
fn mix(n: u32, x: u64) -> u32 {
    #[cfg(all(target_arch = "x86_64", target_feature = "sse4.2"))]
    unsafe {
        core::arch::x86_64::_mm_crc32_u64(n as u64, x) as u32
    }
    #[cfg(all(target_arch = "aarch64", target_feature = "crc"))]
    unsafe {
        core::arch::aarch64::__crc32cd(n, x)
    }
    #[cfg(not(any(all(target_arch = "x86_64", target_feature = "sse4.2"), all(target_arch = "aarch64", target_feature = "crc"))))]
    {
        ((x ^ (n as u64) << 56).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as u32
    }
}

fn quoted(name: &[u8]) -> Vec<u8> {
    let mut t = Vec::with_capacity(name.len() + 3);
    t.push(b'"');
    t.extend_from_slice(name);
    t.extend_from_slice(b"\":");
    t
}

/// Whether a key can be recognized by its raw text. Those that have to be escaped
/// can't: `"\\u0061"` is one way to write `\u0061`, but `"\u0061"` means `a`.
fn plain(name: &[u8]) -> bool {
    !name.is_empty() && name.len() < 4096 && !name.iter().any(|&c| c < 0x20 || c == b'"' || c == b'\\')
}
fn hash_of(name: &[u8], short: bool) -> u32 {
    let mut t = vec![b'x'];
    t.extend(quoted(name));
    t.extend([0; 8]);
    unsafe {
        if short {
            key_hash::<true>(t.as_ptr(), 0, name.len() + 3)
        } else {
            key_hash::<false>(t.as_ptr(), 0, name.len() + 3)
        }
    }
}

/// Keys that aren't fields worth remembering per struct.
const MAX_OTHERS: usize = 64;
/// Descriptors a struct can have. (A slot has one byte for the number of one.)
const MAX_DESCS: usize = 250;

impl Names {
    fn new() -> Names {
        Names {
            fields: vec![],
            by_name: HashMap::new(),
            more: vec![],
            text: vec![],
            others: vec![],
            strangers: vec![],
            deny_unknown: false,
            report: false,
            required: [0; 4],
            hash: None,
            slots: vec![],
            uses: Uses::default(),
            others_uses: Uses::default(),
        }
    }
    /// Takes note of a key that has a field's slot, but isn't one. Returns whether that leads to
    /// different tables.
    #[cold]
    pub fn other(&mut self, name: &[u8]) -> bool {
        let new = plain(name) && self.others.len() < MAX_OTHERS && !self.others.iter().any(|o| **o == *name);
        if new {
            self.others.push(name.into());
            self.hash = None;
        }
        new
    }
    /// Takes note of a key that isn't known, and of when it came up in this message of a sample.
    pub fn stranger(&mut self, name: &[u8], nested: bool, when: usize, message: u32) {
        if let Some(s) = self.strangers.iter_mut().find(|s| *s.name == *name) {
            if s.last != message {
                s.uses.add(when);
                (s.last, s.nested) = (message, nested);
            }
        } else if self.strangers.len() < MAX_OTHERS && plain(name) && name.len() + 3 <= LIT && !self.by_name.contains_key(name) {
            let mut uses = Uses::default();
            uses.add(when);
            self.strangers.push(Stranger { name: name.into(), nested, uses, last: message });
        }
    }
    /// Decides which keys that aren't fields get a descriptor all the same, after a sample.
    fn admit(&mut self, all: u32) {
        self.hash = None;
        self.fields.retain(|f| f.kind != K_OTHER || f.uses.often(all));
        let mut new = mem::take(&mut self.strangers);
        new.retain(|s| s.uses.often(all));
        new.sort_by_key(|s| s.uses.rank(all));
        for s in new.into_iter().take(MAX_DESCS.saturating_sub(self.fields.len())) {
            self.fields.push(Field {
                name: s.name,
                kind: K_OTHER,
                bit: 0,
                off: 0,
                how: How { nothing: UNWANTED as usize },
                target: Target::Lane(0),
                info: std::ptr::null(),
                list: s.nested,
                lent: false,
                group: None,
                uses: s.uses,
            });
        }
    }
    /// Whether the key after entry `kp` is the field that has this slot in `flow.rs`, and doesn't fit into a descriptor.
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    pub unsafe fn is_long(&self, cx: &Cx, kp: *const u32, slot: usize) -> bool {
        let (p, c) = (*kp as usize + 1, *kp.add(1) as usize);
        let key = std::slice::from_raw_parts(cx.buf.add(p), c - p + 1);
        self.more
            .iter()
            .zip(&self.slots)
            .any(|(m, &s)| s as usize == slot && m.len as usize == key.len() && key == &self.text[m.text as usize..][..key.len()])
    }
    /// Whether all fields have different hashes of the [`short`](key_hash) kind.
    fn short(&self) -> bool {
        let mut all: Vec<u32> =
            self.fields.iter().filter(|f| f.kind != K_OTHER && plain(&f.name)).map(|f| hash_of(&f.name, true)).collect();
        let n = all.len();
        all.sort_unstable();
        all.dedup();
        all.len() == n
    }
    /// Finds a way to give every field a slot of its own and none to the other keys that are known of.
    fn choose_hash(&mut self, short: bool) -> (KeyHash, u32) {
        if let Some(h) = self.hash {
            return h;
        }
        let of = |names: &mut dyn Iterator<Item = &Box<[u8]>>| names.filter(|k| plain(k)).map(|k| hash_of(k, short)).collect::<Vec<u32>>();
        let fields = of(&mut self.fields.iter().filter(|f| f.kind != K_OTHER).map(|f| &f.name));
        let mut others = of(&mut self.fields.iter().filter(|f| f.kind == K_OTHER).map(|f| &f.name));
        let known = others.len();
        others.extend(of(&mut self.others.iter()));
        let mut best = (usize::MAX, KeyHash::new(0, 4), 4);
        // More than half of the slots stay empty, so that most of the other keys end up there
        // from the start.
        let first = (2 * (fields.len() + known)).max(16).next_power_of_two().trailing_zeros();
        'search: for bits in first..(first + 5).min(13) {
            let mut used = vec![false; 1 << bits];
            for n in 0..500 {
                let h = KeyHash::new(n, bits);
                used.fill(false);
                // Clashes among fields are the worst kind: what other keys turn up in the input must not
                // slow down the ones that were expected.
                let mut clashes = 1000 * fields.iter().filter(|&&x| mem::replace(&mut used[h.slot(x)], true)).count();
                for (i, &x) in others.iter().enumerate() {
                    let slot = &mut used[h.slot(x)];
                    clashes += *slot as usize;
                    // (Those that are only known to be wrong don't get one.)
                    *slot |= i < known;
                }
                if clashes < best.0 {
                    best = (clashes, h, bits);
                    if clashes == 0 {
                        break 'search;
                    }
                }
            }
        }
        *self.hash.insert((best.1, best.2))
    }
    /// The descriptor of a field, and the rest of it.
    fn describe(&mut self, i: usize, wide: bool) -> (Desc, More) {
        let f = &self.fields[i];
        let t = quoted(&f.name);
        let m = t.len().min(LIT);
        let mut d = Desc {
            lit: [0; LIT],
            how: f.how,
            target: match f.target {
                Target::Lane(lane) => lane as *const u8,
                Target::Struct(info) => unsafe { (*info).object.get() as *const u8 },
                Target::Type(info) => info as *const u8,
            },
            mask: match m {
                _ if cfg!(target_arch = "aarch64") => m as u32 * 0x0101_0101,
                LIT => u32::MAX,
                _ => (1 << m) - 1,
            },
            off: f.off,
            mark: crate::de::mark(Some(f.bit), wide),
        };
        d.lit[..m].copy_from_slice(&t[..m]);
        if f.kind == K_OTHER {
            d.mark = crate::de::mark(None, wide);
            if f.list {
                d.lit[0] = NOT_PLAIN_OTHER;
            }
            return (d, More { kind: f.kind, second: t[1], len: t.len() as u16, text: 0, info: f.info });
        }
        let mut more = More { kind: f.kind, second: t[1], len: t.len() as u16, text: 0, info: f.info };
        let long = t.len() > LIT;
        if long {
            more.text = self.text.len() as u32;
            self.text.extend_from_slice(&t);
        }
        if long || f.kind != K_SCALAR {
            let nullable = matches!(f.kind, K_NESTED | K_LIST) && unsafe { (*f.info).nullable.get() };
            d.lit[0] = if f.lent {
                NOT_PLAIN_LENT
            } else if f.list {
                NOT_PLAIN_LIST
            } else if nullable {
                NOT_PLAIN_NULLABLE
            } else {
                NOT_PLAIN
            };
        }
        if long || f.kind == K_DIRECT {
            d.lit[1] = NOT_NESTED;
        }
        (d, more)
    }
}

/// What to do with queued scalars of one type.
#[derive(Clone, Copy)]
pub(crate) struct Lane {
    /// Converts them.
    pub convert: unsafe fn(&Cx<'static>, Tokens) -> bool,
    /// Converts a single one, given where it is and where its value goes.
    pub single: unsafe fn(&Cx<'static>, u64, *mut u8) -> bool,
    /// Makes sure that their targets hold valid values instead.
    pub fill: unsafe fn(&Cx<'static>, Tokens),
    /// They can be converted together with those of other types. See `many.rs`.
    pub family: bool,
}

/// Memory for tables.
#[repr(align(64))]
#[derive(Clone, Copy)]
pub(crate) struct Line(#[allow(dead_code)] pub [u8; 64]);

/// The tables for `flow.rs`. Here every slot has a descriptor of its own.
#[derive(Default)]
#[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
pub(crate) struct FlowTables {
    #[allow(dead_code)]
    lines: Vec<Line>,
    pub makes: Vec<Make>,
    #[allow(dead_code)]
    empties: Vec<(*const Info, Vec<Line>)>,
}
impl FlowTables {
    unsafe fn new(structs: &mut [(&Info, &mut Names)], lists: &[&Info]) -> FlowTables {
        let (mut makes, mut empties) = (vec![], vec![]);
        let mut places = vec![];
        let mut end = mem::size_of::<Nothing>() / 64;
        for (info, n) in structs.iter_mut() {
            let (hash, bits) = n.choose_hash(true);
            let mut used = vec![false; 1 << bits];
            let fits = n
                .fields
                .iter()
                .filter(|f| f.kind != K_OTHER && plain(&f.name))
                .all(|f| !mem::replace(&mut used[hash.slot(hash_of(&f.name, true))], true));
            let good = fits && info.empty.is_some() && !info.wide.get() && !n.report && n.fields.iter().all(|f| f.kind != K_DIRECT);
            places.push(good.then_some(end));
            if good {
                end += 1 + (1 << bits);
            }
        }
        let mut new = vec![Line([0; 64]); end];
        let base = new.as_mut_ptr();
        let mut make = Make {
            word: 0,
            mask: 0,
            at: 0,
            inner: 0,
            list: ListParts::default(),
            empty: std::ptr::null(),
            size: 0,
            align: 0,
            required: 0,
            walk: walk_nothing,
            elements: 0,
            lent: false,
            info: std::ptr::null(),
        };
        makes.push(make);
        // What nothing is known about: every key in it is like any other.
        let nothing = base as *mut Nothing;
        let object = std::ptr::addr_of!((*nothing).object);
        let mut unknown = Flow {
            lit: [0; LIT],
            mask: 1,
            off: 0,
            mark: 0,
            target: object,
            lanes: [UNWANTED as u8, NONE, NONE, NONE, NONE, NONE],
            make: 0,
        };
        unknown.lit[0] = b'"';
        // (All of its keys have the same slot.)
        nothing.write(Nothing {
            object: Struct { hash: KeyHash(0), required: 0, info: std::ptr::null(), nothing, empty: std::ptr::null(), size: 0 },
            unknown,
        });
        for ((info, _), place) in structs.iter().zip(&places) {
            info.flow.set(place.map_or(std::ptr::null(), |at| base.add(at) as *const Struct));
        }
        for ((info, n), at) in structs.iter_mut().zip(&places) {
            let Some(at) = *at else { continue };
            let (hash, bits) = n.choose_hash(true);
            let object = base.add(at) as *mut Struct;
            object.write(Struct {
                hash,
                required: n.required[0],
                info: *info,
                nothing,
                empty: Self::empty(info, &mut empties),
                size: info.size,
            });
            let slots = object.add(1) as *mut Flow;
            // (Where there must not be others it leads to where the error is found.)
            let mut other = unknown;
            if n.deny_unknown {
                other.lit[0] = 0xFF;
            }
            (0..1 << bits).for_each(|i| slots.add(i).write(other));
            n.slots = vec![NO_SLOT];
            // (Those that are fields come first, as some of the others may have the same slot.)
            let (fields, others): (Vec<usize>, Vec<usize>) = (0..n.fields.len()).partition(|&i| n.fields[i].kind != K_OTHER);
            n.slots.resize(n.fields.len() + 1, NO_SLOT);
            for i in fields.into_iter().chain(others) {
                let f = &n.fields[i];
                if !plain(&f.name) {
                    // (These can only be found by what they mean.)
                    continue;
                }
                let slot = hash.slot(hash_of(&f.name, true));
                if f.kind == K_OTHER && (*slots.add(slot)).mask != 1 {
                    continue;
                }
                n.slots[i + 1] = slot as u16;
                let t = quoted(&f.name);
                let m = t.len().min(LIT);
                let mut d = Flow { mask: if m == LIT { u32::MAX } else { (1 << m) - 1 }, off: f.off, ..unknown };
                d.lit[..m].copy_from_slice(&t[..m]);
                if t.len() > LIT {
                    // (This is found by comparing all of it.)
                    d.lit[0] = LONG_KEY;
                }
                if f.kind != K_OTHER {
                    d.mark = 1 << f.bit | 1 << 48;
                    let null = if (*f.info).nullable.get() { 1 } else { BAD };
                    make = Make { info: f.info, ..makes[0] };
                    d.lanes = match (f.kind, f.group) {
                        (K_SCALAR, _) => [f.how.lane as u8, BAD, BAD, BAD, BAD, BAD],
                        (K_LIST, _) => {
                            if let Target::Lane(l) = f.target {
                                make.elements = l;
                            }
                            (make.walk, make.lent) = (f.how.walk, f.lent);
                            make.list = ListParts::new(!f.lent).unwrap_or_default();
                            [null, LIST_LANE, BAD, NONE, BAD, BAD]
                        }
                        (_, Some(g)) if !(*g.inner).flow.get().is_null() => {
                            d.target = (*g.inner).flow.get();
                            make.required = (*g.inner).required();
                            if let Some(list) = g.list {
                                (make.list, make.empty) = (list, Self::empty(&*g.inner, &mut empties));
                                (make.size, make.align) = ((*g.inner).size, (*g.inner).align - 1);
                                [null, BAD, BAD, NONE, BAD, STRUCTS]
                            } else {
                                if let Some(o) = g.optional {
                                    let Some((_, word, mask, at)) = Self::optional(&*g.inner, o, &mut empties) else {
                                        d.lanes = [BAD; 6];
                                        slots.add(slot).write(d);
                                        continue;
                                    };
                                    (make.word, make.mask, make.at, make.inner) = (word, mask, at as u32, o.offset as u32);
                                }
                                [null, BAD, STRUCT, BAD, STRUCT, BAD]
                            }
                        }
                        _ => [null, NESTED, NESTED, NESTED, NESTED, NESTED],
                    };
                    d.make = makes.len() as u16;
                    makes.push(make);
                    if makes.len() + lists.len() > u16::MAX as usize {
                        // (Nobody has that many.)
                        structs.iter().for_each(|(info, _)| info.flow.set(std::ptr::null()));
                        return FlowTables::default();
                    }
                }
                slots.add(slot).write(d);
            }
        }
        for info in lists {
            // For when one of these is all there is.
            if let Some(Group { inner, list: Some(list), .. }) = info.group.get().filter(|g| !(*g.inner).flow.get().is_null()) {
                info.list.set(Some(makes.len() as u16));
                let inner = &*inner;
                makes.push(Make {
                    list,
                    empty: Self::empty(inner, &mut empties),
                    size: inner.size,
                    align: inner.align - 1,
                    required: inner.required(),
                    info: *info,
                    ..makes[0]
                });
            }
        }
        FlowTables { lines: new, makes, empties }
    }
    /// How `flow.rs` can read a type, if it can.
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    #[inline(always)]
    pub unsafe fn root(&self, info: &Info) -> Option<arch::flow::Root> {
        let s = info.flow.get();
        if !s.is_null() {
            return Some(arch::flow::Root::Struct(s));
        }
        let make = self.makes.as_ptr().add(info.list.get()? as usize);
        Some(arch::flow::Root::List((*info.inner.get()).flow.get(), make))
    }
    /// What an empty struct looks like. In place of the optional structs in it that aren't there is what is left of
    /// one if everything else but whether it is there stays as it was.
    unsafe fn empty(info: &Info, all: &mut Vec<(*const Info, Vec<Line>)>) -> *const u8 {
        if let Some((_, e)) = all.iter().find(|(i, _)| std::ptr::eq(*i, info)) {
            return e.as_ptr() as *const u8;
        }
        let mut e = vec![Line([0; 64]); info.size / 64 + 2];
        let to = e.as_mut_ptr() as *mut u8;
        info.empty.unwrap()(to);
        let names = (*info.names.get()).as_ref().unwrap();
        for f in &names.fields {
            let Some(g) = f.group.filter(|g| g.list.is_none() && !(*g.inner).flow.get().is_null()) else { continue };
            let to = to.add(f.off as usize);
            match g.optional {
                Some(o) => {
                    if let Some((none, ..)) = Self::optional(&*g.inner, o, all) {
                        std::ptr::copy_nonoverlapping(none.as_ptr() as *const u8, to, o.size);
                    }
                }
                None => std::ptr::copy_nonoverlapping(Self::empty(&*g.inner, all), to, (*g.inner).size),
            }
        }
        let p = to as *const u8;
        all.push((info, e));
        p
    }
    /// What such an optional struct that isn't there looks like, and what has to be changed about it for it to be there:
    /// which bytes, starting where. Not if that is more than a few.
    unsafe fn optional(inner: &Info, o: Optional, all: &mut Vec<(*const Info, Vec<Line>)>) -> Option<(Vec<Line>, u64, u8, usize)> {
        let mut some = vec![Line([0; 64]); o.size / 64 + 2];
        let p = some.as_mut_ptr() as *mut u8;
        (o.some)(p);
        std::ptr::copy_nonoverlapping(Self::empty(inner, all), p.add(o.offset), inner.size);
        let mut none = some.clone();
        let q = none.as_mut_ptr() as *mut u8;
        (o.none)(q);
        let differs = |i: usize| *p.add(i) != *q.add(i);
        let first = (0..o.size).find(|&i| differs(i))?;
        if (first + 8..o.size).any(differs) {
            return None;
        }
        let mask = (0..8).filter(|&i| first + i < o.size && differs(first + i)).fold(0, |m, i| m | 1 << i);
        Some((none, (p.add(first) as *const u64).read_unaligned(), mask, first))
    }
}

/// Everything a parser knows about types.
#[doc(hidden)]
pub struct Registry {
    /// The tables of all structs. They don't change while a message is being read.
    tables: Vec<Line>,
    /// Keys are looked up by the short kind of hash.
    pub(crate) short: bool,
    /// Something has changed that they have to reflect.
    pub(crate) stale: bool,
    /// And that is that there is a new sample of so many messages.
    pub(crate) sampled: u32,
    /// How many there were in the last one.
    sample: u32,
    /// The lines of the tables that most messages need.
    hot: Vec<usize>,
    infos: Vec<(TypeId, *mut Info)>,
    pub(crate) lanes: Vec<Lane>,
    /// There are numbers that aren't integers among the types.
    pub(crate) slow: bool,
    /// Tiny messages are read like all others. See [`Parser::only`](crate::Parser::only).
    pub(crate) no_tiny: bool,
    /// The same as [`Lane::convert`] without anything that depends on what they are, or on how many. (See `same.rs`.)
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    pub(crate) several: Vec<unsafe fn(&Cx<'static>, Tokens) -> bool>,
    pub(crate) families: Box<many::Families>,
    lane_types: Vec<TypeId>,
    pub(crate) flow: FlowTables,
    /// What numbers were like lately. See `many.rs`.
    #[cfg_attr(not(target_feature = "avx512vbmi2"), allow(dead_code))]
    pub(crate) numbers: Cell<u8>,
}

unsafe impl Send for Registry {}
unsafe impl Sync for Registry {}

impl Drop for Registry {
    fn drop(&mut self) {
        for &(_, i) in &self.infos {
            // Safety: created by `Box::into_raw` in `Builder::info`.
            drop(unsafe { Box::from_raw(i) });
        }
    }
}

impl Registry {
    pub(crate) fn new() -> Registry {
        let mut r = Registry {
            tables: vec![],
            short: true,
            stale: true,
            sampled: 0,
            sample: 0,
            hot: vec![],
            infos: vec![],
            lanes: vec![],
            slow: false,
            no_tiny: false,
            several: vec![],
            families: Box::new(many::Families::new()),
            lane_types: vec![],
            flow: FlowTables::default(),
            numbers: Cell::new(0),
        };
        // The first one is for values that nobody wants.
        r.lane::<crate::de::Ignored>();
        r.lane::<crate::de::Null>();
        r.lane::<crate::de::Wrong>();
        r
    }
    /// The lane of a scalar type, unless all are taken.
    pub(crate) fn lane<'de, T: FromJson<'de>>(&mut self) -> Option<u32> {
        let id = type_id::<T>();
        if let Some(i) = self.lane_types.iter().position(|&t| t == id) {
            return Some(i as u32);
        }
        if self.lanes.len() == LANES {
            return None;
        }
        let convert: unsafe fn(&Cx<'de>, Tokens) -> bool = crate::de::convert::<T>;
        let several: unsafe fn(&Cx<'de>, Tokens) -> bool = crate::de::several::<T>;
        let single: unsafe fn(&Cx<'de>, u64, *mut u8) -> bool = crate::de::single::<T>;
        let fill: unsafe fn(&Cx<'de>, Tokens) = crate::de::fill::<T>;
        let family = self.families.add::<T>(self.lanes.len());
        // Safety: only the lifetime changes, and it is the caller's again when called.
        self.lanes.push(unsafe {
            Lane {
                convert: mem::transmute::<unsafe fn(&Cx<'de>, Tokens) -> bool, unsafe fn(&Cx<'static>, Tokens) -> bool>(convert),
                single: mem::transmute::<unsafe fn(&Cx<'de>, u64, *mut u8) -> bool, unsafe fn(&Cx<'static>, u64, *mut u8) -> bool>(single),
                fill: mem::transmute::<unsafe fn(&Cx<'de>, Tokens), unsafe fn(&Cx<'static>, Tokens)>(fill),
                family,
            }
        });
        // Safety: as above.
        self.several
            .push(unsafe { mem::transmute::<unsafe fn(&Cx<'de>, Tokens) -> bool, unsafe fn(&Cx<'static>, Tokens) -> bool>(several) });
        self.slow |= T::FLOAT;
        self.lane_types.push(id);
        Some(self.lanes.len() as u32 - 1)
    }
    #[inline]
    pub(crate) fn info<'de, T: FromJson<'de>>(&mut self) -> *const Info {
        let id = type_id::<T>();
        for &(t, i) in &self.infos {
            if t == id {
                return i;
            }
        }
        self.build::<T>(id)
    }
    #[cold]
    fn build<'de, T: FromJson<'de>>(&mut self, id: TypeId) -> *const Info {
        self.stale = true;
        let info = Box::into_raw(Box::new(Info {
            walk: Cell::new(None),
            object: Cell::new(std::ptr::null()),
            inner: Cell::new(std::ptr::null()),
            inner_object: Cell::new(std::ptr::null()),
            lane: Cell::new(None),
            hint: Cell::new(0),
            wide: Cell::new(false),
            inner_wide: Cell::new(false),
            in_order: Cell::new(TRIES),
            habits: Cell::new(Habits::default()),
            nullable: Cell::new(false),
            kids: UnsafeCell::new(vec![]),
            names: UnsafeCell::new(None),
            tiny: UnsafeCell::new(None),
            size: mem::size_of::<T>(),
            align: mem::align_of::<T>(),
            empty: if T::OWNS { None } else { Some(write_empty::<T>) },
            group: Cell::new(None),
            list: Cell::new(None),
            flow: Cell::new(std::ptr::null()),
            wholes: UnsafeCell::new([None, None]),
        }));
        // Registered before it is filled in, so that recursive types terminate.
        self.infos.push((id, info));
        let r = unsafe { &*info };
        if T::SCALAR {
            r.lane.set(self.lane::<T>());
        } else {
            r.walk.set(Some(erase(walk_erased::<T>)));
            T::build(&mut Builder { reg: self, info: r });
            r.group.set(T::group(self));
        }
        info
    }

    /// The addresses of the lines that most messages need.
    pub(crate) fn hot(&self) -> impl Iterator<Item = usize> + '_ {
        self.hot.iter().map(|&l| self.tables.as_ptr().wrapping_add(l) as usize)
    }

    /// Every struct. Nobody else may be using their names.
    #[allow(clippy::mut_from_ref)]
    unsafe fn structs(&self) -> Vec<(&Info, &mut Names)> {
        self.infos.iter().filter_map(|&(_, i)| (*(*i).names.get()).as_mut().map(|n| (&*i, &mut **n))).collect()
    }

    /// Builds the tables of all structs, those first that are needed first.
    ///
    /// # Safety
    /// No message is being read.
    #[cold]
    #[inline(never)]
    pub(crate) unsafe fn lay_out(&mut self) {
        self.stale = false;
        let sampled = mem::take(&mut self.sampled);
        if sampled != 0 {
            self.sample = sampled;
            for &(_, i) in &self.infos {
                (*i).habits.set((*i).habits.get().decide());
                (*i).in_order.set(TRIES);
            }
        }
        let all = self.sample;
        let mut structs = self.structs();
        structs.sort_by_key(|(_, n)| n.uses.rank(all));
        let short = structs.iter().all(|(_, n)| n.short());
        if short != self.short {
            structs.iter_mut().for_each(|(_, n)| n.hash = None);
        }
        // What goes where, in lines.
        let mut places = vec![];
        let mut end = 0;
        for (_, n) in &mut structs {
            if sampled != 0 {
                n.admit(all);
            }
            n.fields.sort_by_key(|f| f.uses.rank(all));
            let (_, bits) = n.choose_hash(short);
            let index = if 1 << bits > SMALL { (1 << bits) / 64 } else { 0 };
            places.push((end, end + index));
            end += index + 1 + 1 + n.fields.len() + 1;
        }
        let mut tables = vec![Line([0; 64]); end];
        let base = tables.as_mut_ptr();
        for ((info, _), &(_, at)) in structs.iter().zip(&places) {
            info.object.set(base.add(at) as *const Object);
        }
        let mut hot: Vec<usize> = vec![];
        for ((info, n), &(index_line, at)) in structs.iter_mut().zip(&places) {
            let (hash, bits) = n.choose_hash(short);
            let wide = info.wide.get();
            let object = base.add(at) as *mut Object;
            let index =
                if 1 << bits > SMALL { base.add(index_line) as *mut u8 } else { std::ptr::addr_of_mut!((*object).small) as *mut u8 };
            let descs = base.add(at + 1) as *mut Desc;
            let mut required = n.required[0];
            if n.report && !wide {
                required |= REPORT;
            }
            if arch::WIDE && !wide && !n.deny_unknown {
                let names = n.fields.iter().filter(|f| f.kind != K_OTHER).map(|f| {
                    let lane = (f.kind == K_SCALAR).then(|| f.how.lane as u8);
                    tiny::Name { name: &f.name, lane, number: f.bit, offset: f.off }
                });
                *info.tiny.get() = tiny::Tiny::new(&names.collect::<Vec<_>>(), required).filter(|_| !self.no_tiny);
            }
            object.write(Object { index, hash, required, info: *info, small: [1; SMALL] });
            index.write_bytes(1, 1 << bits);
            // Keys that aren't known: whatever they are, they are like this one if they begin with a quote.
            // Their values are queued like those of fields, for a type that has nothing in it.
            let mut d = Desc {
                lit: [0; LIT],
                how: How { nothing: UNWANTED as usize },
                target: std::ptr::null(),
                mask: if cfg!(target_arch = "aarch64") { 0x0101_0101 } else { 1 },
                off: 0,
                mark: crate::de::mark(None, wide),
            };
            d.lit[0] = b'"';
            // This one is no key at all.
            let never = Desc { mask: if cfg!(target_arch = "aarch64") { LIT as u32 * 0x0101_0101 } else { u32::MAX }, ..d };
            let never = Desc {
                lit: [NOT_PLAIN, NOT_NESTED, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                ..never
            };
            // (Where there must not be others it leads to where the error is found.)
            descs.write(if n.deny_unknown { never } else { d });
            descs.add(n.fields.len() + 1).write(never);
            n.by_name.clear();
            n.text.clear();
            n.more = vec![More { kind: K_DIRECT, second: 0, len: 0, text: 0, info: std::ptr::null() }];
            for i in 0..n.fields.len() {
                let (d, more) = n.describe(i, wide);
                descs.add(i + 1).write(d);
                n.more.push(more);
                let name = n.fields[i].name.clone();
                n.by_name.insert(name, i + 1);
            }
            for others in [false, true] {
                for (i, f) in n.fields.iter().enumerate().filter(|(_, f)| (f.kind == K_OTHER) == others && plain(&f.name)) {
                    let slot = index.add(hash.slot(hash_of(&f.name, short)));
                    if *slot == 1 {
                        *slot = i as u8 + 2;
                    }
                }
            }
            if n.uses.often(all) {
                hot.extend(index_line..at + 1);
                if n.others_uses.often(all) {
                    hot.push(at + 1);
                }
                hot.extend((0..n.fields.len()).filter(|&i| n.fields[i].uses.often(all)).map(|i| at + 1 + i + 1));
            }
        }
        for &(_, i) in &self.infos {
            let inner = (*i).inner.get();
            if !inner.is_null() {
                (*i).inner_object.set((*inner).object.get());
                (*i).inner_wide.set((*inner).wide.get());
            }
        }
        structs.iter().for_each(|(info, _)| info.flow.set(std::ptr::null()));
        let lists = self.infos.iter().map(|&(_, i)| &*i).filter(|i| i.group.get().is_some_and(|g| g.list.is_some()));
        let lists: Vec<&Info> = lists.inspect(|i| i.list.set(None)).collect();
        let flow = if arch::WIDE && short { FlowTables::new(&mut structs, &lists) } else { FlowTables::default() };
        self.flow = flow;
        self.hot = hot;
        self.tables = tables;
        self.short = short;
    }

    /// Forgets what the last sample of messages has used.
    pub(crate) unsafe fn begin_sample(&mut self) {
        for (_, n) in self.structs() {
            (n.uses, n.others_uses) = Default::default();
            n.fields.iter_mut().for_each(|f| f.uses = Uses::default());
        }
    }
    /// Counts uses of the tables: which lines they were, and when.
    pub(crate) unsafe fn count_uses(&mut self, lines: &[(usize, usize)]) {
        let mut structs = self.structs();
        for &(line, when) in lines {
            for (info, n) in &mut structs {
                let object = info.object.get();
                let i = line.wrapping_sub(Object::descs(object) as usize) / 64;
                let uses = if object as usize == line {
                    &mut n.uses
                } else if i == 0 {
                    &mut n.others_uses
                } else if let Some(f) = n.fields.get_mut(i.wrapping_sub(1)) {
                    &mut f.uses
                } else {
                    continue;
                };
                uses.add(when);
                break;
            }
        }
    }
}

unsafe fn write_empty<'de, T: FromJson<'de>>(to: *mut u8) {
    (to as *mut T).write(T::empty());
}
unsafe fn walk_erased<'de, T: FromJson<'de>>(cx: &Cx<'de>, kp: *const u32, dst: *mut u8, info: *const u8) -> Next {
    (T::walk(cx, kp, dst as *mut T, &*(info as *const Info)), std::ptr::null_mut())
}
fn erase<'de>(f: ReadFn<'de>) -> WalkFn {
    // Safety: only the lifetime changes, and it is the caller's again when called.
    unsafe { mem::transmute::<ReadFn<'de>, WalkFn>(f) }
}

/// `TypeId` of a type with its lifetimes erased. (The `typeid` crate's method.)
///
/// Types that differ only in lifetimes have the same layout, which is all the
/// tables depend on.
fn type_id<T: ?Sized>() -> TypeId {
    trait NonStatic {
        fn id(&self) -> TypeId
        where
            Self: 'static;
    }
    impl<T: ?Sized> NonStatic for PhantomData<T> {
        fn id(&self) -> TypeId
        where
            Self: 'static,
        {
            TypeId::of::<T>()
        }
    }
    let it = PhantomData::<T>;
    let it: &dyn NonStatic = &it;
    NonStatic::id(unsafe { mem::transmute::<&dyn NonStatic, &(dyn NonStatic + 'static)>(it) })
}

/// Passed to [`FromJson::build`] to describe a type.
pub struct Builder<'r> {
    reg: &'r mut Registry,
    info: &'r Info,
}

impl Builder<'_> {
    /// Declares a type contained in this one, in order.
    pub fn child<'de, T: FromJson<'de>>(&mut self) {
        let i = self.reg.info::<T>();
        if self.info.inner.get().is_null() {
            self.info.inner.set(i);
        }
        unsafe { (*self.info.kids.get()).push(i) };
    }
    /// This type also accepts `null`.
    pub fn nullable(&mut self) {
        self.info.nullable.set(true);
    }

    /// Declares a struct with `count` fields. `field` is called through the passed builder once per field.
    /// Set `report` if [`Cx::saw`] will be used after reading one.
    pub fn object(&mut self, count: usize, deny_unknown: bool, report: bool, fields: impl FnOnce(&mut ObjectBuilder)) {
        let wide = count > crate::de::FEW;
        self.info.wide.set(wide);
        let mut b = ObjectBuilder { reg: self.reg, names: Names::new(), wide, n: 0 };
        fields(&mut b);
        let mut names = b.names;
        (names.deny_unknown, names.report) = (deny_unknown, report);
        unsafe { *self.info.names.get() = Some(Box::new(names)) };
    }
}

pub struct ObjectBuilder<'r> {
    reg: &'r mut Registry,
    names: Names,
    wide: bool,
    n: usize,
}

impl ObjectBuilder<'_> {
    /// Declares a field of type `T` at `offset`, known by any of `names`.
    ///
    /// # Safety
    /// `offset` must be the offset of a field of type `T` in the struct this
    /// builder describes.
    pub unsafe fn field<'de, T: FromJson<'de>>(&mut self, names: &[&str], offset: usize, required: bool) {
        // (A slot has one byte for the number of a descriptor. The derive macro makes sure of this as well.)
        assert!(self.names.fields.len() + names.len() <= MAX_DESCS, "too many fields");
        let info = self.reg.info::<T>();
        let bit = self.n as u8;
        self.n += 1;
        if required {
            self.names.required[bit as usize / 64] |= 1 << (bit % 64);
        }
        let (kind, how, target) = if T::SCALAR {
            match (*info).lane.get() {
                Some(lane) => (K_SCALAR, How { lane }, Target::Lane(lane as usize)),
                None => (K_DIRECT, How { walk: erase(crate::de::walk_direct::<T>) }, Target::Type(info)),
            }
        } else if let Some((lane, walk)) = T::list(self.reg) {
            (K_LIST, How { walk: erase(walk) }, Target::Lane(lane))
        } else if let Some((inner, walk)) = T::nest(self.reg).filter(|n| !(*n.0).wide.get() && !self.wide) {
            (K_NESTED, How { walk }, Target::Struct(inner))
        } else {
            (K_NESTED, How { walk: (*info).walk.get().unwrap() }, Target::Type(info))
        };
        for name in names {
            // (Of two fields with the same name it is the last one that counts.)
            self.names.fields.retain(|f| *f.name != *name.as_bytes());
            self.names.fields.push(Field {
                name: name.as_bytes().into(),
                kind,
                bit,
                off: offset as u32,
                how,
                target,
                info,
                list: T::LIST,
                lent: T::LENT && kind == K_LIST,
                group: T::group(self.reg),
                uses: Uses::default(),
            });
        }
    }
}
