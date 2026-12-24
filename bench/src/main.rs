//! Throughput comparison. Every library fills the same Rust structs from the
//! same bytes; passes are interleaved so machine noise hits all of them alike.
//!
//! With `COLD=1` in the environment it does something else before each document, like a server
//! (see `timing::other_work`), and then only times parsing, on fewer documents.
//!
//! Arguments are the corpora: mixed one shuffled prebid, the same with `few_` before it for
//! structs that have only some of the fields, twitter and citm. All if there are none.
mod few;
mod few_ref;
mod few_slice;
mod rtb;
mod rtb_ref;
mod rtb_slice;
mod std_corpora;
mod timing;

use std::hint::black_box;

#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

const DATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/data/");

fn lines(name: &str) -> Vec<Vec<u8>> {
    let b = std::fs::read(format!("{DATA}{name}")).expect("run bench/get_data.sh first");
    b.split(|&c| c == b'\n').filter(|l| !l.is_empty()).map(|l| l.to_vec()).collect()
}
fn whole(name: &str) -> Vec<Vec<u8>> {
    vec![std::fs::read(format!("{DATA}{name}")).expect("run bench/get_data.sh first")]
}

struct Row {
    lib: &'static str,
    best: timing::Samples,
}

fn report(title: &str, docs: usize, bytes: usize, rows: &mut Vec<Row>) {
    println!("\n{title}  ({docs} docs, {} B avg)", bytes / docs);
    rows.retain(|r| wanted(r.lib) && !r.best.is_empty());
    let ns: Vec<f64> = rows.iter_mut().map(|r| r.best.ns()).collect();
    let rival = rows.iter().zip(&ns).filter(|(r, _)| !r.lib.starts_with("lanejson")).map(|(_, n)| *n).fold(f64::MAX, f64::min);
    for (r, n) in rows.iter().zip(&ns) {
        let speed = if rival < f64::MAX { format!("  {:>5.2}x the best other", rival / n) } else { String::new() };
        println!("  {:<22} {:>9.0} ns/doc  {:>6.2} GB/s{speed}", r.lib, n, bytes as f64 / docs as f64 / n);
    }
}

/// `ONLY=<name>` leaves the other libraries out, and with them their effect on the
/// caches. `ONLY==<name>` has to match exactly.
fn wanted(lib: &str) -> bool {
    std::env::var("ONLY").map_or(true, |o| o.strip_prefix('=').map_or_else(|| lib.contains(&o), |o| lib == o))
}

/// Makes the compiler produce the whole result, checks it, and drops it, without
/// moving it anywhere.
#[inline(always)]
fn check<T, E>(r: Result<T, E>) {
    black_box(&r);
    assert!(r.is_ok());
}

macro_rules! rows {
    ($n:expr, $($lib:expr),*) => { vec![$(Row { lib: $lib, best: timing::Samples::new($n) }),*] };
}

/// `T` is a macro parameter rather than a generic because its lifetime differs per call.
///
/// `$borrowed` is the type for when strings may live in the parser, and `$lists` the one for when lists
/// may as well (if there is one).
macro_rules! corpus {
    ($title:expr, $docs:expr, $rounds:expr, $t:path, $borrowed:path, $lists:path, $has_lists:expr, $write:expr) => {{
        // (A few of Prebid's test requests lack an `id`, which the struct requires.)
        let mut docs: Vec<Vec<u8>> = $docs.into_iter().filter(|d| serde_json::from_slice::<$t>(d).is_ok()).collect();

        let mut parser = lanejson::Parser::new();
        let mut parser2 = lanejson::Parser::new();
        let mut parser3 = lanejson::Parser::new();
        let mut parser4 = lanejson::Parser::new();
        parser3.check_unknown(false);
        parser4.check_unknown(false);
        // Same answers first, speed second. (This is also when lanejson learns what the messages are like.)
        for d in &docs {
            let a: $t = serde_json::from_slice(d).unwrap();
            let b: $t = parser.parse(d).unwrap();
            assert!(a == b, "lanejson and serde_json disagree");
            let c: $t = sonic_rs::from_slice(d).unwrap();
            assert!(a == c, "sonic-rs and serde_json disagree");
            let text = serde_json::to_vec(&a).unwrap();
            assert_eq!(lanejson::to_vec(&a), text, "serializers disagree");
            assert_eq!(lanejson::to_vec(&parser2.parse_borrowed::<$borrowed>(d).unwrap()), text);
            assert_eq!(lanejson::to_vec(&parser3.parse_borrowed::<$borrowed>(d).unwrap()), text);
            assert_eq!(lanejson::to_vec(&parser4.parse_borrowed::<$lists>(d).unwrap()), text);
        }
        if timing::cold() {
            let n = docs.len();
            let mut i = 0;
            docs.retain(|_| {
                i += 1;
                (i - 1) % n.div_ceil(400) == 0
            });
        }
        let docs = docs;
        let bytes: usize = docs.iter().map(|d| d.len()).sum();
        let before = |i: usize| timing::before(&docs[i]);

        let mut rows = rows!(
            docs.len(),
            "serde_json",
            "sonic-rs",
            "sonic-rs (unchecked)",
            "simd-json",
            "lanejson",
            "lanejson (in place)",
            "lanejson (unchecked)",
            "lanejson (lists borrowed)"
        );
        let mut scratch: Vec<u8> = Vec::with_capacity(1 << 21);
        let mut sj = simd_json::Buffers::default();
        for _ in 0..$rounds {
            if wanted(rows[0].lib) {
                rows[0].best.pass_after(before, |i| {
                    check(serde_json::from_slice::<$t>(black_box(&docs[i])));
                });
            }
            if wanted(rows[1].lib) {
                rows[1].best.pass_after(before, |i| {
                    check(sonic_rs::from_slice::<$t>(black_box(&docs[i])));
                });
            }
            if wanted(rows[2].lib) {
                rows[2].best.pass_after(before, |i| {
                    check(unsafe { sonic_rs::from_slice_unchecked::<$t>(black_box(&docs[i])) });
                });
            }
            // simd-json parses in place, so it gets a fresh copy, untimed.
            if wanted(rows[3].lib) {
                timing::Samples::pass_with(&mut [&mut rows[3].best], docs.len(), |i, t| {
                    before(i);
                    scratch.clear();
                    scratch.extend_from_slice(&docs[i]);
                    let a = timing::ticks();
                    check(simd_json::serde::from_slice_with_buffers::<$t>(black_box(&mut scratch), &mut sj));
                    t[0] = timing::ticks() - a;
                });
            }
            if wanted(rows[4].lib) {
                rows[4].best.pass_after(before, |i| {
                    check(parser.parse::<$t>(black_box(&docs[i])));
                });
            }
            // The closest to what the C++ libraries are given to do: fill in a struct that
            // is there already, with strings that point into the input or the parser.
            if wanted(rows[5].lib) {
                rows[5].best.pass_after(before, |i| {
                    let mut v = None;
                    let ok = parser2.parse_borrowed_into::<$borrowed>(black_box(&docs[i]), &mut v).is_ok();
                    black_box(&v);
                    assert!(ok);
                });
            }
            // simdjson doesn't check what it skips either.
            if wanted(rows[6].lib) {
                rows[6].best.pass_after(before, |i| {
                    let mut v = None;
                    let ok = parser3.parse_borrowed_into::<$borrowed>(black_box(&docs[i]), &mut v).is_ok();
                    black_box(&v);
                    assert!(ok);
                });
            }
            if $has_lists && wanted(rows[7].lib) {
                rows[7].best.pass_after(before, |i| {
                    let mut v = None;
                    let ok = parser4.parse_borrowed_into::<$lists>(black_box(&docs[i]), &mut v).is_ok();
                    black_box(&v);
                    assert!(ok);
                });
            }
        }
        report(&format!("PARSE {}", $title), docs.len(), bytes, &mut rows);

        if $write && !timing::cold() {
            let vals: Vec<$t> = docs.iter().map(|d| serde_json::from_slice(d).unwrap()).collect();
            let out: usize = vals.iter().map(|v| lanejson::to_vec(v).len()).sum();
            let mut rows = rows!(docs.len(), "serde_json", "sonic-rs", "simd-json", "lanejson");
            let mut buf: Vec<u8> = Vec::with_capacity(1 << 20);
            let mut w = lanejson::Writer::with_capacity(1 << 20);
            for _ in 0..$rounds {
                if wanted(rows[0].lib) {
                    rows[0].best.pass(|i| {
                        buf.clear();
                        serde_json::to_writer(&mut buf, black_box(&vals[i])).unwrap();
                        black_box(&buf);
                    });
                }
                if wanted(rows[1].lib) {
                    rows[1].best.pass(|i| {
                        buf.clear();
                        sonic_rs::to_writer(&mut buf, black_box(&vals[i])).unwrap();
                        black_box(&buf);
                    });
                }
                if wanted(rows[2].lib) {
                    rows[2].best.pass(|i| {
                        buf.clear();
                        simd_json::to_writer(&mut buf, black_box(&vals[i])).unwrap();
                        black_box(&buf);
                    });
                }
                if wanted(rows[3].lib) {
                    rows[3].best.pass(|i| {
                        black_box(w.write(black_box(&vals[i])));
                    });
                }
            }
            report(&format!("WRITE {}", $title), docs.len(), out, &mut rows);
        }
    }};
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rounds: usize = std::env::var("ROUNDS").ok().and_then(|s| s.parse().ok()).unwrap_or(15);
    let want = |n: &str| args.is_empty() || args.iter().any(|a| n == a);
    use std_corpora::{citm_catalog::CitmCatalog, twitter::Twitter};
    let requests = [
        ("mixed", "bid requests, 12 exchanges mixed", "rtb_mixed.ndjson"),
        ("one", "bid requests, one exchange", "rtb_one.ndjson"),
        ("shuffled", "bid requests, keys shuffled every time", "rtb_shuffled.ndjson"),
        ("prebid", "real Prebid Server test requests", "prebid.ndjson"),
    ];
    for (name, title, file) in requests {
        if want(name) {
            corpus!(title, lines(file), rounds, rtb::BidRequest, rtb_ref::BidRequest, rtb_slice::BidRequest, true, true);
        }
    }
    for (name, title, file) in requests {
        if want(&format!("few_{name}")) {
            corpus!(
                format!("{title}, few fields"),
                lines(file),
                rounds,
                few::BidRequest,
                few_ref::BidRequest,
                few_slice::BidRequest,
                true,
                false
            );
        }
    }
    if want("twitter") {
        corpus!("twitter.json", whole("twitter.json"), rounds, Twitter, Twitter, Twitter, false, true);
    }
    if want("citm") {
        corpus!("citm_catalog.json", whole("citm_catalog.json"), rounds, CitmCatalog, CitmCatalog, CitmCatalog, false, true);
    }
}
