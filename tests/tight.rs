//! Tests from other files once more, with an allocator that puts everything side by side. (`lists.rs` isn't among them, as it
//! always has that one.)
use lanejson::{FromJson, Parser};
use serde::Deserialize;
use std::sync::atomic::Ordering::Relaxed;

mod memory;

#[path = "fuzz.rs"]
mod fuzz;
#[path = "same.rs"]
mod same;
#[path = "tiny.rs"]
mod tiny;
#[path = "unknown.rs"]
mod unknown;
#[path = "wide.rs"]
mod wide;

#[global_allocator]
static ALL: memory::Tight = memory::Tight::new();

#[derive(FromJson, Deserialize, PartialEq, Debug, Clone)]
struct Item {
    a: Option<u32>,
    b: String,
}
/// Lists with memory of their own, and in what is borrowed from the parser.
#[derive(FromJson, PartialEq, Debug)]
struct Mixed<'a> {
    words: Vec<String>,
    nums: Vec<u32>,
    flags: Vec<bool>,
    items: Vec<Item>,
    lent: &'a [u16],
    texts: &'a [&'a str],
}

/// Lists right before and after what a parser lends.
#[test]
fn next_to_what_is_lent() {
    let sizes = [(size_of::<String>(), 8), (4, 4), (1, 1), (size_of::<Item>(), 8)];
    for round in 0..200 {
        let (kind, n) = (round % 4, 1 + round / 4 % 10);
        let len = |k: usize| if k == kind { n } else { [2, 1, 3, 1][k] };
        memory::NEIGHBOR.store((n * sizes[kind].0) << 8 | sizes[kind].1, Relaxed);
        for way in [0, 3, 4, 5, 1] {
            let mut p = Parser::new();
            p.only(way);
            for i in 0..12 {
                let words: Vec<String> = (0..len(0)).map(|k| format!("word {i} {k}")).collect();
                let nums: Vec<u32> = (0..len(1)).map(|k| (1000 * i + k) as u32).collect();
                let flags: Vec<bool> = (0..len(2)).map(|k| (i + k) % 3 == 0).collect();
                let items: Vec<Item> = (0..len(3)).map(|k| Item { a: Some((i * k) as u32), b: format!("{k}, {i}") }).collect();
                let lent: Vec<u16> = (0..n).map(|k| (7 * i + k) as u16).collect();
                let texts: Vec<&str> = (0..n).map(|k| &"some text of any length"[..i + k]).collect();
                let all: Vec<String> = items.iter().map(|x| format!("{{\"a\":{},\"b\":{:?}}}", x.a.unwrap(), x.b)).collect();
                let doc = format!(
                    "{{\"words\":{words:?},\"nums\":{nums:?},\"flags\":{flags:?},\"items\":[{}],\"lent\":{lent:?},\"texts\":{texts:?}}}",
                    all.join(",")
                );
                let doc = doc.replace("\", \"", "\",\"");
                assert_eq!(
                    p.parse_borrowed::<Mixed>(doc.as_bytes()).unwrap(),
                    Mixed { words, nums, flags, items, lent: &lent, texts: &texts },
                    "way {way}, message {i}: {doc}"
                );
            }
        }
    }
    memory::NEIGHBOR.store(0, Relaxed);
}
