//! Compares results with serde_json's on whole documents: generated bid requests,
//! real ones from Prebid Server's tests, and the usual benchmark files.
//!
//! `bench/get_data.sh` fetches the documents. Without them the tests pass without doing
//! anything.
#[path = "../bench/src/rtb.rs"]
#[allow(dead_code)]
mod rtb;
#[path = "../bench/src/std_corpora/mod.rs"]
#[allow(dead_code)]
mod std_corpora;

use lanejson::ToJson;
use rtb::BidRequest;
use std_corpora::{citm_catalog::CitmCatalog, twitter::Twitter};

mod ways;
use ways::{parser, WAYS};

fn read(name: &str) -> Vec<u8> {
    let p = format!("{}/bench/data/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(p).unwrap_or_else(|_| {
        eprintln!("skipped: {name} is missing, run bench/get_data.sh");
        vec![]
    })
}
fn lines(name: &str) -> Vec<Vec<u8>> {
    read(name).split(|&c| c == b'\n').filter(|l| !l.is_empty()).map(|l| l.to_vec()).collect()
}
fn whole(name: &str) -> Vec<Vec<u8>> {
    let d = read(name);
    if d.is_empty() {
        vec![]
    } else {
        vec![d]
    }
}

/// The same document with whitespace in every place it is allowed.
fn spread(doc: &[u8]) -> Vec<u8> {
    let (mut out, mut inside, mut escaped) = (vec![b'\n'], false, false);
    for &c in doc {
        if inside {
            out.push(c);
            (inside, escaped) = (escaped || c != b'"', !escaped && c == b'\\');
        } else if b"{}[],:".contains(&c) {
            out.extend([b' ', b'\t', c, b'\r', b'\n']);
        } else {
            out.push(c);
            inside = c == b'"';
        }
    }
    out.push(b' ');
    out
}

macro_rules! check {
    ($t:ident, $docs:expr) => {{
        let mut p = parser();
        let (mut done, mut refused) = (0, 0);
        let docs = $docs;
        // (A single one is read in all ways.)
        let (times, turn) = if docs.len() == 1 { (WAYS as usize, 1) } else { (1, 100) };
        for (i, d) in (0..times).flat_map(|_| &docs).enumerate() {
            if i % turn == 0 {
                p = parser();
            }
            assert_eq!(p.validate(d), Ok(()));
            let want = serde_json::from_slice::<$t>(d);
            let got = p.parse::<$t>(d);
            let Ok(want) = want else {
                // Valid JSON that doesn't fit the struct.
                assert!(got.is_err());
                refused += 1;
                continue;
            };
            assert_eq!(want, got.unwrap());
            let wide = spread(d);
            assert_eq!(want, p.parse::<$t>(&wide).unwrap());
            let mut p2 = parser();
            assert_eq!(want, p2.parse_borrowed::<$t>(d).unwrap());

            let text = lanejson::to_vec(&want);
            assert_eq!(String::from_utf8_lossy(&text), serde_json::to_string(&want).unwrap());
            assert_eq!(want, p.parse::<$t>(&text).unwrap());
            done += 1;
        }
        println!("{done} documents equal, {refused} refused by both");
        done
    }};
}

#[test]
fn generated_bid_requests() {
    for f in ["rtb_mixed.ndjson", "rtb_one.ndjson", "rtb_shuffled.ndjson"] {
        check!(BidRequest, lines(f));
    }
}
#[test]
fn prebid_requests() {
    check!(BidRequest, lines("prebid.ndjson"));
}
#[test]
fn twitter() {
    check!(Twitter, whole("twitter.json"));
}
#[test]
fn citm_catalog() {
    check!(CitmCatalog, whole("citm_catalog.json"));
}

/// `parse_borrowed` has to hand out plain `&str`s even for strings with escapes.
#[test]
fn borrowed_strings() {
    #[derive(lanejson::FromJson, ToJson, serde::Serialize, PartialEq, Debug)]
    struct S<'a> {
        a: &'a str,
        b: Vec<&'a str>,
        c: std::collections::BTreeMap<&'a str, &'a str>,
    }
    let doc = br#"{"a":"x\ty\u00e9\ud83d\ude00","b":["","\\","plain","\"q\""],"c":{"k\n1":"v\/1","k2":"v2"}}"#;
    for _ in 0..WAYS {
        let mut p = parser();
        for _ in 0..5 {
            assert!(p.parse::<S>(doc).is_err());
            let s: S = p.parse_borrowed(doc).unwrap();
            assert_eq!(s.a, "x\tyé😀");
            assert_eq!(s.b, ["", "\\", "plain", "\"q\""]);
            assert_eq!(s.c, [("k\n1", "v/1"), ("k2", "v2")].into());
            assert_eq!(lanejson::to_string(&s), serde_json::to_string(&s).unwrap());
        }
    }
}
