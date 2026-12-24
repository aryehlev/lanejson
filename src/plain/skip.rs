//! What `skip.rs` does, for processors without the instructions it needs: values that nobody wants are
//! checked while they are skipped, unless they needn't be.

use crate::de::Cx;

/// See the other one.
pub(crate) const JOINED: usize = usize::MAX;

pub(crate) const FEW: usize = 0;

/// Nothing is left for later, so there is nothing to note.
#[derive(Default)]
pub(crate) struct Notes;
impl Notes {
    pub fn skipped(&mut self) -> *mut u32 {
        std::ptr::null_mut()
    }
    pub fn grow(&mut self, _: usize) {}
    #[inline(always)]
    pub unsafe fn all(&self, _: &Cx, _: bool) -> bool {
        false
    }
    #[inline(always)]
    pub unsafe fn check(&mut self, _: &Cx, _: bool, _: usize) -> bool {
        true
    }
}

/// Finds the end of a nested value if it needn't be checked, and returns the entry after it. Null means
/// that it has to be read bracket by bracket.
#[inline(always)]
pub(crate) unsafe fn skip(cx: &Cx, kp: *const u32) -> *const u32 {
    if cx.strict {
        std::ptr::null()
    } else {
        end(cx, kp)
    }
}

#[inline(never)]
unsafe fn end(cx: &Cx, mut kp: *const u32) -> *const u32 {
    let last = cx.idx.add(cx.entries);
    if *cx.buf.add(*kp as usize) & 0x42 != 0x42 {
        // Not an opening bracket.
        return std::ptr::null();
    }
    let mut depth = 0;
    while kp <= last {
        // Of these characters only brackets have the sixth bit, and only opening ones the first.
        let c = *cx.buf.add(*kp as usize);
        depth += (c >> 6) as i32 * ((c & 2) as i32 - 1);
        if depth == 0 {
            // (Nothing may come between the bracket and the next entry.)
            let alone = *kp + 1 == *kp.add(1);
            return if alone { kp.add(1) } else { std::ptr::null() };
        }
        kp = kp.add(1);
    }
    std::ptr::null()
}
