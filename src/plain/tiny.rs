//! What takes the place of `wide/tiny.rs` for processors without the instructions it needs: nothing.
#![allow(dead_code)]

use crate::de::Cx;
use crate::schema::Lane;

pub(crate) const LONGEST: usize = 0;
pub(crate) struct Tiny;
pub(crate) struct Name<'a> {
    pub name: &'a [u8],
    pub lane: Option<u8>,
    pub number: u8,
    pub offset: u32,
}
impl Tiny {
    pub fn new(_: &[Name], _: u64) -> Option<Box<Tiny>> {
        None
    }
}
pub(crate) struct Last;
impl Last {
    pub fn new() -> Last {
        Last
    }
}
pub(crate) unsafe fn read(_: &mut Cx<'static>, _: &Tiny, _: *const Lane, _: &[u8], _: *mut u8, _: &mut Last, _: bool) -> Option<bool> {
    None
}
