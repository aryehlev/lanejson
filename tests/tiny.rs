//! Messages that are short and flat, which are read in a way of their own.
use lanejson::{FromJson, Parser};
use serde::Deserialize;
use std::borrow::Cow;

mod ways;

#[derive(Debug, PartialEq, Deserialize, FromJson)]
struct Tiny<'a> {
    #[serde(borrow)]
    id: Cow<'a, str>,
    price: Option<f64>,
    #[serde(default)]
    ts: u64,
    n: Option<i32>,
    #[serde(default)]
    ok: bool,
    #[serde(borrow, rename = "ref", alias = "referrer")]
    from: Option<Cow<'a, str>>,
    #[serde(default)]
    small: u8,
    own: Option<String>,
    #[serde(default)]
    list: Vec<u32>,
    inner: Option<Inner>,
}
#[derive(Debug, PartialEq, Deserialize, FromJson)]
struct Inner {
    x: i64,
}
/// Nothing is required here, and there are keys of 14 and 15 characters.
#[derive(Debug, PartialEq, Deserialize, FromJson)]
struct Loose {
    a: Option<u32>,
    bc: Option<bool>,
    connectiontype: Option<u16>,
    playbackmethods: Option<u16>,
}

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }
    fn of<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.below(all.len())]
    }
}
fn number(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn value(r: &mut Rng) -> String {
    match r.below(12) {
        0 => r.below(300).to_string(),
        1 => (r.below(1 << 40) as u64 * 1000).to_string(),
        2 => format!("-{}", 1 + r.below(1 << 33)),
        3 => format!("{}.{}", r.below(1000), r.below(100_000)),
        4 => r
            .of(&["true", "false", "null", "[]", "[1,2]", "{\"x\":1}", "{}", "1e3", "0.5", "-0.5", "01", "tru", "nul", "\"\\n\"", "\"é\""])
            .into(),
        5 => "null".into(),
        6 => r.of(&["true", "false"]).into(),
        _ => format!("\"{}\"", &"abc, :{}[]xyz0123456789-the quick brown fox"[..r.below(42)]),
    }
}
const KEYS: &[&str] = &[
    "id",
    "id",
    "id",
    "price",
    "ts",
    "n",
    "ok",
    "ref",
    "referrer",
    "small",
    "own",
    "list",
    "inner",
    "x",
    "",
    "unknown",
    "a",
    "bc",
    "connectiontype",
    "connectionType",
    "playbackmethods",
    "a longer key than there is",
    "pric",
    "prices",
    "i",
    "\\u0069d",
];

fn check<'a, T: PartialEq + std::fmt::Debug + Deserialize<'a> + FromJson<'a>>(p: &mut Parser, text: &'a str) -> bool {
    let want = serde_json::from_str::<T>(text);
    p.check_unknown(true);
    let got = p.parse::<T>(text.as_bytes());
    match (&want, &got) {
        (Ok(a), Ok(b)) => assert_eq!(a, b, "{text}"),
        (Err(_), Err(_)) => {}
        // (This is an integer to us, but not to serde_json.)
        (Err(_), Ok(_)) if text.contains("-0") => {}
        _ => panic!("serde_json: {want:?}\nlanejson: {got:?}\n{text}"),
    }
    p.check_unknown(false);
    if let Ok(want) = &want {
        assert_eq!(&p.parse::<T>(text.as_bytes()).unwrap(), want, "{text}");
        let mut q = Parser::new();
        for _ in 0..2 {
            // (Once in the usual way and once in the other.)
            let copy = text.as_bytes().to_vec();
            assert!(q.parse::<T>(unsafe { std::mem::transmute::<&[u8], &'a [u8]>(&copy) }).is_ok_and(|v| v == *want), "{text}");
        }
    } else {
        // (Mistakes in unknown values may go unnoticed.)
        let _ = p.parse::<T>(text.as_bytes());
    }
    want.is_ok()
}

#[test]
fn same_as_serde_json() {
    let mut r = Rng(number("SEED", 1) | 1);
    let mut p = Parser::new();
    let (mut good, mut bad) = (0, 0);
    for round in 0..number("FUZZ", 60_000) {
        if round % 1000 == 0 {
            // (The others read these like any other message.)
            p = if round % 2000 == 0 { Parser::new() } else { ways::parser() };
        }
        let n = r.below(10);
        let loose = r.below(3) == 0;
        let mut members: Vec<String> = vec![];
        for i in 0..n {
            let key = if i == 0 && !loose { "id" } else { KEYS[r.below(KEYS.len())] };
            let v = match key {
                "id" | "ref" | "referrer" | "own" if r.below(9) != 0 => {
                    format!("\"{}\"", &"0123456789abcdefghijklmnopqrstuvwxyz :,{}"[..r.below(40)])
                }
                "price" if r.below(9) != 0 => format!("{}.{}", r.below(100), r.below(10_000)),
                "ts" | "small" | "a" | "connectiontype" | "playbackmethods" if r.below(9) != 0 => r.below(256).to_string(),
                "ok" | "bc" if r.below(9) != 0 => r.of(&["true", "false"]).into(),
                "list" if r.below(9) != 0 => r.of(&["[]", "[1,2]"]).into(),
                "inner" if r.below(9) != 0 => r.of(&["null", "{\"x\":-5}"]).into(),
                "n" if r.below(9) != 0 => (r.below(1000) as i32 - 1200).to_string(),
                _ => value(&mut r),
            };
            let space = |r: &mut Rng| if round % 4 == 0 { r.of(&["", " ", "  ", "\n\t"]) } else { "" };
            let (a, b, c, d) = (space(&mut r), space(&mut r), space(&mut r), space(&mut r));
            members.push(format!("{a}\"{key}\"{b}:{c}{v}{d}"));
        }
        // (No field twice, mostly.)
        if r.below(20) != 0 {
            let mut seen = std::collections::HashSet::new();
            members.retain(|m| {
                seen.insert(m.trim_start().split(':').next().unwrap().trim_end().replace("referrer", "ref").replace("\\u0069", "i"))
            });
        }
        let text = format!("{{{}}}", members.join(","));
        let check = |p: &mut Parser, text: &str| if loose { check::<Loose>(p, text) } else { check::<Tiny>(p, text) };
        *if check(&mut p, &text) { &mut good } else { &mut bad } += 1;
        for _ in 0..4 {
            let mut t = text.clone().into_bytes();
            let at = r.below(t.len());
            let c = b"{}[],:\"\\ 01-+.eEtfnaul\n\x01"[r.below(24)];
            match r.below(4) {
                0 => t[at] = c,
                1 => t.insert(at, c),
                2 => drop(t.remove(at)),
                _ => t.truncate(at),
            }
            if let Ok(t) = std::str::from_utf8(&t) {
                *if check(&mut p, t) { &mut good } else { &mut bad } += 1;
            }
        }
    }
    println!("{good} good, {bad} bad");
    assert!(good > 10_000 || number("FUZZ", 60_000) < 60_000, "{good} {bad}");
}
