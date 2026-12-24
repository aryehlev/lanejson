//! An allocator that puts everything side by side: with no more room, and no better aligned than asked for. What is freed is
//! overwritten, and most of it is soon used again, also what is next to something large. So whatever relies on there being
//! something between two pieces of memory goes wrong with it, while it would only do so once in a while with the usual one.
use std::alloc::{GlobalAlloc, Layout, System};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

const ARENA: usize = 1 << 30;
const SLOTS: usize = 1 << 14;
/// Those of at least so many bytes are only used again if half of the arena is gone.
const LARGE: usize = 4096;
/// Those with more are from the usual allocator, unless it is a multiple of that. (There are too many different ones.)
const HUGE: usize = 8192;
/// What there is next to all large ones: its size, and in the lowest byte its alignment. Without that it is random.
#[allow(dead_code)]
pub static NEIGHBOR: AtomicUsize = AtomicUsize::new(0);

/// (If there is nothing left of the arena, the usual allocator has to help out.)
pub struct Tight {
    taken: AtomicBool,
    state: std::cell::UnsafeCell<State>,
}
struct State {
    next: *mut u8,
    left: usize,
    random: u32,
    /// Small ones that somebody asked for lately.
    lately: [(usize, usize); 64],
    /// The block of each size and alignment that was freed last. It says which one was freed before it.
    free: [(usize, usize, *mut u8); SLOTS],
}
unsafe impl Sync for Tight {}

impl Tight {
    pub const fn new() -> Tight {
        let state = State { next: ptr::null_mut(), left: 0, random: 1, lately: [(0, 0); 64], free: [(0, 0, ptr::null_mut()); SLOTS] };
        Tight { taken: AtomicBool::new(false), state: std::cell::UnsafeCell::new(state) }
    }
    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        while self.taken.swap(true, Ordering::Acquire) {
            std::hint::spin_loop();
        }
        // Safety: nobody else has it now.
        let t = f(unsafe { &mut *self.state.get() });
        self.taken.store(false, Ordering::Release);
        t
    }
}
impl State {
    fn random(&mut self) -> usize {
        self.random = self.random.wrapping_mul(0x9E37_79B1).wrapping_add(0x7F4A_7C15);
        self.random as usize >> 8
    }
    fn slot(&mut self, l: Layout) -> &mut (usize, usize, *mut u8) {
        let mut i = l.size().wrapping_mul(31).wrapping_add(l.align()) % SLOTS;
        while self.free[i].1 != 0 && (self.free[i].0, self.free[i].1) != (l.size(), l.align()) {
            i = (i + 1) % SLOTS;
        }
        (self.free[i].0, self.free[i].1) = (l.size(), l.align());
        &mut self.free[i]
    }
    /// One that nobody had before, or null if there is nothing left.
    unsafe fn fresh(&mut self, l: Layout) -> *mut u8 {
        if self.next.is_null() {
            (self.next, self.left) = (System.alloc(Layout::from_size_align_unchecked(ARENA, 4096)), ARENA);
        }
        let skip = self.next.align_offset(l.align());
        if self.next.is_null() || skip + l.size() > self.left {
            return ptr::null_mut();
        }
        let p = self.next.add(skip);
        self.next = p.add(l.size());
        self.left -= skip + l.size();
        p
    }
    unsafe fn release(&mut self, p: *mut u8, l: Layout) {
        p.write_bytes(0xA5, l.size());
        // (The smallest ones have no room for an address.)
        if l.size() >= 8 {
            let slot = self.slot(l);
            (p as *mut *mut u8).write_unaligned(slot.2);
            slot.2 = p;
        }
    }
    /// Something small that is free, for the next one who asks for as much.
    unsafe fn neighbor(&mut self) {
        let i = self.random() % self.lately.len();
        let (size, align) = match NEIGHBOR.load(Ordering::Relaxed) {
            0 => self.lately[i],
            n => (n >> 8, n & 0xFF),
        };
        if size != 0 {
            let l = Layout::from_size_align_unchecked(size, align);
            let p = self.fresh(l);
            if !p.is_null() {
                self.release(p, l);
            }
        }
    }
}
fn is_elsewhere(l: Layout) -> bool {
    l.size() > HUGE && l.size() % HUGE != 0 || usual()
}
/// Whether this is only to be the usual allocator. That's the one that sanitizers and Valgrind know. (For the latter set
/// `USUAL_ALLOCATOR=1`.)
fn usual() -> bool {
    extern "C" {
        fn getenv(name: *const std::ffi::c_char) -> *const std::ffi::c_char;
    }
    static USUAL: AtomicU8 = AtomicU8::new(2);
    let mut usual = USUAL.load(Ordering::Relaxed);
    if usual == 2 {
        // Safety: nobody changes the environment.
        usual = (cfg!(exact_buffers) || unsafe { !getenv(c"USUAL_ALLOCATOR".as_ptr()).is_null() }) as u8;
        USUAL.store(usual, Ordering::Relaxed);
    }
    usual == 1
}
unsafe impl GlobalAlloc for Tight {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if is_elsewhere(l) {
            return System.alloc(l);
        }
        self.with(|s| {
            let large = l.size() >= LARGE;
            let short = !s.next.is_null() && s.left < ARENA / 2;
            let mut p = ptr::null_mut();
            if short || !large && s.random() % 4 != 0 {
                let slot = s.slot(l);
                p = slot.2;
                if !p.is_null() {
                    slot.2 = (p as *mut *mut u8).read_unaligned();
                }
            }
            if !large {
                let i = s.random() % s.lately.len();
                s.lately[i] = (l.size(), l.align());
            }
            if p.is_null() {
                if large {
                    s.neighbor();
                }
                p = s.fresh(l);
                if large {
                    s.neighbor();
                }
            }
            if p.is_null() {
                p = System.alloc(l);
            }
            if !p.is_null() {
                p.write_bytes(0x5A, l.size());
            }
            p
        })
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if is_elsewhere(l) {
            return System.dealloc(p, l);
        }
        self.with(|s| {
            let end = s.next as usize + s.left;
            if (end - ARENA..end).contains(&(p as usize)) {
                s.release(p, l)
            } else {
                System.dealloc(p, l)
            }
        })
    }
}
