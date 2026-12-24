//! Parsers for tests, which read messages in all the ways there are.
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

/// How many ways there are. See `Parser::only`.
#[allow(dead_code)]
pub const WAYS: u8 = 6;

/// A new parser. `WAY=<n>` says in which way it reads messages, otherwise they take turns.
#[allow(dead_code)]
pub fn parser() -> lanejson::Parser {
    static NEXT: AtomicU8 = AtomicU8::new(0);
    let way = std::env::var("WAY").ok().and_then(|w| w.parse().ok());
    one_that_reads(way.unwrap_or_else(|| NEXT.fetch_add(1, Relaxed) % WAYS))
}

#[allow(dead_code)]
pub fn one_that_reads(way: u8) -> lanejson::Parser {
    let mut p = lanejson::Parser::new();
    p.only(way);
    p
}
