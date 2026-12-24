//! The walk over structs with AVX-512, where the scan has written down what is at each position of the index.
//!
//! It does the same as `objects` in `de.rs`, which is where the rest is explained. But how many scalars come in a row,
//! and what comes after them, is found out for all of them at once here. That saves a few instructions for each. And
//! as these are the things that are hardest to predict, it is worth a lot that they are known early: the
//! CPU can still be busy with what came before when it has to start again somewhere else.

use crate::arch::many;
use crate::de::*;
use crate::queue::{span, Queue, ROW};
use crate::schema::*;
use core::arch::x86_64::*;
use std::mem::MaybeUninit;
use std::ptr;

/// A struct whose reading was interrupted by one inside it.
#[derive(Clone, Copy)]
struct Frame {
    dst: *mut u8,
    obj: *const Object,
    seen: Few,
    next: *const Desc,
}
const FRAMES: usize = 12;

#[inline(never)]
pub(crate) unsafe fn structs<const STRICT: bool, const HOW: u8>(
    cx: &Cx<'static>,
    kp: *const u32,
    mut dst: *mut u8,
    last: *mut u8,
    size: usize,
    mut obj: *const Object,
) -> (*const u32, *mut u8) {
    if unlikely(cx.slowly()) {
        cx.note_code(structs::<STRICT, HOW> as *const () as usize, 32);
        return slow_objects::<STRICT>(cx, kp, dst, last, size, obj);
    }
    let in_order = HOW == IN_ORDER;
    let (buf, idx, kinds, queue) = (cx.buf, cx.idx, cx.kinds, cx.queue);
    let mut frames = [const { MaybeUninit::<Frame>::uninit() }; FRAMES];
    let mut depth = 0;
    let fail = (ptr::null(), dst);
    if !cx.make_room(kp) {
        return fail;
    }
    let mut cur = cx.cursor();
    // The entry that comes next.
    let mut e = kp.offset_from(idx) as usize;
    macro_rules! failed {
        ($kind:ident, $at:expr) => {{
            cx.queued.set(cur);
            cx.fail(ErrorKind::$kind, $at as usize);
            return fail;
        }};
    }
    'object: loop {
        // This is where a struct starts that is described by `obj` and goes to `dst`.
        let mut seen = Few::NONE;
        let mut next = Object::descs(obj).add(1);
        let mut more = true;
        if unlikely(*kinds.add(e) != b'{' || *kinds.add(e + 1) == b'}') {
            let kp = empty_object(cx, idx.add(e));
            if kp.is_null() {
                cx.queued.set(cur);
                return fail;
            }
            e = kp.offset_from(idx) as usize;
            more = false;
        }
        loop {
            while likely(more) {
                // Colons and commas take turns as long as there are only scalars.
                let ahead = _mm256_loadu_si256(kinds.add(e + 1) as *const _);
                let turns = _mm256_set1_epi16(i16::from_le_bytes(*b":,"));
                let run = (_mm256_cmpneq_epi8_mask(ahead, turns) as u64 | 1 << ROW).trailing_zeros() as usize;
                let stop = *kinds.add(e + 1 + run);
                let end = e + ((run + (stop == b'}') as usize) & !1);
                while e != end {
                    // `p` is the byte before the key's opening quote, `c` its colon.
                    let (p, c) = (*idx.add(e) as usize, *idx.add(e + 1) as usize);
                    let key = buf.add(p + 1);
                    let (mut d, mut diff);
                    if in_order {
                        d = next;
                        diff = compare(key, d);
                        next = next.add(1);
                        if unlikely(!diff.none()) && !diff.first() {
                            cx.missed.set(cx.missed.get() + 1);
                            d = find::<HOW>(cx, obj, p, c);
                            diff = compare(key, d);
                            next = if d == Object::descs(obj) { next.sub(1) } else { d.add(1) };
                        }
                    } else {
                        d = find::<HOW>(cx, obj, p, c);
                        diff = compare(key, d);
                    }
                    if likely(diff.none()) {
                        (seen, _) = seen.add((*d).mark);
                        let lane = (*d).how.lane as u8;
                        Queue::write(queue, cur, lane, dst.add((*d).off as usize), span(idx.add(e + 1)));
                        cur += if STRICT { 1 } else { (lane != UNWANTED as u8) as usize };
                    } else {
                        // (So that there is no need to count to more than that here.)
                        cx.queued.set(cur);
                        if seen.crowded() {
                            if !crowded(cx, seen, p) {
                                return fail;
                            }
                            seen = seen.again();
                        }
                        let ok;
                        (ok, seen) = other::<STRICT>(cx, e, dst, obj, seen, d, diff);
                        if !ok {
                            return fail;
                        }
                        cur = cx.cursor();
                    }
                    e += 2;
                }
                if unlikely(seen.crowded()) {
                    cx.queued.set(cur);
                    if !crowded(cx, seen, *idx.add(e) as usize) {
                        return fail;
                    }
                    seen = seen.again();
                    cur = cx.cursor();
                }
                if likely(run & 1 != 0) && stop == b'}' {
                    break;
                }

                // A member whose value is nested, or something that doesn't belong here, or the row is full.
                if unlikely(run & 1 == 0 || stop & 0x42 != 0x42) {
                    if run == ROW {
                        continue;
                    }
                    failed!(Syntax, *idx.add(e + 1 + (run & 1)));
                }
                let kp = idx.add(e);
                let (p, c) = (*kp as usize, *kp.add(1) as usize);
                if unlikely(*kp.add(2) as usize != c + 1) {
                    failed!(BadValue, c + 1);
                }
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
                    }
                } else {
                    d = find::<HOW>(cx, obj, p, c);
                    diff = compare(key, d);
                }
                let after;
                if likely(diff.at_most_first() & (*key == b'"')) && (diff.first() || (*d).how.nothing == UNWANTED as usize) {
                    (seen, _) = seen.add((*d).mark);
                    // Nested values can own memory, so this has to be ruled out before going further.
                    if unlikely(seen.duplicate()) {
                        failed!(DuplicateField, p);
                    }
                    if (buf.add(c + 1) as *const [u8; 2]).read() == *b"[]"
                        && matches!((*d).lit[0], NOT_PLAIN_LIST | NOT_PLAIN_LENT)
                        && *kp.add(4) as usize == c + 3
                    {
                        // An empty list, which is what is there already.
                        e += 4;
                        more = *kinds.add(e) == b',';
                        continue;
                    }
                    if (*d).lit[0] == NOT_PLAIN_LENT {
                        if let Some(n) = many::lend(cx, kp.add(2), cur, dst.add((*d).off as usize), (*d).target as usize) {
                            // A short list of scalars.
                            cur += n;
                            e += n + 3;
                            if unlikely(idx.add(e) >= cx.limit.get()) {
                                cx.queued.set(cur);
                                if !cx.make_room(idx.add(e)) {
                                    return fail;
                                }
                                cur = cx.cursor();
                            }
                            more = *kinds.add(e) == b',';
                            continue;
                        }
                    }
                    cx.queued.set(cur);
                    let mut inner = ptr::null_mut();
                    if (*d).how.nothing == UNWANTED as usize {
                        after = cx.skip_member(kp);
                    } else {
                        let field = dst.add((*d).off as usize);
                        (after, inner) = ((*d).how.walk)(cx, kp.add(2), field, (*d).target);
                    }
                    if !inner.is_null() {
                        let object = (*d).target as *const Object;
                        if likely(depth < FRAMES && after < cx.limit.get()) {
                            frames[depth].write(Frame { dst, obj, seen, next });
                            depth += 1;
                            dst = inner;
                            obj = object;
                            cur = cx.cursor();
                            e = after.offset_from(idx) as usize;
                            continue 'object;
                        }
                        let (after, _) = structs::<STRICT, HOW>(cx, after, inner, inner, 0, object);
                        if unlikely(after.is_null()) || !cx.make_room(after) {
                            return fail;
                        }
                        cur = cx.cursor();
                        e = after.offset_from(idx) as usize;
                        more = *kinds.add(e) == b',';
                        continue;
                    }
                } else {
                    cx.queued.set(cur);
                    (after, seen) = member::<Few>(cx, kp, dst, obj, seen);
                }
                if unlikely(after.is_null()) || !cx.make_room(after) {
                    return fail;
                }
                cur = cx.cursor();
                e = after.offset_from(idx) as usize;
                more = *kinds.add(e) == b',';
            }
            // The end of this struct, and maybe of those around it.
            loop {
                let kp = finish(cx, idx.add(e), obj, seen, STRICT || in_order);
                if unlikely(kp.is_null()) {
                    cx.queued.set(cur);
                    return fail;
                }
                e += 1;
                let comma = *kinds.add(e) == b',';
                if depth == 0 {
                    // On to the next one if there is one and there is room for it.
                    if dst != last && comma && *kp.add(1) == *kp + 1 && kp < cx.limit.get() {
                        e += 1;
                        dst = dst.add(size);
                        continue 'object;
                    }
                    cx.queued.set(cur);
                    return (kp, dst);
                }
                depth -= 1;
                Frame { dst, obj, seen, next } = frames[depth].assume_init();
                // (The structs around this one may have many more members.)
                if unlikely(kp >= cx.limit.get()) {
                    cx.queued.set(cur);
                    if !cx.make_room(kp) {
                        return fail;
                    }
                    cur = cx.cursor();
                }
                if comma {
                    break;
                }
            }
            more = true;
        }
    }
}

/// Deals with a scalar that isn't simply queued, given the descriptor that is the only one that can be right, and
/// how the key differs from that: where something nested is expected, a key that is too long to be
/// recognized by its first bytes, and so on. The number of members is reset.
#[inline(never)]
unsafe fn other<const STRICT: bool>(
    cx: &Cx<'static>,
    e: usize,
    dst: *mut u8,
    obj: *const Object,
    seen: Few,
    d: *const Desc,
    diff: Diff,
) -> (bool, Few) {
    let kp = cx.idx.add(e);
    let (p, c) = (*kp as usize, *kp.add(1) as usize);
    let kind = (*d).lit[0];
    if diff.first() && *cx.buf.add(p + 1) == b'"' {
        let null = (cx.buf.add(c + 1) as *const [u8; 4]).read() == *b"null" && *kp.add(2) as usize == c + 5;
        if kind == NOT_PLAIN_OTHER {
            // Nobody wants it anyway.
            let cur = cx.cursor();
            Queue::write(cx.queue, cur, UNWANTED as u8, dst, span(kp.add(1)));
            cx.queued.set(cur + STRICT as usize);
            return (true, seen.add((*d).mark).0);
        }
        if null && kind == NOT_PLAIN_NULLABLE {
            // This is what is there already.
            return (true, seen.add((*d).mark).0);
        }
    }
    let (after, seen) = member::<Few>(cx, kp, dst, obj, seen);
    (!after.is_null() && cx.make_room(after), seen)
}
