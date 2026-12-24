//! What takes the place of `wide` for all other processors.

pub(crate) const WIDE: bool = false;

pub(crate) mod many;
/// This is only done with AVX-512.
pub(crate) mod flow {
    use crate::de::Cx;

    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    pub(crate) enum Root {
        Struct(*const crate::schema::Struct),
        List(*const crate::schema::Struct, *const crate::schema::Make),
    }
    pub(crate) struct Links {
        #[allow(dead_code)]
        pub learn: Option<()>,
    }
    impl Links {
        pub fn new() -> Links {
            Links { learn: None }
        }
        pub fn grow(&mut self, _: usize) {}
    }
    pub(crate) unsafe fn copy(_: *const u8, _: *mut u8, _: usize) {}
    pub(crate) unsafe fn read(_: &Cx, _: &mut Links, _: Root, _: &crate::schema::Whole, _: *mut u8) -> Option<bool> {
        None
    }
}
pub(crate) mod same {
    pub(crate) const MOST: usize = 0;
    pub(crate) const LONGEST: usize = 0;
    pub(crate) struct Shapes;
    impl Shapes {
        pub fn awake(&mut self) -> bool {
            false
        }
        pub fn always(&mut self, _: u8) {}
        pub fn new() -> Box<Shapes> {
            Box::new(Shapes)
        }
    }
    #[allow(dead_code)]
    pub(crate) enum Way {
        Done(bool),
        Usual(Option<()>),
    }
    pub(crate) unsafe fn read(_: &crate::de::Cx, _: &crate::schema::Whole, _: *mut u8) -> Way {
        Way::Usual(None)
    }
}
pub(crate) mod scan;
pub(crate) mod skip;
pub(crate) mod tiny;
/// There is only one way to do that here.
pub(crate) mod walk {
    use crate::de::{objects, Cx, Few};
    use crate::schema::Object;

    #[allow(dead_code)]
    pub(crate) unsafe fn structs<const STRICT: bool, const HOW: u8>(
        cx: &Cx<'static>,
        kp: *const u32,
        dst: *mut u8,
        last: *mut u8,
        size: usize,
        obj: *const Object,
    ) -> (*const u32, *mut u8) {
        objects::<Few, STRICT, HOW>(cx, kp, dst, last, size, obj)
    }
}
