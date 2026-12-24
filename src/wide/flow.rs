//! Reading structs without a branch that depends on what is in them.
//!
//! First comes a list of all members of all structs in the message, in the order in which they are there. It says for
//! each how deep in brackets it is. That is all it takes to know what belongs to what: a member goes into the struct
//! that was begun last at its level, and what kind of struct that is was found out when the key before it was read, or
//! that of the list it is in, one or two levels up. So one loop over that list reads everything.
//!
//! Along the way the structure of the whole message is checked.

use super::skip::FOLLOW;
use crate::arch::many;
use crate::de::{likely, unlikely, Cx};
use crate::queue::*;
use crate::schema::*;
use core::arch::x86_64::*;
use std::mem;
use std::ptr;

#[inline(always)]
unsafe fn load(p: *const u8) -> __m512i {
    _mm512_loadu_si512(p as *const _)
}
#[inline(always)]
unsafe fn splat(x: u8) -> __m512i {
    _mm512_set1_epi8(x as i8)
}
#[inline(always)]
unsafe fn is(v: __m512i, x: u8) -> u64 {
    _mm512_cmpeq_epi8_mask(v, splat(x))
}
macro_rules! at {
    ($q:expr, $f:ident, $t:ty, $i:expr) => {
        *ptr::addr_of_mut!((*$q).$f).cast::<$t>().add($i)
    };
}

/// Types of values, as numbers of [`Flow::lanes`].
pub(crate) const SCALAR: usize = 0;
/// A list of something else than structs, a struct, the same but empty, and a list that begins with a struct.
pub(crate) const ANY_LIST: usize = 1;
pub(crate) const OBJECT: usize = 2;
pub(crate) const EMPTY_LIST: usize = 3;
pub(crate) const EMPTY_OBJECT: usize = 4;
pub(crate) const OBJECTS: usize = 5;

/// Members that are read before their values are converted, at most. Shorter messages are read in one go.
const PART: usize = 1024;
/// Numbers of structs that were begun in an earlier part, by level.
const EARLIER: usize = ROOM + 64;
const _: () = assert!(PART + LIST + 16 <= ROOM);

/// Memory for this.
pub(crate) struct Links {
    brackets: Vec<u8>,
    sorted: Vec<u8>,
    /// For each entry one bit: whether a string or number that isn't the value of a member comes after it. The first
    /// is for entry 1.
    loose: Vec<u64>,
    /// Entries that are to be looked at.
    list: Vec<u32>,
    /// For long messages: the same as in the queue, but for all members.
    colons: Vec<u32>,
    levels: Vec<u8>,
    befores: Vec<u8>,
    types: Vec<u8>,
    /// Lists of structs that go on in the next part: how deep in brackets the members of the structs are, where
    /// the next struct goes, and what it is.
    lists: Vec<(u8, *mut u8, *const Make)>,
    /// Values that are read in another way: the entries of their brackets, where they go and what they are.
    others: Vec<(*const u32, *mut u8, *const Info)>,
    /// There are some in this part.
    nested: bool,
    /// Values have been converted before they got into the queue.
    direct: bool,
    /// What is made of this message is to be kept. See `same.rs`.
    pub learn: Option<super::same::Signature>,
}
impl Links {
    pub fn new() -> Links {
        Links {
            brackets: vec![],
            sorted: vec![],
            loose: vec![],
            list: vec![],
            colons: vec![],
            levels: vec![],
            befores: vec![],
            types: vec![],
            lists: vec![],
            others: vec![],
            nested: false,
            direct: false,
            learn: None,
        }
    }
    pub fn grow(&mut self, n: usize) {
        self.brackets = Vec::with_capacity(n + 192);
        self.sorted = Vec::with_capacity(n + 192);
        self.loose = Vec::with_capacity(n / 64 + 2);
        self.list = Vec::with_capacity(n + 64);
        if n > 2 * PART {
            // (There are at least two entries for each member.)
            self.colons = Vec::with_capacity(n / 2 + 128);
            for v in [&mut self.levels, &mut self.befores, &mut self.types] {
                *v = Vec::with_capacity(n / 2 + 192);
            }
        }
    }
}

/// What a message is.
#[derive(Clone, Copy)]
pub(crate) enum Root {
    Struct(*const Struct),
    /// A list of structs, and what kind.
    List(*const Struct, *const Make),
}

/// Tables that are indexed with the lowest six bits of a delimiter.
struct Tables {
    /// What each is as the next one after another: one bit. A comma is one of two things, depending on whether a key
    /// comes after it.
    next: [u8; 64],
    next_before_key: [u8; 64],
    /// What can come after each, with a string or number in between, and without.
    text: [u8; 64],
    blank: [u8; 64],
    /// By how much it changes how deep in brackets we are.
    step: [u8; 64],
    /// For the type of a value: what it begins with, and what comes after that.
    begin: [u8; 64],
    then: [u8; 64],
    types: [u8; 64],
}
/// The bit of a comma after which a key comes.
const KEY_COMMA: u8 = 128;
const END_CURLY: u8 = 4;
static TABLES: Tables = {
    const fn i(c: u8) -> usize {
        (c & 63) as usize
    }
    const COMMA: u8 = 16;
    let mut t = Tables {
        next: FOLLOW.bit,
        next_before_key: FOLLOW.bit,
        text: FOLLOW.text,
        blank: FOLLOW.blank,
        step: [0; 64],
        begin: [0; 64],
        then: [0; 64],
        types: [SCALAR as u8; 64],
    };
    t.next_before_key[i(b',')] = KEY_COMMA;
    // A value after a key is followed by another key, if anything. One in a list isn't.
    t.text[i(b':')] = t.text[i(b':')] & !COMMA | KEY_COMMA;
    t.blank[i(b'}')] |= KEY_COMMA;
    t.blank[i(b']')] |= KEY_COMMA;
    // (The start is checked separately. Zeros are what comes after the end.)
    t.text[0] = FOLLOW.bit[0];
    t.blank[0] = FOLLOW.bit[0];
    t.step[i(b'{')] = 1;
    t.step[i(b'[')] = 1;
    t.step[i(b'}')] = 0xFF;
    t.step[i(b']')] = 0xFF;
    t.begin[i(b'[')] = 4;
    t.begin[i(b'{')] = 8;
    t.then[i(b'}')] = 1;
    t.then[i(b']')] = 1;
    t.then[i(b'{')] = 2;
    t.types[4] = ANY_LIST as u8;
    t.types[5] = EMPTY_LIST as u8;
    t.types[6] = OBJECTS as u8;
    t.types[8] = OBJECT as u8;
    t.types[9] = EMPTY_OBJECT as u8;
    t.types[10] = OBJECT as u8;
    t
};

/// Lists all members, and returns how many there are. None if there is something wrong with the structure of the
/// message, or unusual. In a `LONG` one this goes to `Links`, otherwise to the queue. With `STRICT` it also finds
/// all strings and numbers that are in lists.
#[inline(never)]
unsafe fn members<const STRICT: bool, const LONG: bool>(cx: &Cx, l: &mut Links) -> Option<usize> {
    let q = cx.queue;
    let table = |t: &'static [u8; 64]| load(t.as_ptr());
    let ident = load(IDENT.as_ptr());
    let (kinds, idx) = (cx.kinds, cx.idx);
    let sides = l.brackets.as_mut_ptr();
    let loose = l.loose.as_mut_ptr();
    let long = l.colons.as_mut_ptr();
    let (to_types, to_levels, to_befores) = if LONG {
        (l.types.as_mut_ptr(), l.levels.as_mut_ptr(), l.befores.as_mut_ptr())
    } else {
        (
            ptr::addr_of_mut!((*q).types).cast::<u8>(),
            ptr::addr_of_mut!((*q).levels).cast::<u8>(),
            ptr::addr_of_mut!((*q).befores).cast::<u8>(),
        )
    };
    let mut depth = _mm512_setzero_si512();
    let mut deepest = depth;
    let (mut n, mut brackets) = (0usize, 0usize);
    let mut bad = 0u64;
    let mut i = 1;
    let mut base = _mm512_set1_epi16(1);
    while i <= cx.entries {
        let (before, k, next, later) = (load(kinds.add(i - 1)), load(kinds.add(i)), load(kinds.add(i + 1)), load(kinds.add(i + 2)));
        // After which of them there is nothing until the next one.
        let apart = |j: usize| {
            let a = _mm512_loadu_si512(idx.add(i + j) as *const _);
            _mm512_cmpeq_epi32_mask(_mm512_add_epi32(a, _mm512_set1_epi32(1)), _mm512_loadu_si512(idx.add(i + j + 1) as *const _))
        };
        let half = |j: usize| _mm512_kunpackw(apart(j + 16) as u32, apart(j) as u32);
        let blank = _mm512_kunpackd(half(32) as u64, half(0) as u64);
        // Whether each can follow the one before.
        let may = _mm512_mask_permutexvar_epi8(_mm512_permutexvar_epi8(k, table(&TABLES.text)), blank, k, table(&TABLES.blank));
        let key_later = is(later, b':');
        let bit = _mm512_mask_permutexvar_epi8(
            _mm512_permutexvar_epi8(next, table(&TABLES.next)),
            key_later,
            next,
            table(&TABLES.next_before_key),
        );
        bad |= _mm512_testn_epi8_mask(may, bit);
        // How deep it is after each.
        let step = _mm512_permutexvar_epi8(k, table(&TABLES.step));
        let x = _mm512_add_epi8(step, _mm512_bslli_epi128::<1>(step));
        let x = _mm512_add_epi8(x, _mm512_bslli_epi128::<2>(x));
        let x = _mm512_add_epi8(x, _mm512_bslli_epi128::<4>(x));
        let x = _mm512_add_epi8(x, _mm512_bslli_epi128::<8>(x));
        let last = splat(15);
        let t = _mm512_shuffle_epi8(x, last);
        let x = _mm512_add_epi8(x, _mm512_maskz_shuffle_i64x2::<0b10_01_00_00>(0b1111_1100, t, t));
        let t = _mm512_shuffle_epi8(x, last);
        let x = _mm512_add_epi8(x, _mm512_maskz_shuffle_i64x2::<0b01_00_00_00>(0b1111_0000, t, t));
        let x = _mm512_add_epi8(x, depth);
        depth = _mm512_permutexvar_epi8(splat(63), x);
        deepest = _mm512_max_epu8(deepest, x);
        // Only at the end that is nothing.
        bad |= _mm512_mask_test_epi8_mask(_mm512_testn_epi8_mask(x, x), next, next);
        // The members, by their colons.
        let colon = is(k, b':');
        // (A list that ends after its first delimiter can have something in it.)
        let blank_next = blank >> 1 | ((idx.add(i + 64).read().wrapping_add(1) == *idx.add(i + 65)) as u64) << 63;
        let then = _mm512_maskz_permutexvar_epi8(blank_next | !is(later, b']'), later, table(&TABLES.then));
        let types = _mm512_add_epi8(_mm512_permutexvar_epi8(next, table(&TABLES.begin)), then);
        let types = _mm512_permutexvar_epi8(types, table(&TABLES.types));
        let put = |to: *mut u8, v: __m512i| _mm256_storeu_si256(to as *mut _, _mm512_castsi512_si256(_mm512_maskz_compress_epi8(colon, v)));
        put(to_types.add(n), types);
        put(to_levels.add(n), x);
        put(to_befores.add(n), before);
        let c = _mm512_cvtepu8_epi16(_mm512_castsi512_si256(_mm512_maskz_compress_epi8(colon, ident)));
        if LONG {
            let base = _mm512_set1_epi32(i as i32);
            _mm512_storeu_si512(long.add(n) as *mut _, _mm512_add_epi32(_mm512_cvtepu16_epi32(_mm512_castsi512_si256(c)), base));
            _mm512_storeu_si512(
                long.add(n + 16) as *mut _,
                _mm512_add_epi32(_mm512_cvtepu16_epi32(_mm512_extracti64x4_epi64::<1>(c)), base),
            );
        } else {
            _mm512_storeu_si512(&mut at!(q, colons, u16, n) as *mut u16 as *mut _, _mm512_add_epi16(c, base));
            base = _mm512_add_epi16(base, _mm512_set1_epi16(64));
        }
        n += colon.count_ones() as usize;
        // The brackets: how deep, and what has to be the same for both of a pair. That is what kind they are, and
        // whether the value they are around belongs to a key.
        let bracket = _mm512_test_epi8_mask(step, step);
        let close = _mm512_movepi8_mask(step);
        let key_before = is(before, b':');
        let member = _mm512_mask_test_epi8_mask(close, bit, splat(KEY_COMMA | END_CURLY)) | key_before & !close;
        let (open_curly, curly_later) = (is(k, b'{'), is(later, b'{'));
        // (Structs in lists that are empty aren't in the list of members, and something else among structs in a list
        // would go unnoticed. So this isn't the way to read such messages.)
        bad |= open_curly & is(next, b'}') & !key_before | is(k, b'}') & is(next, b',') & !(key_later | curly_later);
        // A struct is the value of a key or in a list that is, as nobody says what those are that are deeper in lists.
        let (list, first) = (is(k, b'[') & (key_before | (i == 1) as u64), is(k, b',') & !is(before, b'}'));
        bad |= is(next, b'{') & (first | is(k, b'[') & !list);
        let level = _mm512_mask_sub_epi8(x, close, x, step);
        let level = _mm512_add_epi8(level, level);
        let level = _mm512_mask_sub_epi8(level, member, level, splat(0xFF));
        let curly = _mm512_mask_test_epi8_mask(bracket, k, splat(0x20));
        let side = _mm512_mask_sub_epi8(_mm512_add_epi8(level, level), curly, _mm512_add_epi8(level, level), splat(0xFF));
        _mm512_storeu_si512(sides.add(brackets) as *mut _, _mm512_maskz_compress_epi8(bracket, side));
        brackets += bracket.count_ones() as usize;
        if STRICT {
            // (Anything else before text is a colon or a curly bracket, or what comes after that is a key.)
            loose.add(i / 64).write((is(k, b',') | is(k, b'[')) & !(blank | is(next, b':')));
        }
        i += 64;
    }
    let deep = _mm512_cmpgt_epu8_mask(deepest, splat(DEEPEST as u8)) | _mm512_test_epi8_mask(depth, depth);
    if unlikely(bad | deep != 0 || *idx.add(1) != 0) {
        return None;
    }
    // (What comes after the last one isn't in any list.)
    _mm512_storeu_si512(to_levels.add(n) as *mut _, _mm512_setzero_si512());
    pairs(sides, l.sorted.as_mut_ptr(), brackets).then_some(n)
}

/// Checks that both of each pair of brackets are alike. All are closed.
#[inline(always)]
unsafe fn pairs(sides: *mut u8, out: *mut u8, count: usize) -> bool {
    _mm512_storeu_si512(sides.add(count) as *mut _, _mm512_setzero_si512());
    // Those of one level, side by side.
    let (mut n, mut level) = (0, splat(4));
    while n < count {
        let mut i = 0;
        while i < count {
            let v = load(sides.add(i));
            let m = _mm512_cmpeq_epi8_mask(_mm512_and_si512(v, splat(0xFC)), level);
            _mm512_storeu_si512(out.add(n) as *mut _, _mm512_maskz_compress_epi8(m, v));
            n += m.count_ones() as usize;
            i += 64;
        }
        level = _mm512_add_epi8(level, splat(4));
    }
    let mut bad = 0;
    let mut i = 0;
    while i < count {
        let v = load(out.add(i));
        bad |= _mm512_cmpneq_epi16_mask(_mm512_and_si512(v, _mm512_set1_epi16(0xFF)), _mm512_srli_epi16::<8>(v));
        i += 64;
    }
    bad == 0
}

/// Finds out what each of `n` members is. Their entries are counted from `idx`.
#[inline(never)]
unsafe fn walk(cx: &Cx, idx: *const u32, n: usize) -> bool {
    let buf = cx.buf;
    let q = cx.queue;
    let mut m = 0;
    while m < n {
        let c = at!(q, colons, u16, m) as usize;
        let level = at!(q, levels, u8, m) as usize;
        let p = *idx.add(c - 1) as usize;
        let len = (*idx.add(c)).wrapping_sub(p as u32);
        let obj = at!(q, structs, *const Struct, level);
        let key = _bzhi_u64((buf.wrapping_add(p + 1) as *const u64).read_unaligned(), len.wrapping_mul(8).wrapping_sub(8));
        let slot = (*obj).hash.slot(_mm_crc32_u64(len as u64, key) as u32);
        let mut d = Struct::slots(obj).byte_add(64 * slot);
        let text = _mm256_loadu_si256(buf.wrapping_add(p + 1) as *const _);
        let differs = _mm256_cmpneq_epi8_mask(text, _mm256_load_si256((*d).lit.as_ptr() as *const _)) & (*d).mask;
        if unlikely(differs != 0) {
            d = other(cx, idx.add(c - 1), obj, d);
            if d.is_null() {
                return false;
            }
        }
        at!(q, lanes, u8, m) = *(*d).lanes.get_unchecked(at!(q, types, u8, m) as usize);
        at!(q, spans, u64, m) = span(idx.add(c));
        at!(q, descs, *const Flow, m) = d;
        // What is in it one or two levels further down is of this kind.
        (ptr::addr_of_mut!(at!(q, structs, *const Struct, level + 1)) as *mut __m128i).write_unaligned(_mm_set1_epi64x((*d).target as i64));
        // Which struct this is in.
        let last = at!(q, owner_at, u32, level);
        let owner = core::hint::select_unpredictable(at!(q, befores, u8, m) == b'{', m as u32, last);
        at!(q, owner_at, u32, level) = owner;
        at!(q, owners, u16, m) = owner as u16;
        at!(q, sums, u64, owner as usize) = at!(q, sums, u64, owner as usize).wrapping_add((*d).mark);
        m += 1;
    }
    true
}
/// For a key that isn't the one it was taken for. Null if it isn't a key.
#[cold]
#[inline(never)]
unsafe fn other(cx: &Cx, kp: *const u32, obj: *const Struct, d: *const Flow) -> *const Flow {
    if (*obj).info.is_null() {
        // (Nothing is known about this one, except that every key is a string.)
        return ptr::null();
    }
    let names = &mut **(*(*(*obj).info).names.get()).as_mut().unwrap_unchecked();
    // Long ones aren't compared as a whole.
    if (*d).lit[0] == LONG_KEY && names.is_long(cx, kp, d.offset_from(Struct::slots(obj)) as usize) {
        return d;
    }
    match cx.slow_key(kp, names) {
        Some(i) if names.slots[i] != NO_SLOT => Struct::slots(obj).add(names.slots[i] as usize),
        // (An unusual key can only be that of a field in a message that isn't read in this way.)
        Some(_) => &(*(*obj).nothing).unknown,
        None => ptr::null(),
    }
}

/// Whether nothing is missing in a struct, and nothing is there twice.
#[inline(always)]
unsafe fn wrong(required: u64, sum: u64) -> u64 {
    required & !sum | (sum << 16).count_ones() as u64 ^ sum >> 48
}

/// What is known about a message of which one part has been read, to read the next.
struct Part {
    /// The first member of this part and the one after the last, among how many.
    from: usize,
    to: usize,
    all: usize,
    /// Structs up to this level go on in the next part.
    open: usize,
}
impl Part {
    /// Whether a struct that begins with this member goes on in the next part.
    #[inline(always)]
    unsafe fn goes_on(&self, q: *mut Queue, first: usize) -> bool {
        let level = at!(q, levels, u8, first) as usize;
        level <= self.open && at!(q, owner_at, u32, level) as usize == first
    }
}

/// Reads a message that is made of structs, if everything about it is as usual. None if it isn't. Then this has to be
/// done in another way. What is at `out` is valid in any case.
#[inline(always)]
pub(crate) unsafe fn read(cx: &Cx, links: &mut Links, root: Root, whole: &Whole, out: *mut u8) -> Option<bool> {
    if likely(cx.entries <= 2 * PART) {
        if cx.strict {
            read_strictly(cx, links, root, whole, out)
        } else {
            read_as::<false, false>(cx, links, root, whole, out)
        }
    } else {
        read_long(cx, links, root, whole, out)
    }
}
#[inline(never)]
unsafe fn read_strictly(cx: &Cx, links: &mut Links, root: Root, whole: &Whole, out: *mut u8) -> Option<bool> {
    read_as::<true, false>(cx, links, root, whole, out)
}
#[inline(never)]
unsafe fn read_long(cx: &Cx, links: &mut Links, root: Root, whole: &Whole, out: *mut u8) -> Option<bool> {
    if cx.strict {
        read_as::<true, true>(cx, links, root, whole, out)
    } else {
        read_as::<false, true>(cx, links, root, whole, out)
    }
}
#[inline(always)]
unsafe fn read_as<const STRICT: bool, const LONG: bool>(
    cx: &Cx,
    links: &mut Links,
    root: Root,
    whole: &Whole,
    out: *mut u8,
) -> Option<bool> {
    let all = members::<STRICT, LONG>(cx, links)?;
    if unlikely(all == 0) {
        return None;
    }
    let q = cx.queue;
    links.others.clear();
    links.lists.clear();
    links.direct = false;
    // (What is written long before it is read again doesn't have to be waited for then.)
    copy(whole.start(), out, whole.size);
    let dst = out.add(whole.at);
    let mut required = 0;
    match root {
        Root::Struct(s) => {
            at!(q, structs, *const Struct, 1) = s;
            required = (*s).required;
        }
        Root::List(s, _) => {
            // (Nothing is in the list itself.)
            at!(q, structs, *const Struct, 1) = &(*(*s).nothing).object;
            at!(q, structs, *const Struct, 2) = s;
        }
    }
    if LONG {
        for level in 0..DEEPEST + 3 {
            at!(q, owner_at, u32, level) = (EARLIER + level) as u32;
            at!(q, sums, u64, EARLIER + level) = 0;
            at!(q, needs, u64, EARLIER + level) = 0;
        }
    }
    let mut part = Part { from: 0, to: all, all, open: 0 };
    let mut idx = cx.idx;
    loop {
        if LONG {
            idx = cx.idx.add(take(q, links, &mut part));
        }
        let n = part.to - part.from;
        // (Always as many as a small message has at most, so that there is less to predict.)
        let mut i = 0;
        loop {
            for j in 0..8 {
                _mm512_storeu_si512(&mut at!(q, sums, u64, i + 8 * j) as *mut u64 as *mut _, _mm512_setzero_si512());
            }
            i += 64;
            if i >= n {
                break;
            }
        }
        if !walk(cx, idx, n) {
            return None;
        }
        end(q, n);
        let (mut bad, mut elements) = (0, 0);
        if part.from == 0 {
            if let Root::List(_, make) = root {
                // As if it was the value of a member before the first one.
                let list = structs::<LONG>(cx, links, &part, 0, 0, &*make, &mut elements, &mut bad);
                (*make).list.put(dst, list);
            } else {
                at!(q, bases, *mut u8, 0) = dst;
                begins::<LONG>(q, &part, 0, required, &mut bad);
            }
        }
        if !make::<LONG>(cx, links, &part, n, elements, bad) {
            return None;
        }
        places(cx, n);
        if !lists::<STRICT>(cx, links, idx, n) {
            return Some(false);
        }
        if !LONG {
            if let Some(sig) = links.learn.take_if(|_| links.others.is_empty() && !links.direct) {
                let count = if STRICT { list_loose(cx, links) } else { 0 };
                let loose = std::slice::from_raw_parts(links.list.as_ptr(), count).to_vec();
                super::same::learn(cx, sig, super::same::Made { whole, out, members: n, loose });
            }
        }
        if !cx.settle() {
            return Some(false);
        }
        if unlikely(links.others.len() != 0) && !others(cx, links) {
            return Some(false);
        }
        if !LONG || part.to == all {
            break;
        }
        carry(q, &mut part);
    }
    if STRICT {
        // Everything that nobody wants has to be right as well.
        return Some(rest(cx, links));
    }
    Some(true)
}

/// Gets the next part of a long message. Its entries are counted from the one that is returned.
#[inline(never)]
unsafe fn take(q: *mut Queue, l: &mut Links, part: &mut Part) -> usize {
    let from = part.from;
    let colons = l.colons.as_ptr();
    let base = *colons.add(from) as usize - 1;
    let mut to = part.all.min(from + PART);
    // (Entries are counted with 16 bits.)
    while *colons.add(to - 1) as usize - base > u16::MAX as usize {
        to -= 1;
    }
    let levels = l.levels.as_ptr();
    let befores = l.befores.as_ptr();
    // The first member of a struct has to be in the same part as the one it is the value of.
    while to < part.all && *befores.add(to) == b'{' && *levels.add(to) > *levels.add(to - 1) {
        to -= 1;
    }
    part.to = to;
    part.open = if to == part.all { 0 } else { *levels.add(to) as usize - (*befores.add(to) == b'{') as usize };
    let n = to - from;
    let mut i = 0;
    while i < n {
        _mm512_storeu_si512(&mut at!(q, levels, u8, i) as *mut u8 as *mut _, load(levels.add(from + i)));
        _mm512_storeu_si512(&mut at!(q, befores, u8, i) as *mut u8 as *mut _, load(befores.add(from + i)));
        _mm512_storeu_si512(&mut at!(q, types, u8, i) as *mut u8 as *mut _, load(l.types.as_ptr().add(from + i)));
        for j in 0..4 {
            let c = _mm512_loadu_si512(colons.add(from + i + 16 * j) as *const _);
            _mm256_storeu_si256(
                &mut at!(q, colons, u16, i + 16 * j) as *mut u16 as *mut _,
                _mm512_cvtepi32_epi16(_mm512_sub_epi32(c, _mm512_set1_epi32(base as i32))),
            );
        }
        i += 64;
    }
    _mm512_storeu_si512(&mut at!(q, levels, u8, n) as *mut u8 as *mut _, _mm512_setzero_si512());
    base
}
/// After a part has been read: makes everything about structs that go on in the next one independent of it.
#[inline(never)]
unsafe fn carry(q: *mut Queue, part: &mut Part) {
    for level in 1..=part.open {
        let (from, to) = (at!(q, owner_at, u32, level) as usize, EARLIER + level);
        at!(q, bases, *mut u8, to) = at!(q, bases, *mut u8, from);
        at!(q, sums, u64, to) = at!(q, sums, u64, from);
        at!(q, needs, u64, to) = at!(q, needs, u64, from);
        at!(q, owner_at, u32, level) = to as u32;
    }
    for level in part.open + 1..DEEPEST + 3 {
        at!(q, owner_at, u32, level) = (EARLIER + level) as u32;
        at!(q, sums, u64, EARLIER + level) = 0;
        at!(q, needs, u64, EARLIER + level) = 0;
    }
    part.from = part.to;
}

/// Notes what a struct needs that begins with this member, and checks whether it has that, or if it isn't over yet
/// only that there is nothing twice.
#[inline(always)]
unsafe fn begins<const LONG: bool>(q: *mut Queue, part: &Part, first: usize, required: u64, bad: &mut u64) {
    let mut now = required;
    if LONG {
        at!(q, needs, u64, first) = required;
        if unlikely(part.goes_on(q, first)) {
            now = 0;
        }
    }
    *bad |= wrong(now, at!(q, sums, u64, first));
}

/// Makes the structs in a list, which are the value of a member at `level`. Their members begin at `from`. Adds them
/// to the elements that are to be filled in, and returns where they are and how many there are in the whole list.
#[inline(always)]
unsafe fn structs<const LONG: bool>(
    cx: &Cx,
    links: &mut Links,
    part: &Part,
    from: usize,
    level: u8,
    make: &Make,
    elements: &mut usize,
    bad: &mut u64,
) -> (*mut u8, usize) {
    let q = cx.queue;
    let first = *elements;
    let over = find(q, from, level, elements);
    let here = *elements - first;
    let mut n = here;
    let mut goes_on = false;
    if LONG && unlikely(part.from + over == part.to && part.to != part.all) {
        // How many more there are.
        n += count(links, part.to, level);
        goes_on = links.levels.as_ptr().add(part.to).read() > level;
    }
    let mem = room(cx, make, n);
    if unlikely(mem.is_null()) {
        // This can't be borrowed from the parser. (The others are made all the same, so that they are dropped.)
        (*bad, *elements) = (1, first);
        return (mem, 0);
    }
    add_elements(q, make, mem, first, here);
    if LONG && goes_on {
        // (So that all of them can be dropped if something is wrong.)
        for i in here..n {
            copy(make.empty, mem.add(i * make.size), make.size);
        }
        links.lists.push((level, mem.add(here * make.size), make));
    }
    (mem, n)
}
/// Finds the first members of the structs in a list that is the value of a member at `level`, from a certain member on.
/// Adds them to the elements that are to be filled in. Returns the first member that isn't in the list.
#[inline(always)]
unsafe fn find(q: *mut Queue, from: usize, level: u8, elements: &mut usize) -> usize {
    let mut j = from;
    loop {
        let v = load(&at!(q, levels, u8, j));
        let out = _mm512_cmple_epu8_mask(v, splat(level));
        let set = _mm512_mask_cmpeq_epi8_mask(is(load(&at!(q, befores, u8, j)), b'{'), v, splat(level + 2)) & _blsmsk_u64(out);
        let all = _mm512_maskz_compress_epi8(set, load(IDENT.as_ptr()));
        let to = &mut at!(q, elements, u16, *elements) as *mut u16;
        let base = _mm512_set1_epi16(j as i16);
        _mm512_storeu_si512(to as *mut _, _mm512_add_epi16(_mm512_cvtepu8_epi16(_mm512_castsi512_si256(all)), base));
        if unlikely(set.count_ones() > 32) {
            _mm512_storeu_si512(to.add(32) as *mut _, _mm512_add_epi16(_mm512_cvtepu8_epi16(_mm512_extracti64x4_epi64::<1>(all)), base));
        }
        *elements += set.count_ones() as usize;
        if likely(out != 0) {
            return j + out.trailing_zeros() as usize;
        }
        j += 64;
    }
}
/// Notes where structs in a list go.
#[inline(always)]
unsafe fn add_elements(q: *mut Queue, make: &Make, mem: *mut u8, first: usize, n: usize) {
    let steps = _mm512_mullo_epi64(_mm512_setr_epi64(0, 1, 2, 3, 4, 5, 6, 7), _mm512_set1_epi64(make.size as i64));
    let mut e = 0;
    loop {
        let to = _mm512_add_epi64(_mm512_set1_epi64(mem.wrapping_add(e * make.size) as i64), steps);
        _mm512_storeu_si512(&mut at!(q, element_at, *mut u8, first + e) as *mut *mut u8 as *mut _, to);
        _mm512_storeu_si512(
            &mut at!(q, element_make, *const Make, first + e) as *mut *const Make as *mut _,
            _mm512_set1_epi64(make as *const Make as i64),
        );
        e += 8;
        if likely(e >= n) {
            break;
        }
    }
}
/// How many structs there are from this member on in a list that is the value of one at `level`.
#[inline(never)]
unsafe fn count(l: &Links, from: usize, level: u8) -> usize {
    let (mut n, mut i) = (0, from);
    loop {
        let v = load(l.levels.as_ptr().add(i));
        let out = _mm512_cmple_epu8_mask(v, splat(level));
        let set = _mm512_mask_cmpeq_epi8_mask(is(load(l.befores.as_ptr().add(i)), b'{'), v, splat(level + 2)) & _blsmsk_u64(out);
        n += set.count_ones() as usize;
        if out != 0 {
            return n;
        }
        i += 64;
    }
}

/// Makes all structs and lists of structs that are inside others.
#[inline(never)]
unsafe fn make<const LONG: bool>(cx: &Cx, links: &mut Links, part: &Part, n: usize, mut elements: usize, mut bad: u64) -> bool {
    let q = cx.queue;
    let makes = (*cx.reg).flow.makes.as_ptr();
    // Lists of structs, and structs.
    let orders = [ptr::addr_of_mut!((*q).order).cast::<u16>(), ptr::addr_of_mut!((*q).split).cast::<u16>()];
    let mut counts = [0; 2];
    let (mut special, mut nested) = (0u64, 0u64);
    let mut i = 0;
    while i < n {
        let v = load(&at!(q, lanes, u8, i));
        let base = _mm512_set1_epi16(i as i16);
        special |= is(v, BAD);
        nested |= is(v, NESTED);
        for (k, lane) in [STRUCTS, STRUCT].into_iter().enumerate() {
            let set = is(v, lane);
            let all = _mm512_maskz_compress_epi8(set, load(IDENT.as_ptr()));
            let to = orders[k].add(counts[k]);
            _mm512_storeu_si512(to as *mut _, _mm512_add_epi16(_mm512_cvtepu8_epi16(_mm512_castsi512_si256(all)), base));
            if unlikely(set.count_ones() > 32) {
                _mm512_storeu_si512(
                    to.add(32) as *mut _,
                    _mm512_add_epi16(_mm512_cvtepu8_epi16(_mm512_extracti64x4_epi64::<1>(all)), base),
                );
            }
            counts[k] += set.count_ones() as usize;
        }
        i += 64;
    }
    if unlikely(special != 0) {
        return false;
    }
    links.nested = nested != 0;
    if LONG {
        // Structs from earlier parts that are over now.
        for level in 1..DEEPEST + 3 {
            if level > part.open || at!(q, owner_at, u32, level) as usize != EARLIER + level {
                bad |= wrong(at!(q, needs, u64, EARLIER + level), at!(q, sums, u64, EARLIER + level));
            } else {
                bad |= wrong(0, at!(q, sums, u64, EARLIER + level));
            }
        }
        if part.from != 0 {
            more_structs(q, links, part, &mut elements);
        }
    }
    // What is in lists doesn't depend on where those are. So they come first.
    let lists = Tokens { order: orders[0], n: counts[0] };
    for (k, i) in lists.enumerate() {
        let make = &*makes.add((*at!(q, descs, *const Flow, i)).make as usize);
        let level = at!(q, levels, u8, i);
        at!(q, lists, (*mut u8, usize), k) = structs::<LONG>(cx, links, part, i + 1, level, make, &mut elements, &mut bad);
    }
    for e in 0..elements {
        let first = at!(q, elements, u16, e) as usize;
        let (to, make) = (at!(q, element_at, *mut u8, e), &*at!(q, element_make, *const Make, e));
        at!(q, bases, *mut u8, first) = to;
        begins::<LONG>(q, part, first, make.required, &mut bad);
        copy(make.empty, to, make.size);
    }
    // (An empty one is like one that has its first member here, and nothing was ever added up for that.)
    const NOWHERE: usize = ROOM + 63;
    at!(q, sums, u64, NOWHERE) = 0;
    at!(q, levels, u8, NOWHERE) = u8::MAX;
    for i in (Tokens { order: orders[1], n: counts[1] }) {
        let d = at!(q, descs, *const Flow, i);
        let make = &*makes.add((*d).make as usize);
        let field = at!(q, bases, *mut u8, at!(q, owners, u16, i) as usize).add((*d).off as usize);
        _mm_mask_storeu_epi8(field.add(make.at as usize) as *mut i8, make.mask as u16, _mm_cvtsi64_si128(make.word as i64));
        let empty = at!(q, types, u8, i) as usize == EMPTY_OBJECT;
        let first = core::hint::select_unpredictable(empty, NOWHERE, i + 1);
        at!(q, bases, *mut u8, first) = field.add(make.inner as usize);
        begins::<LONG>(q, part, first, make.required, &mut bad);
    }
    for (k, i) in lists.enumerate() {
        let d = at!(q, descs, *const Flow, i);
        let make = &*makes.add((*d).make as usize);
        let field = at!(q, bases, *mut u8, at!(q, owners, u16, i) as usize).add((*d).off as usize);
        make.list.put(field, at!(q, lists, (*mut u8, usize), k));
    }
    bad == 0
}

/// Goes on with the lists of structs that began in an earlier part.
#[inline(never)]
unsafe fn more_structs(q: *mut Queue, links: &mut Links, part: &Part, elements: &mut usize) {
    for (level, mem, make) in mem::take(&mut links.lists) {
        let first = *elements;
        let over = find(q, 0, level, elements);
        let here = *elements - first;
        let mem = mem.wrapping_add(here * (*make).size);
        add_elements(q, &*make, mem.wrapping_sub(here * (*make).size), first, here);
        if part.from + over == part.to && part.to != part.all && links.levels.as_ptr().add(part.to).read() > level {
            links.lists.push((level, mem, make));
        }
    }
}

/// Memory for `n` structs in a list.
#[inline(always)]
unsafe fn room(cx: &Cx, make: &Make, n: usize) -> *mut u8 {
    let bytes = n * make.size;
    if make.list.owned {
        // As `Vec` does it.
        let layout = std::alloc::Layout::from_size_align_unchecked(bytes, make.align + 1);
        let p = std::alloc::alloc(layout);
        if unlikely(p.is_null()) {
            std::alloc::handle_alloc_error(layout);
        }
        return p;
    }
    if unlikely(cx.room.is_null()) {
        return ptr::null_mut();
    }
    let room = &mut *cx.room;
    let at = (room.next + make.align) & !make.align;
    if likely(at + bytes <= room.end) {
        room.next = at + bytes;
        return at as *mut u8;
    }
    // (Nothing needs to be aligned to more than this but what isn't here.)
    let p = cx.lend::<u128>(bytes.div_ceil(16) + make.align / 16);
    ((p as usize + make.align) & !make.align) as *mut u8
}
/// Copies an empty struct, of at least one byte.
#[inline(always)]
pub(crate) unsafe fn copy(from: *const u8, to: *mut u8, size: usize) {
    // All but the last 1 to 64 bytes.
    let most = (size - 1) & !63;
    let (from, to) = (from.add(most), to.add(most));
    let mut i = most.wrapping_neg();
    while i != 0 {
        _mm512_storeu_si512(to.wrapping_add(i) as *mut _, load(from.wrapping_add(i)));
        i = i.wrapping_add(64);
    }
    _mm512_mask_storeu_epi8(to as *mut i8, _bzhi_u64(!0, (size - most) as u32), load(from));
}

/// Finds out where all scalars and lists of scalars go.
#[inline(never)]
unsafe fn places(cx: &Cx, n: usize) {
    let q = cx.queue;
    // (What comes after the last one is looked at as well.)
    (ptr::addr_of_mut!(at!(q, descs, *const Flow, n)) as *mut [*const Flow; 8]).write([at!(q, descs, *const Flow, 0); 8]);
    (ptr::addr_of_mut!(at!(q, owners, u16, n)) as *mut [u16; 8]).write_unaligned([0; 8]);
    let mut i = 0;
    while i < n {
        let d = _mm512_loadu_si512(&at!(q, descs, u64, i) as *const u64 as *const _);
        let off = _mm512_cvtepu32_epi64(_mm512_i64gather_epi32::<1>(d, mem::offset_of!(Flow, off) as *const i32));
        let owner = _mm512_cvtepu16_epi64(_mm_loadu_si128(&at!(q, owners, u16, i) as *const u16 as *const _));
        let base = _mm512_i64gather_epi64::<8>(owner, ptr::addr_of!((*q).bases) as *const i64);
        _mm512_storeu_si512(&mut at!(q, dsts, u64, i) as *mut u64 as *mut _, _mm512_add_epi64(base, off));
        i += 8;
    }
}

/// Puts the elements of lists of scalars into the queue, and lists what has to be read in another way.
#[inline(never)]
unsafe fn lists<const STRICT: bool>(cx: &Cx, links: &mut Links, idx: *const u32, n: usize) -> bool {
    let q = cx.queue;
    let makes = (*cx.reg).flow.makes.as_ptr();
    if unlikely(links.nested) {
        for i in pick(q, n, NESTED) {
            let make = &*makes.add((*at!(q, descs, *const Flow, i)).make as usize);
            let kp = idx.add(at!(q, colons, u16, i) as usize + 1);
            links.others.push((kp, at!(q, dsts, *mut u8, i), make.info));
        }
    }
    let mut cur = n;
    let mut which = pick(q, n, LIST_LANE);
    while let Some(i) = which.next() {
        let make = &*makes.add((*at!(q, descs, *const Flow, i)).make as usize);
        let kp = idx.add(at!(q, colons, u16, i) as usize + 1);
        let to = at!(q, dsts, *mut u8, i);
        let mut count = 0;
        if likely(make.lent) {
            if let Some(n) = many::lend(cx, kp, cur, to, make.elements) {
                count = n;
                cur += n;
            }
        }
        if unlikely(count == 0) {
            cx.queued.set(cur);
            let end = (make.walk)(cx.as_static(), kp, to, make.elements as *const u8).0;
            if end.is_null() {
                return false;
            }
            count = end.offset_from(kp) as usize - 1;
            links.direct |= cx.queued.get() != cur + count;
            cur = cx.queued.get();
        }
        if STRICT {
            // These are looked at anyway.
            forget(links, kp.offset_from(cx.idx) as usize, count);
        }
        if unlikely(cur > ROOM - LIST - 16) {
            // Everything that is known so far has to go first. (That needs the memory where the rest is listed.)
            let left = ptr::addr_of_mut!((*q).elements).cast::<u16>();
            // (They may be there already.)
            ptr::copy(which.order, left, which.n);
            which.order = left;
            cx.queued.set(cur);
            if !cx.settle() {
                return false;
            }
            ptr::addr_of_mut!((*q).lanes).cast::<u8>().write_bytes(NONE, n);
            end(q, n);
            cur = n;
        }
    }
    cx.queued.set(cur);
    true
}
/// The scalars after `n` entries from this one on don't have to be looked at again.
#[inline(always)]
unsafe fn forget(links: &mut Links, entry: usize, n: usize) {
    let mut from = entry - 1;
    let mut n = n;
    loop {
        let p = (links.loose.as_mut_ptr() as *mut u8).add(from / 8) as *mut u64;
        p.write_unaligned(p.read_unaligned() & !(_bzhi_u64(!0, n.min(56) as u32) << (from % 8)));
        if likely(n <= 56) {
            return;
        }
        (from, n) = (from + 56, n - 56);
    }
}
/// Reads values that aren't structs, or lists of structs or scalars. The queue is empty.
#[cold]
#[inline(never)]
unsafe fn others(cx: &Cx, links: &mut Links) -> bool {
    for (kp, to, info) in mem::take(&mut links.others) {
        cx.limit.set(kp.add(BATCH));
        let end = ((*info).walk.get().unwrap_unchecked())(cx.as_static(), kp, to, info as *const u8).0;
        if end.is_null() || !cx.settle() {
            return false;
        }
        if cx.strict {
            forget(links, kp.offset_from(cx.idx) as usize, end.offset_from(kp) as usize - 1);
        }
    }
    true
}
/// Checks all numbers in lists that nobody wants, and all strings.
#[inline(never)]
unsafe fn rest(cx: &Cx, links: &mut Links) -> bool {
    let n = list_loose(cx, links);
    let fine = check_plain(cx, links.list.as_mut_ptr(), n) && (!cx.any_backslash || super::skip::all_escapes_ok(cx));
    if unlikely(!fine) {
        cx.fail(crate::de::ErrorKind::BadValue, 0);
    }
    fine
}
/// Lists the entries after all strings and numbers in lists that nobody wants. Returns how many there are.
#[inline(always)]
unsafe fn list_loose(cx: &Cx, links: &mut Links) -> usize {
    let list = links.list.as_mut_ptr();
    let mut n = 0;
    let iota = _mm512_cvtepu8_epi32(_mm512_castsi512_si128(load(IDENT.as_ptr())));
    for w in 0..cx.entries.div_ceil(64) {
        let mut m = *links.loose.as_ptr().add(w);
        // The entry after each.
        let mut at = 64 * w as i32 + 2;
        while m != 0 {
            let some = m as u16;
            _mm512_storeu_si512(list.add(n) as *mut _, _mm512_maskz_compress_epi32(some, _mm512_add_epi32(iota, _mm512_set1_epi32(at))));
            n += some.count_ones() as usize;
            (m, at) = (m >> 16, at + 16);
        }
    }
    n
}
/// Checks those before the entries in a list that aren't strings. (Those are only known to be complete.)
#[cold]
#[inline(never)]
pub(crate) unsafe fn check_loose(cx: &Cx, entries: &[u32]) -> bool {
    // (There are fewer than `MOST`.)
    let list = ptr::addr_of_mut!((*cx.queue).needs).cast::<u32>();
    ptr::copy_nonoverlapping(entries.as_ptr(), list, entries.len());
    check_plain(cx, list, entries.len())
}
#[inline(always)]
unsafe fn check_plain(cx: &Cx, list: *mut u32, n: usize) -> bool {
    let (mut left, mut i) = (0, 0);
    while i < n {
        let some = _bzhi_u32(0xFFFF, (n - i).min(16) as u32) as u16;
        let v = _mm512_maskz_loadu_epi32(some, list.add(i) as *const i32);
        let before = _mm512_mask_i32gather_epi32::<4>(v, some, v, cx.idx.sub(1) as *const i32);
        let c = _mm512_mask_i32gather_epi32::<1>(v, some, before, cx.buf.add(1) as *const i32);
        let plain = _mm512_mask_cmpneq_epi32_mask(some, _mm512_and_si512(c, _mm512_set1_epi32(0xFF)), _mm512_set1_epi32(b'"' as i32));
        _mm512_storeu_si512(list.add(left) as *mut _, _mm512_maskz_compress_epi32(plain, v));
        left += plain.count_ones() as usize;
        i += 16;
    }
    super::skip::numbers(cx, list, list.add(left))
}
