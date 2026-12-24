//! What takes the place of `many.rs` for processors without the instructions it needs: nothing.

use crate::de::{Cx, FromJson};
use crate::queue::Tokens;

pub(crate) unsafe fn uints<'de, T: FromJson<'de>>(_: &Cx<'de>, _: Tokens, _: u64) -> bool {
    unreachable!()
}
pub(crate) unsafe fn strs<'de, T: FromJson<'de>>(_: &Cx<'de>, _: Tokens) -> bool {
    unreachable!()
}
pub(crate) unsafe fn numbers<'de, T: FromJson<'de>>(_: &Cx<'de>, _: Tokens) -> bool {
    unreachable!()
}
#[inline(always)]
pub(crate) fn reads<'de, T: FromJson<'de>>(_: &Cx) -> bool {
    false
}
pub(crate) unsafe fn list<'de, T: FromJson<'de>>(_: &Cx<'de>, _: *const u32, _: *mut T, _: usize) -> usize {
    unreachable!()
}
pub(crate) unsafe fn count_pairs<const N: usize>(_: &Cx, _: *const u32) -> usize {
    unreachable!()
}
pub(crate) unsafe fn pairs<const N: usize>(_: &Cx, _: *const u32, _: *mut f64, _: usize) -> bool {
    unreachable!()
}
#[inline(always)]
pub(crate) unsafe fn lend(_: &Cx, _: *const u32, _: usize, _: *mut u8, _: usize) -> Option<usize> {
    None
}

pub(crate) struct Families;
impl Families {
    pub fn new() -> Families {
        Families
    }
    pub fn add<'de, T: FromJson<'de>>(&mut self, _: usize) -> bool {
        false
    }
}
pub(crate) unsafe fn note_code(_: &Cx) {}
pub(crate) unsafe fn families(_: &Cx, _: &Families, _: usize) -> bool {
    unreachable!()
}
