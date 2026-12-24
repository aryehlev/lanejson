//! Messages that have the same structure as an earlier one.
//!
//! Many messages only differ in their values from others: they have the same keys in the same order, and lists of the
//! same length. Then what is made of them only differs in those as well. So once there were two with the same structure,
//! a copy of what is made is kept, as it is before the first value is put into it. With it comes a list of all values:
//! where they are in the message and where they go. For the next message like that all there is to do is to check its
//! keys, to copy this, and to convert the values. Those of one type are next to each other in the list, so there is
//! nothing to find out and hardly anything to predict.
//!
//! What the structure of a message is comes from the scan: which brackets, commas and colons there are, whether there
//! is something before each, and for keys how long that is.

use crate::arch::many;
use crate::de::{likely, unlikely, Cx};
use crate::queue::*;
use crate::schema::*;
use core::arch::x86_64::*;
use std::mem;
use std::ptr;

/// This is only done for messages with fewer entries than that.
pub(crate) const MOST: usize = 64 * BLOCKS;
const BLOCKS: usize = 2;
/// And only if they aren't longer than that.
pub(crate) const LONGEST: usize = 2048;
/// Structures that are kept, in sets of four.
const SETS: usize = 64;
/// Structures that are counted, by a part of their hash.
const SEEN: usize = 1024;
/// How often there has to be one before it is kept, among that many messages. (What there is to do for that takes as long as
/// reading a dozen of them.)
const OFTEN: u8 = 4;
const AMONG: u32 = 1024;
/// Lists with memory of their own that there can be in one message.
const OWNED: usize = 14;
/// Different keys in all structures that are kept, before everything begins anew. (Some messages have random ones.)
const KEYS: usize = 1024;

#[inline(always)]
unsafe fn load<T>(p: *const T) -> __m512i {
    _mm512_loadu_si512(p as *const _)
}

/// The structure of a message: all entries, and what is before each.
#[derive(Clone, Copy)]
pub(crate) struct Signature {
    kinds: [__m512i; BLOCKS],
    lens: [__m512i; BLOCKS],
    hash: u32,
}
impl Signature {
    #[inline(always)]
    unsafe fn of(cx: &Cx) -> Signature {
        #[repr(C, align(64))]
        struct Constants {
            /// How much of a length is of interest: all for a key, otherwise only whether it is more than nothing.
            most: [u8; 64],
            weights: [[i8; 64]; 4],
        }
        static C: Constants = {
            let mut c = Constants { most: [2; 64], weights: [[0; 64]; 4] };
            c.most[0] = 0;
            c.most[(b':' & 63) as usize] = 255;
            let (mut i, mut x) = (0, 0x9E37_79B9_7F4A_7C15u64);
            while i < 256 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                c.weights[i / 64][i % 64] = (x >> 40) as i8 | 1;
                i += 1;
            }
            c
        };
        // (Up to MOST entries there always are zeros after the last one.)
        let part = |b: usize| {
            let k = load(cx.kinds.add(1 + 64 * b));
            let n = |j: usize| {
                let p = cx.idx.add(64 * b + 16 * j);
                _mm512_cvtusepi32_epi8(_mm512_sub_epi32(load(p.add(1)), load(p)))
            };
            let half = |j: usize| _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(n(j)), n(j + 1));
            let n = _mm512_inserti64x4::<1>(_mm512_castsi256_si512(half(0)), half(2));
            (k, _mm512_min_epu8(n, _mm512_permutexvar_epi8(k, load(C.most.as_ptr()))))
        };
        let ((k0, n0), (k1, n1)) = (part(0), part(1));
        let times = |v, i: usize| _mm512_maddubs_epi16(v, load(C.weights[i].as_ptr()));
        let sum = _mm512_add_epi16(_mm512_add_epi16(times(k0, 0), times(n0, 1)), _mm512_add_epi16(times(k1, 2), times(n1, 3)));
        let sum = _mm512_reduce_add_epi32(_mm512_madd_epi16(sum, _mm512_loadu_si512(C.weights[0].as_ptr() as *const _)));
        let hash = (sum as u32).wrapping_mul(0x9E37_79B1);
        Signature { kinds: [k0, k1], lens: [n0, n1], hash }
    }
    #[inline(always)]
    unsafe fn is(&self, s: &Shape) -> bool {
        let differs = |v, p: &[u8; 64]| _mm512_cmpneq_epi8_mask(v, _mm512_load_si512(p.as_ptr() as *const _));
        let block = |b: usize| differs(self.kinds[b], &s.kinds[b]) | differs(self.lens[b], &s.lens[b]);
        block(0) | block(1) == 0
    }
}

/// All structures of messages of one type that are kept.
#[repr(C, align(64))]
pub(crate) struct Shapes {
    /// The last one with so many entries, or null.
    last: [*const Shape; MOST],
    /// The hashes of the four in each set, and what there is to know about them.
    hashes: [[u32; 4]; SETS],
    all: [[Option<Box<Shape>>; 4]; SETS],
    /// Which one of the four has to go next.
    next: [u8; SETS],
    /// Hashes of structures, and how many messages there were with each of them. After some time that begins anew.
    seen: [(u32, u8); SEEN],
    time: u32,
    /// How well this works. If it doesn't there is a pause.
    credit: i32,
    pause: u32,
    left: u32,
    /// Usually [`OFTEN`].
    often: u8,
    literals: Vec<Box<Literal>>,
}
/// How much sooner a message is done that is found, how much longer it takes if one isn't, and how long it takes to keep one. All
/// of this in the same, rather rough unit of about 25 ns.
const WORTH: i32 = 8;
const LOST: i32 = 1;
const KEEP: i32 = 140;
const CREDIT: i32 = 2048;
impl Shapes {
    pub fn new() -> Box<Shapes> {
        Box::new(Shapes {
            last: [ptr::null(); MOST],
            hashes: [[0; 4]; SETS],
            all: [const { [const { None }; 4] }; SETS],
            next: [0; SETS],
            seen: [(0, 0); SEEN],
            time: 0,
            credit: CREDIT,
            pause: 1024,
            left: 0,
            often: OFTEN,
            literals: vec![],
        })
    }
    /// Whether it is worth a try for the next message.
    #[inline(always)]
    pub fn awake(&mut self) -> bool {
        if likely(self.left == 0) {
            return true;
        }
        self.left -= 1;
        false
    }
    /// Without a pause, and with other requirements for what is kept. For tests.
    pub fn always(&mut self, often: u8) {
        (self.credit, self.left, self.often) = (CREDIT, 0, often);
    }
    /// Looks for a structure that isn't the last one of its size. Says whether it is one to be kept if there is none.
    #[inline(never)]
    unsafe fn find(&mut self, sig: &Signature, entries: usize) -> Result<*const Shape, bool> {
        let set = (sig.hash >> 26) as usize % SETS;
        let found = _mm_cmpeq_epi32_mask(_mm_loadu_si128(self.hashes[set].as_ptr() as *const _), _mm_set1_epi32(sig.hash as i32));
        if likely(found != 0) {
            if let Some(s) = &self.all[set][found.trailing_zeros() as usize] {
                if likely(sig.is(s)) {
                    self.last[entries] = &**s;
                    return Ok(&**s);
                }
            }
        }
        self.credit -= LOST;
        if unlikely(self.credit < 0) {
            self.credit = CREDIT;
            self.left = self.pause;
            self.pause = (self.pause * 4).min(1 << 16);
        }
        self.time += 1;
        if unlikely(self.time >= AMONG) {
            self.time = 0;
            self.seen = [(0, 0); SEEN];
        }
        let seen = &mut self.seen[(sig.hash >> 16) as usize % SEEN];
        if seen.0 != sig.hash {
            *seen = (sig.hash, 0);
        }
        seen.1 += 1;
        if seen.1 < self.often {
            return Err(false);
        }
        seen.1 = 0;
        self.credit -= KEEP;
        Err(true)
    }
    /// Forgets all structures.
    fn clear(&mut self) {
        self.last = [ptr::null(); MOST];
        self.hashes = [[0; 4]; SETS];
        self.all.iter_mut().flatten().for_each(|s| *s = None);
        self.literals.clear();
    }
    /// The same text always has the same address.
    fn literal(&mut self, text: &[u8]) -> *const Literal {
        let mut l = Literal { text: [0; 32], mask: [0; 32] };
        l.text[..text.len()].copy_from_slice(text);
        l.mask[..text.len()].fill(0xFF);
        if let Some(l) = self.literals.iter().find(|x| x.text == l.text && x.mask == l.mask) {
            return &**l;
        }
        self.literals.push(Box::new(l));
        &**self.literals.last().unwrap()
    }
}
/// The pointers in it are to what belongs to it as well.
unsafe impl Send for Shapes {}
unsafe impl Sync for Shapes {}

/// What is always the same about the messages with one structure.
#[repr(C, align(64))]
struct Shape {
    kinds: [[u8; 64]; BLOCKS],
    lens: [[u8; 64]; BLOCKS],
    keys: Slice<Key>,
    /// What is made of them, and what of that is in memory that is borrowed from the parser.
    whole: *const u8,
    lent: Slice<u8>,
    links: Slice<Link>,
    /// Which values are converted together.
    runs: Slice<Run>,
    /// By value: its type, the entry before it, and where it goes: how far away from the start of which part of memory.
    count: usize,
    lanes: *const u8,
    entries: *const u32,
    places: *const u64,
    parts: *const u8,
    /// The numbers of all values, and the same for what `many.rs` has to know about them. After each run the last one is
    /// repeated.
    order: *const u16,
    families: *const u8,
    /// What is in lists that have memory of their own.
    owned: Vec<Owned>,
    /// Entries after strings and numbers in lists that nobody wants, if those have to be checked.
    loose: Vec<u32>,
    /// Everything that the pointers point to, but not the literals.
    _data: Vec<Line>,
}
#[derive(Clone, Copy)]
struct Slice<T>(*const T, usize);
impl<T> std::ops::Deref for Slice<T> {
    type Target = [T];
    #[inline(always)]
    fn deref(&self) -> &[T] {
        // Safety: this is part of the data of a shape.
        unsafe { std::slice::from_raw_parts(self.0, self.1) }
    }
}
/// A key with its quotes, and which bytes of it count.
#[repr(C, align(64))]
struct Literal {
    text: [u8; 32],
    mask: [u8; 32],
}
/// A key, and the entry before it.
struct Key {
    text: *const Literal,
    entry: u32,
}
struct Owned {
    lines: Vec<Line>,
    size: usize,
    align: usize,
}
/// The address of a list, and where that is stored. Both consist of the number of a part of memory, and how far it is from
/// its start.
struct Link {
    from: (u32, u32),
    to: (u32, u32),
}
/// Values that are converted in the same way: from which one on, how many, and how.
struct Run {
    from: u32,
    n: u32,
    /// The type of all, or none if it is that of a family.
    lane: Option<u8>,
    strings: bool,
}

/// What to do with a message.
pub(crate) enum Way {
    /// There is nothing left to do, and it has worked or not.
    Done(bool),
    /// It has to be read as usual. If there was another one like it, this is what to learn from it.
    Usual(Option<Signature>),
}

/// Reads a message with fewer than [`MOST`] entries, if its structure is one that is known.
#[inline(always)]
pub(crate) unsafe fn read(cx: &Cx, whole: &Whole, out: *mut u8) -> Way {
    let shapes = &mut *whole.shapes[cx.strict as usize].get();
    let sig = Signature::of(cx);
    // (The number of entries is known long before the hash. So most of the time there is nothing to wait for.)
    let mut s = *shapes.last.get_unchecked(cx.entries);
    if unlikely(s.is_null()) || unlikely(!sig.is(&*s)) {
        match shapes.find(&sig, cx.entries) {
            Ok(x) => s = x,
            Err(often) => return Way::Usual(often.then_some(sig)),
        }
    }
    let Some(fine) = repeat(cx, &*s, whole, out) else {
        // The same structure with other keys.
        shapes.credit -= LOST;
        return Way::Usual(None);
    };
    shapes.credit = (shapes.credit + WORTH).min(CREDIT);
    Way::Done(fine)
}

/// Reads a message whose structure is this one. None if it has other keys or if this isn't possible now.
#[inline(always)]
unsafe fn repeat(cx: &Cx, s: &Shape, whole: &Whole, out: *mut u8) -> Option<bool> {
    let mut differs = _mm256_setzero_si256();
    for k in s.keys.iter() {
        let p = *cx.idx.add(k.entry as usize) as usize;
        let text = _mm256_loadu_si256(cx.buf.wrapping_add(p + 1) as *const _);
        let x = _mm256_xor_si256(text, _mm256_load_si256((*k.text).text.as_ptr() as *const _));
        differs = _mm256_ternarylogic_epi32::<0b11111000>(differs, x, _mm256_load_si256((*k.text).mask.as_ptr() as *const _));
    }
    if unlikely(_mm256_testz_si256(differs, differs) == 0) {
        return None;
    }
    let mut parts = [out; 2 + OWNED];
    if s.lent.1 != 0 {
        if unlikely(cx.room.is_null()) {
            return None;
        }
        parts[1] = (*cx.room).block(s.lent.1) as *mut u8;
        super::flow::copy(s.lent.0, parts[1], s.lent.1);
    }
    super::flow::copy(s.whole, out, whole.size);
    for (o, part) in s.owned.iter().zip(&mut parts[2..]) {
        let layout = std::alloc::Layout::from_size_align_unchecked(o.size, o.align);
        *part = std::alloc::alloc(layout);
        if unlikely(part.is_null()) {
            std::alloc::handle_alloc_error(layout);
        }
        super::flow::copy(o.lines.as_ptr() as *const u8, *part, o.size);
    }
    for l in s.links.iter() {
        *(parts.get_unchecked(l.from.0 as usize).add(l.from.1 as usize) as *mut *mut u8) =
            parts.get_unchecked(l.to.0 as usize).add(l.to.1 as usize);
    }
    let q = cx.queue;
    let (lanes, entries, places, from) = (s.lanes, s.entries, s.places, s.parts);
    let mut i = 0;
    // (Conversions look at up to seven more.)
    while i < s.count + 7 {
        // (The types are only needed if a value isn't as usual.)
        (ptr::addr_of_mut!((*q).lanes).cast::<u8>().add(i) as *mut [u8; 8]).write((lanes.add(i) as *const [u8; 8]).read());
        let spans = _mm512_i32gather_epi64::<4>(_mm256_loadu_si256(entries.add(i) as *const _), cx.idx as *const i64);
        _mm512_storeu_si512(ptr::addr_of_mut!((*q).spans).cast::<u64>().add(i) as *mut _, spans);
        let part =
            _mm512_i64gather_epi64::<8>(_mm512_cvtepu8_epi64(_mm_loadl_epi64(from.add(i) as *const _)), parts.as_ptr() as *const i64);
        _mm512_storeu_si512(ptr::addr_of_mut!((*q).dsts).cast::<u64>().add(i) as *mut _, _mm512_add_epi64(part, load(places.add(i))));
        i += 8;
    }
    for r in s.runs.iter() {
        let (order, n) = (s.order.add(r.from as usize), r.n as usize);
        let ok = match r.lane {
            None => many::family(cx, r.strings, order, s.families.add(r.from as usize), n),
            Some(lane) => (*(*cx.reg).several.as_ptr().add(lane as usize))(cx.as_static(), Tokens { order, n }),
        };
        if unlikely(!ok) {
            return Some(false);
        }
    }
    // (Everything else about what nobody wants is known to be right.)
    Some(
        likely(s.loose.is_empty() || super::flow::check_loose(cx, &s.loose))
            && (!cx.strict || likely(!cx.any_backslash) || super::skip::all_escapes_ok(cx)),
    )
}

/// What a message has been read into so far.
pub(crate) struct Made<'a> {
    pub whole: &'a Whole,
    pub out: *mut u8,
    /// How many members it has.
    pub members: usize,
    /// See [`Shape::loose`].
    pub loose: Vec<u32>,
}
/// Keeps what is to be known about a message of which only the values in the queue are missing.
#[cold]
#[inline(never)]
pub(crate) unsafe fn learn(cx: &Cx, sig: Signature, made: Made) -> Option<()> {
    let q = cx.queue;
    let reg = &*cx.reg;
    macro_rules! at {
        ($f:ident, $t:ty, $i:expr) => {
            *ptr::addr_of!((*q).$f).cast::<$t>().add($i)
        };
    }
    let shapes = &mut *made.whole.shapes[cx.strict as usize].get();
    if shapes.literals.len() > KEYS {
        shapes.clear();
    }
    let mut keys = vec![];
    for m in 0..made.members {
        let entry = at!(colons, u16, m) as usize - 1;
        let (p, end) = (*cx.idx.add(entry) as usize + 1, *cx.idx.add(entry + 1) as usize);
        if end - p > 32 {
            return None;
        }
        let text = shapes.literal(std::slice::from_raw_parts(cx.buf.add(p), end - p));
        keys.push(Key { text, entry: entry as u32 });
    }
    // The parts of memory: where they are and how big.
    let mut parts = vec![(made.out as usize, made.whole.size)];
    let (from, to) = if cx.room.is_null() { (0, 0) } else { (*cx.room).used()? };
    // (It begins with a line. If that wasn't so, something else could be in the same one.)
    parts.push((from, to - from));
    let mut owned = vec![];
    let mut links = vec![];
    for m in 0..made.members {
        let lane = at!(lanes, u8, m);
        if lane != STRUCTS && lane != LIST_LANE {
            continue;
        }
        let make = &reg.flow.makes[(*at!(descs, *const Flow, m)).make as usize];
        let field = at!(dsts, *const u8, m);
        let word = |at: u8| *(field.add(at as usize) as *const usize);
        let list = make.list;
        if list.owned {
            let (size, align) =
                if lane == STRUCTS { (make.size, make.align + 1) } else { (make.elements >> 8 & 0xFFFF, (make.elements >> 32) + 1) };
            // (Very large elements.)
            if size == 0 || owned.len() == OWNED {
                return None;
            }
            parts.push((word(list.at), word(list.cap) * size));
            owned.push(align);
        } else if make.align >= 64 {
            // (What is borrowed from the parser begins with a line, but not with more than that.)
            return None;
        }
        links.push((field as usize + list.at as usize, word(list.at)));
    }
    let find =
        |a: usize| parts.iter().position(|&(start, size)| a >= start && a < start + size).map(|k| (k as u32, (a - parts[k].0) as u32));
    let links: Vec<Link> = links.into_iter().map(|(from, to)| Some(Link { from: find(from)?, to: find(to)? })).collect::<Option<_>>()?;
    // The values.
    let index = std::slice::from_raw_parts(cx.idx.add(1), cx.entries);
    let mut values = vec![];
    for i in 0..cx.queued.get() {
        let lane = at!(lanes, u8, i);
        if lane >= NONE || !cx.strict && lane == UNWANTED as u8 {
            continue;
        }
        let entry =
            if i < made.members { at!(colons, u16, i) as usize } else { index.binary_search(&(at!(spans, u64, i) as u32)).ok()? + 1 };
        let place = if lane == UNWANTED as u8 { (0, 0) } else { find(at!(dsts, usize, i))? };
        if i >= made.members {
            // (So that there is a value in any case.)
            (reg.lanes[lane as usize].fill)(cx.as_static(), Tokens { order: &(i as u16), n: 1 });
        }
        let family = reg.families.of(lane as usize);
        // First the families, and those of one type next to each other.
        let class = match family {
            Some((strings, _)) => strings as usize,
            None => 2 + lane as usize,
        };
        values.push((class, lane, entry as u32, place, family.map_or(0, |f| f.1)));
    }
    values.sort_by_key(|v| (v.0, v.2));
    let (mut order, mut families, mut runs) = (vec![], vec![], vec![]);
    let mut i = 0;
    while i < values.len() {
        let n = values[i..].iter().take_while(|v| v.0 == values[i].0).count();
        let class = values[i].0;
        runs.push(Run {
            lane: if class < 2 { None } else { Some(values[i].1) },
            strings: class == 1,
            from: order.len() as u32,
            n: n as u32,
        });
        for k in (i..i + n).chain([i + n - 1; 8]) {
            order.push(k as u16);
            families.push(values[k].4);
        }
        i += n;
    }
    let count = values.len();
    let last = values.last().copied();
    values.extend(std::iter::repeat_n(last, 16).flatten());
    // All of it is in one piece.
    let mut data: Vec<Line> = vec![];
    fn add<T>(data: &mut Vec<Line>, from: *const T, n: usize) -> usize {
        let at = data.len();
        let bytes = n * mem::size_of::<T>();
        // (Always with a line after it.)
        data.resize(at + bytes / 64 + 2, Line([0; 64]));
        // Safety: this may be padding. There is enough room.
        unsafe {
            ptr::copy_nonoverlapping(from as *const mem::MaybeUninit<u8>, data[at..].as_mut_ptr() as *mut mem::MaybeUninit<u8>, bytes)
        };
        at
    }
    let bytes = |p: (usize, usize)| (p.0 as *const u8, p.1);
    let at_keys = add(&mut data, keys.as_ptr(), keys.len());
    let at_whole = add(&mut data, bytes(parts[0]).0, parts[0].1);
    let at_lent = add(&mut data, bytes(parts[1]).0, parts[1].1);
    let at_links = add(&mut data, links.as_ptr(), links.len());
    let at_runs = add(&mut data, runs.as_ptr(), runs.len());
    let (lanes, entries): (Vec<u8>, Vec<u32>) = values.iter().map(|v| (v.1, v.2)).unzip();
    let (from, places): (Vec<u8>, Vec<u64>) = values.iter().map(|v| (v.3 .0 as u8, v.3 .1 as u64)).unzip();
    let at_lanes = add(&mut data, lanes.as_ptr(), lanes.len());
    let at_entries = add(&mut data, entries.as_ptr(), entries.len());
    let at_places = add(&mut data, places.as_ptr(), places.len());
    let at_parts = add(&mut data, from.as_ptr(), from.len());
    let at_order = add(&mut data, order.as_ptr(), order.len());
    let at_families = add(&mut data, families.as_ptr(), families.len());
    let own = |p: (usize, usize), align: usize| {
        let mut lines = vec![];
        add(&mut lines, bytes(p).0, p.1);
        Owned { lines, size: p.1, align }
    };
    let array = |v: __m512i| mem::transmute::<__m512i, [u8; 64]>(v);
    let line = |i: usize| data.as_ptr().add(i);
    let shape = Box::new(Shape {
        kinds: [array(sig.kinds[0]), array(sig.kinds[1])],
        lens: [array(sig.lens[0]), array(sig.lens[1])],
        keys: Slice(line(at_keys) as *const Key, keys.len()),
        whole: line(at_whole) as *const u8,
        lent: Slice(line(at_lent) as *const u8, parts[1].1),
        links: Slice(line(at_links) as *const Link, links.len()),
        runs: Slice(line(at_runs) as *const Run, runs.len()),
        count,
        lanes: line(at_lanes) as *const u8,
        entries: line(at_entries) as *const u32,
        places: line(at_places) as *const u64,
        parts: line(at_parts) as *const u8,
        order: line(at_order) as *const u16,
        families: line(at_families) as *const u8,
        owned: owned.iter().zip(&parts[2..]).map(|(&align, &p)| own(p, align)).collect(),
        loose: made.loose,
        _data: data,
    });
    let set = (sig.hash >> 26) as usize % SETS;
    let k = shapes.next[set] as usize;
    shapes.next[set] = (k as u8 + 1) % 4;
    if let Some(old) = &shapes.all[set][k] {
        // (Nobody may find this one any more.)
        let old: *const Shape = &**old;
        shapes.last.iter_mut().filter(|p| **p == old).for_each(|p| *p = ptr::null());
    }
    (shapes.hashes[set][k], shapes.all[set][k]) = (sig.hash, Some(shape));
    Some(())
}
