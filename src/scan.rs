//! Pass 1: copy the input into a padded buffer and record the position of every
//! `{ } [ ] , :` that is outside a string.
//!
//! With that index every key and value has a known start and end before it is
//! looked at, so the later passes never scan for a boundary and never have to
//! wait for one value to be finished before starting on the next.
//!
//! Whitespace between keys and values is dropped on the way, so that the later
//! passes don't have to deal with it. Between two neighboring entries there is then
//! either nothing or exactly one key or scalar.

/// Bytes that may be read past the end of the copy. They are zero.
pub(crate) const PAD: usize = 192;
/// Bytes that may be read before its start.
pub(crate) const FRONT: usize = 64;

#[derive(Clone, Copy)]
pub(crate) struct ScanInfo {
    /// Length of the text without whitespace.
    #[cfg_attr(not(test), allow(dead_code))]
    pub len: usize,
    /// Number of index entries, without the one for the beginning.
    pub entries: usize,
    /// Number of unescaped quotes. Not counted with `JOIN`.
    pub quotes: usize,
    pub any_backslash: bool,
    /// There may be a key with a backslash in it.
    pub odd_key: bool,
    /// The input may not be UTF-8.
    pub suspicious: bool,
    /// There was whitespace outside strings.
    pub spaced: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ScanError {
    ControlCharacter,
    /// A backslash outside a string, whitespace inside something that isn't one, or (with `JOIN`) a
    /// string next to something other than a bracket, comma or colon.
    Stray,
    Unterminated,
}

/// Which characters are escaped, backslashes included, and whether the first one after
/// this block is. (simdjson's branch-free way.)
#[inline(always)]
pub(crate) fn escaped_mask(backslash: u64, prev_escaped: &mut u64) -> u64 {
    const EVEN: u64 = 0x5555_5555_5555_5555;
    let backslash = backslash & !*prev_escaped;
    let follows_escape = (backslash << 1) | *prev_escaped;
    let odd_starts = backslash & !EVEN & !follows_escape;
    let (seq_even, overflow) = odd_starts.overflowing_add(backslash);
    *prev_escaped = overflow as u64;
    (EVEN ^ (seq_even << 1)) & follows_escape
}

/// Whether the scan also produces the bytes at the indexed positions. That takes
/// one instruction with AVX-512, and isn't worth it without.
pub(crate) const KINDS: bool = crate::arch::WIDE;

/// How far ahead of the scan the input is prefetched.
pub(crate) const AHEAD: usize = 1024;

#[inline(always)]
pub(crate) fn prefetch(p: *const u8) {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::x86_64::_mm_prefetch::<{ core::arch::x86_64::_MM_HINT_T0 }>(p as *const i8)
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("prfm pldl1keep, [{0}]", in(reg) p, options(nostack, readonly, preserves_flags))
    }
}

/// Entries equal to the input's length that follow the index.
pub(crate) const SENTINELS: usize = 16;

/// Entries that must be allocated for each of the arrays for an input of `len` bytes.
#[inline(always)]
pub(crate) const fn index_capacity(len: usize) -> usize {
    len + 128 + 1 + SENTINELS
}

/// Words that must be allocated for [`Output::escapes`].
pub(crate) const fn escapes_capacity(len: usize) -> usize {
    len / 4096 + 3
}
/// Whether there may be a backslash in the copy from `from` to `to`, going by [`Output::escapes`].
#[inline(always)]
pub(crate) unsafe fn maybe_escaped(escapes: *const u64, from: usize, to: usize) -> bool {
    let (a, b) = (from / 64, to / 64);
    let bits = (escapes as *const u8).add(a / 8) as *const u64;
    // (There are at least 57 of interest left after the shift.)
    b - a > 55 || u64::from_le(bits.read_unaligned()) >> (a % 8) & ((2 << (b - a)) - 1) != 0
}

/// Where the scan puts its results.
#[derive(Clone, Copy)]
pub(crate) struct Output {
    /// The copy, without whitespace. Room for `len + PAD` bytes.
    pub text: *mut u8,
    /// Positions of the brackets, commas and colons outside strings. The first
    /// entry stands for the beginning of the input and is -1; the last ones are
    /// sentinels equal to its length, where the copy is NUL. Room for
    /// `index_capacity(len)`.
    pub idx: *mut u32,
    /// The byte at each of these positions, 0 at the ends. Only written if [`KINDS`].
    pub kinds: *mut u8,
    /// One bit for each 64 bytes of the copy, set if there may be a backslash in them. Only written if
    /// there are any at all. Room for `escapes_capacity(len)`.
    pub escapes: *mut u64,
    /// `escapes_capacity(len)`.
    pub words: usize,
    /// What has become of each 64 bytes of input. Room for `Moved::capacity(len)`, or
    /// null if that isn't of interest. Only written if there was whitespace.
    pub moved: *mut Moved,
    /// What to fetch meanwhile.
    pub fetch: *const [crate::ahead::Piece],
}

/// What has become of a block of input when the whitespace was removed.
#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct Moved {
    /// Which of its bytes were kept.
    pub keep: u64,
    /// Where the first of them went, or would have gone.
    pub to: u32,
    /// Something else: in entry `n`, where the last block of input starts that
    /// begins before byte `64 * n` of the copy.
    pub from: u32,
}

/// Finds the first string that doesn't have a mark on both sides, in a text where all strings are
/// closed.
#[cold]
pub(crate) fn first_joint(text: &[u8]) -> usize {
    let mark = |c: Option<&u8>| c.is_none_or(|c| b"{}[],:".contains(c));
    let mut i = 0;
    while i < text.len() {
        if text[i] == b'"' {
            if i > 0 && !mark(text.get(i - 1)) {
                return i;
            }
            i += 1;
            while text[i] != b'"' {
                i += 1 + (text[i] == b'\\') as usize;
            }
            if !mark(text.get(i + 1)) {
                return i + 1;
            }
        }
        i += 1;
    }
    text.len()
}

/// Finds out where a byte of the copy came from without such a table.
#[cold]
pub(crate) fn origin(src: &[u8], at: usize) -> usize {
    let (mut inside, mut escaped, mut kept) = (false, false, 0);
    for (i, &c) in src.iter().enumerate() {
        if inside || !matches!(c, b' ' | b'\n' | b'\t' | b'\r') {
            if kept == at {
                return i;
            }
            kept += 1;
        }
        inside ^= c == b'"' && !escaped;
        escaped = inside && c == b'\\' && !escaped;
    }
    src.len()
}

impl Moved {
    pub const fn capacity(len: usize) -> usize {
        len / 64 + 16
    }
    /// The block at `i` has gone to `to`.
    #[inline(always)]
    pub unsafe fn set(table: *mut Moved, i: usize, keep: u64, to: usize) {
        let entry = table.byte_add(i / 64 * size_of::<Moved>());
        (*entry).keep = keep;
        (*entry).to = to as u32;
        // No block has more than 64 bytes, so one begins in any 64 bytes of the
        // copy, and the last one that does stays here.
        (*table.add(to / 64 + 1)).from = i as u32;
    }
    /// Finishes the table after `blocks` blocks.
    pub unsafe fn finish(table: *mut Moved, blocks: usize) {
        (*table).from = 0;
        for i in 0..9 {
            (*table.add(blocks + i)).keep = 1;
            (*table.add(blocks + i)).to = u32::MAX;
        }
    }
    /// Finds out where the byte at `at` in the copy came from.
    #[inline(always)]
    pub unsafe fn origin(table: *const Moved, at: usize) -> usize {
        let mut b = (*table.add(at / 64)).from as usize / 64;
        #[cfg(all(target_arch = "x86_64", target_feature = "avx512f", target_feature = "bmi2"))]
        loop {
            // How many blocks on it is can't be predicted, so don't branch on it.
            use core::arch::x86_64::*;
            let load = |i| _mm512_loadu_si512(table.add(b + 1 + i) as *const _);
            let to = _mm512_permutex2var_epi32(load(0), _mm512_setr_epi32(2, 6, 10, 14, 18, 22, 26, 30, 2, 2, 2, 2, 2, 2, 2, 2), load(4));
            let n = (_mm512_cmple_epu32_mask(to, _mm512_set1_epi32(at as i32)) & 0xFF).count_ones() as usize;
            b += n;
            if crate::de::likely(n < 8) {
                break;
            }
        }
        #[cfg(not(all(target_arch = "x86_64", target_feature = "avx512f", target_feature = "bmi2")))]
        while (*table.add(b + 1)).to as usize <= at {
            b += 1;
        }
        let Moved { mut keep, to, .. } = *table.add(b);
        let nth = at - to as usize;
        #[cfg(all(target_arch = "x86_64", target_feature = "bmi2"))]
        {
            keep = core::arch::x86_64::_pdep_u64(1 << (nth & 63), keep);
        }
        #[cfg(not(all(target_arch = "x86_64", target_feature = "bmi2")))]
        for _ in 0..nth {
            keep &= keep.wrapping_sub(1);
        }
        64 * b + keep.trailing_zeros() as usize
    }
}

/// Whitespace may only be next to a bracket, comma or colon, or at either end. Not
/// between two pieces of text, which would be joined by removing it.
#[derive(Clone, Copy)]
pub(crate) struct Joints {
    /// The last block ended in whitespace that comes after text.
    pub run: bool,
    /// It ended in text.
    pub text: u64,
}
impl Joints {
    /// Returns where text follows on whitespace that follows on text.
    #[inline(always)]
    pub fn step(&mut self, text: u64, blank: u64) -> u64 {
        // Adding 1 at the beginning of a run of ones carries it to the first zero
        // after the run, however long it is. So one addition finds where all runs
        // of whitespace end that begin right after text.
        let after = (text << 1 | self.text) & blank;
        #[cfg(target_arch = "x86_64")]
        let sum = {
            let mut sum = 0;
            // (For Rust 1.89 this isn't safe, for later versions it is.)
            #[allow(unused_unsafe)]
            let run = unsafe { core::arch::x86_64::_addcarry_u64(self.run as u8, after, blank, &mut sum) };
            self.run = run != 0;
            sum
        };
        #[cfg(not(target_arch = "x86_64"))]
        let sum = {
            let (sum, over) = after.overflowing_add(blank);
            let (sum, over2) = sum.overflowing_add(self.run as u64);
            self.run = over | over2;
            sum
        };
        self.text = text >> 63;
        sum & text & !blank
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::scan::scan;

    /// Memory for a scan's results.
    struct Room {
        text: Vec<u8>,
        idx: Vec<u32>,
        kinds: Vec<u8>,
        escapes: Vec<u64>,
        moved: Vec<Moved>,
    }
    impl Room {
        fn new(len: usize) -> Room {
            let (cap, blocks) = (index_capacity(len), Moved::capacity(len));
            Room {
                text: vec![0xAA; len + PAD + 64],
                idx: vec![0; cap],
                kinds: vec![0; cap],
                escapes: vec![0; escapes_capacity(len)],
                moved: vec![Moved { keep: 0, to: 0, from: 0 }; blocks],
            }
        }
        fn output(&mut self) -> Output {
            Output {
                text: self.text.as_mut_ptr(),
                idx: self.idx.as_mut_ptr(),
                kinds: self.kinds.as_mut_ptr(),
                escapes: self.escapes.as_mut_ptr(),
                words: self.escapes.len(),
                moved: self.moved.as_mut_ptr(),
                fetch: &[],
            }
        }
    }

    #[derive(Default)]
    struct Want {
        text: Vec<u8>,
        /// Where each byte of it came from.
        from: Vec<usize>,
        idx: Vec<u32>,
        quotes: usize,
        /// There is a string without a mark on both sides.
        joined: bool,
        /// There is a string with a backslash before a colon.
        odd_key: bool,
        spaced: bool,
        err: bool,
    }
    fn slow(src: &[u8]) -> Want {
        let mut w = Want::default();
        let (mut esc, mut ins) = (false, false);
        // Whether the last byte was text, and whether there was whitespace since.
        let (mut word, mut gap) = (false, false);
        let mut closed = false;
        // Whether the current or last string has a backslash in it.
        let mut dirty = false;
        for (i, &c) in src.iter().enumerate() {
            if !ins && b" \n\t\r".contains(&c) {
                w.spaced = true;
                gap = true;
                continue;
            }
            let mark = !ins && b"{}[],:".contains(&c);
            if mark {
                w.idx.push(w.text.len() as u32);
            }
            w.err |= word && gap && !mark;
            // Strings need a mark on both sides.
            w.joined |= closed && !mark || !ins && c == b'"' && word;
            w.odd_key |= closed && dirty && c == b':';
            dirty &= ins || closed && c != b'"';
            dirty |= ins && c == b'\\';
            closed = ins && !esc && c == b'"';
            (word, gap) = (!mark, false);
            w.text.push(c);
            w.from.push(i);
            w.err |= c < 0x20 || (c == b'\\' && !ins && !esc);
            if esc {
                esc = false;
            } else if c == b'\\' {
                esc = true;
            } else if c == b'"' {
                ins = !ins;
                w.quotes += 1;
            }
        }
        w.err |= ins;
        w
    }

    /// Strings of all lengths and at all places, some with backslashes, some before a colon.
    #[test]
    fn odd_keys() {
        let mut s = 0x9E37_79B9_7F4A_7C15u64;
        let mut rnd = |n: usize| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s as usize % n
        };
        let (mut odd, mut even) = (0, 0);
        for round in 0..40_000 {
            let mut src = vec![];
            let backslashes = [3, 20, 200][round % 3];
            for _ in 0..1 + rnd(8) {
                src.push(b'"');
                for _ in 0..[rnd(4), rnd(30), rnd(200)][rnd(3)] {
                    if rnd(backslashes) == 0 {
                        src.push(b'\\');
                        src.push(b"\\\"n"[rnd(3)]);
                    } else {
                        src.push(b"a:,\xC3"[if rnd(9) == 0 { rnd(3) } else { 0 }]);
                    }
                }
                src.push(b'"');
                if round % 5 == 0 && rnd(4) == 0 {
                    src.extend(std::iter::repeat_n(b' ', rnd(70)));
                }
                src.push(b":,,{"[rnd(4)]);
            }
            let w = slow(&src);
            let mut room = Room::new(src.len());
            let g = unsafe { scan::<true>(src.as_ptr(), src.len(), room.output()) }.unwrap();
            assert_eq!(w.odd_key, g.odd_key, "{}", String::from_utf8_lossy(&src));
            *if g.odd_key { &mut odd } else { &mut even } += 1;
        }
        assert!(odd > 5000 && even > 5000, "{odd} {even}");
    }

    #[test]
    fn matches_bytewise_scan() {
        let mut s = 0x1234_5678_9abc_def1u64;
        let mut rnd = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let (mut good, mut spaced) = (0, 0);
        for round in 0..60_000 {
            let len = (rnd() % 300) as usize;
            let kinds = [3, 8, 40][round % 3];
            let mut src: Vec<u8> = (0..len)
                .map(|_| match rnd() % kinds {
                    0 => b'"',
                    1 if rnd() % 4 == 0 => b'\\',
                    2 => b"{}[],:"[(rnd() % 6) as usize],
                    3 if rnd() % 16 == 0 => b'\n',
                    4 if rnd() % 16 == 0 => 0xC3,
                    5 if rnd() % 4 == 0 => b' ',
                    _ => b"abc;=Z_\x7f"[(rnd() % 8) as usize],
                })
                .collect();
            if slow(&src).err {
                // Make most inputs acceptable so the good path is what's tested.
                src.retain(|&c| c != b'\\' && c != b'\n' && (c != b' ' || round % 2 == 0));
                if src.iter().filter(|&&c| c == b'"').count() % 2 == 1 {
                    src.push(b'"');
                }
                let mut out: Vec<u8> = vec![];
                let mut ins = false;
                for &c in &src {
                    let quote = c == b'"';
                    if quote && !ins && out.last().is_some_and(|c| !b"{}[],:".contains(c)) {
                        out.push(b',');
                    }
                    out.push(c);
                    if quote && ins {
                        out.push(b"}],:"[(rnd() % 4) as usize]);
                    }
                    ins ^= quote;
                }
                src = out;
            }
            if round % 2 == 0 {
                // Whitespace where it is allowed, some of it long.
                let mut out = vec![];
                let mut ins = false;
                for &c in &src {
                    let mark = !ins && b"{}[],:".contains(&c);
                    ins ^= c == b'"' && !src.contains(&b'\\');
                    out.push(c);
                    if mark {
                        out.resize(out.len() + (rnd() % 4 * (rnd() % 40)) as usize, b' ');
                    }
                }
                src = out;
            }
            let len = src.len();
            let mut room = Room::new(len);
            let w = slow(&src);
            let to = room.output();
            // Without the table everything else has to be the same.
            let mut other = Room::new(len);
            let to2 = Output { moved: core::ptr::null_mut(), ..other.output() };
            let second = unsafe { scan::<true>(src.as_ptr(), len, to2) };
            assert_eq!(second.is_err(), w.err || w.joined, "{:?}", String::from_utf8_lossy(&src));
            let second = if w.joined { unsafe { scan::<false>(src.as_ptr(), len, to2) } } else { second };
            let first = unsafe { scan::<false>(src.as_ptr(), len, to) };
            assert_eq!(first.is_ok(), second.is_ok());
            if let (Ok(a), Ok(b)) = (&first, &second) {
                assert_eq!((a.len, a.entries, a.odd_key), (b.len, b.entries, b.odd_key));
                assert_eq!((&room.text[..a.len], &room.idx[..a.entries]), (&other.text[..a.len], &other.idx[..a.entries]));
            }
            match first {
                Ok(g) => {
                    let Room { text, idx, kinds, .. } = &room;
                    assert!(!w.err, "{:?}", String::from_utf8_lossy(&src));
                    good += 1;
                    spaced += g.spaced as usize;
                    assert_eq!(g.len, w.text.len());
                    assert_eq!(text[..g.len], w.text);
                    assert_eq!(text[g.len..][..PAD], [0; PAD]);
                    assert_eq!(idx[0], u32::MAX);
                    assert_eq!(idx[1..=g.entries], w.idx);
                    assert_eq!(idx[g.entries + 1..][..SENTINELS], [g.len as u32; SENTINELS]);
                    if KINDS {
                        for (i, &k) in w.idx.iter().enumerate() {
                            assert_eq!(kinds[i + 1], w.text[k as usize]);
                        }
                        assert_eq!(kinds[g.entries + 1..][..32], [0; 32]);
                    }
                    if g.spaced {
                        for (i, &from) in w.from.iter().enumerate() {
                            assert_eq!(unsafe { Moved::origin(to.moved, i) }, from);
                            assert_eq!(origin(&src, i), from);
                        }
                    }
                    assert_eq!((g.quotes, g.spaced), (w.quotes, w.spaced));
                    if std::str::from_utf8(&src).is_err() {
                        assert!(g.suspicious);
                    }
                    assert_eq!(g.any_backslash, src.contains(&b'\\'));
                    assert_eq!(g.odd_key, w.odd_key, "{:?}", String::from_utf8_lossy(&src));
                }
                Err(_) => assert!(w.err, "{:?}", String::from_utf8_lossy(&src)),
            }
        }
        assert!(good > 30_000 && spaced > 10_000, "{good} {spaced}");
    }

    /// UTF-8 validation against the standard library's.
    #[test]
    fn utf8() {
        let mut s = 7u64;
        let mut rnd = |n: u64| {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (s >> 33) % n
        };
        let chars = [
            'a',
            'z',
            '\u{7f}',
            '\u{80}',
            'é',
            '\u{7ff}',
            '\u{800}',
            'あ',
            '\u{d7ff}',
            '\u{e000}',
            '\u{ffff}',
            '\u{10000}',
            '😀',
            '\u{10ffff}',
        ];
        let (mut good, mut bad) = (0, 0);
        for round in 0..200_000 {
            let n = rnd(100);
            let mut t: Vec<u8> = (0..n).map(|_| chars[rnd(if round % 3 == 0 { 14 } else { 5 }) as usize]).collect::<String>().into_bytes();
            for _ in 0..rnd(3) {
                if !t.is_empty() {
                    let i = rnd(t.len() as u64) as usize;
                    match rnd(3) {
                        0 => drop(t.remove(i)),
                        1 => {
                            t[i] = [0x80, 0xBF, 0xC0, 0xC1, 0xC2, 0xDF, 0xE0, 0xED, 0xEF, 0xF0, 0xF4, 0xF5, 0xFF, 0x9F, 0xA0, 0x8F, 0x90]
                                [rnd(17) as usize]
                        }
                        _ => t[i] ^= 1 << rnd(8),
                    }
                }
            }
            t.retain(|&c| c >= 0x20 && c != b'"' && c != b'\\');
            t.insert(0, b'"');
            t.push(b'"');
            let g = unsafe { scan::<true>(t.as_ptr(), t.len(), Room::new(t.len()).output()) }.unwrap();
            let ok = std::str::from_utf8(&t).is_ok();
            if ok {
                good += 1
            } else {
                bad += 1
            }
            if KINDS {
                assert_eq!(g.suspicious, !ok, "{t:x?}");
            } else {
                assert!(ok || g.suspicious);
            }
        }
        assert!(good > 50_000 && bad > 50_000, "{good} {bad}");
    }

    /// Whitespace inside a number is an error wherever it is, and next to a comma
    /// it isn't.
    #[test]
    fn whitespace_in_text() {
        for before in (0..200).chain(1000..1070) {
            for gap in [1, 2, 5, 63, 64, 65, 130] {
                for (sep, ok) in [("", false), (",", true)] {
                    for after in [1, 3, 80] {
                        for first in [true, false] {
                            let blank = " ".repeat(gap);
                            let (a, b) = if first { (sep, "") } else { ("", sep) };
                            let src = format!("[{}{a}{blank}{b}{}]", "1".repeat(before + 1), "2".repeat(after)).into_bytes();
                            let r = unsafe { scan::<true>(src.as_ptr(), src.len(), Room::new(src.len()).output()) };
                            assert_eq!(r.is_ok(), ok, "{before} {gap} {after} {first}");
                        }
                    }
                }
            }
        }
    }
}
