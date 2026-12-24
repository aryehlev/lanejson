//! Messages that only differ in their values, most of them right and some wrong. Those with the same structure as an
//! earlier one are read in a way of their own. serde_json says what the result should be.
//!
//! `FUZZ=<rounds>` runs more rounds, `SEED=<n>` other ones.
use lanejson::{to_vec, FromJson, Parser, ToJson};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeMap;

mod ways;
use ways::one_that_reads;

#[derive(Serialize, Deserialize, FromJson, ToJson, PartialEq, Debug)]
struct All<'a> {
    #[serde(borrow)]
    id: Cow<'a, str>,
    name: Option<String>,
    #[serde(borrow)]
    text: Option<Cow<'a, str>>,
    n: Option<i64>,
    m: Option<u32>,
    #[serde(default)]
    small: u8,
    price: Option<f64>,
    #[serde(default)]
    real: f64,
    ok: Option<bool>,
    #[serde(default)]
    yes: bool,
    #[serde(default)]
    words: Vec<String>,
    #[serde(default)]
    nums: Vec<u32>,
    reals: Option<Vec<f64>>,
    #[serde(default)]
    flags: Vec<bool>,
    item: Option<Item>,
    #[serde(default)]
    items: Vec<Item>,
    next: Option<Box<Item>>,
    pair: Option<(u32, String)>,
    map: Option<BTreeMap<String, u32>>,
    lists: Option<Vec<Vec<u16>>>,
}
#[derive(Serialize, Deserialize, FromJson, ToJson, PartialEq, Debug)]
struct Item {
    a: Option<u32>,
    b: Option<String>,
    c: f64,
    #[serde(default)]
    d: Vec<u8>,
    deep: Option<Box<Item>>,
}
/// The same without memory of its own.
#[derive(FromJson, ToJson, Clone, Copy, PartialEq, Debug)]
struct Lent<'a> {
    id: &'a str,
    name: Option<&'a str>,
    text: Option<&'a str>,
    n: Option<i64>,
    m: Option<u32>,
    #[serde(default)]
    small: u8,
    price: Option<f64>,
    #[serde(default)]
    words: &'a [&'a str],
    #[serde(default)]
    nums: &'a [u32],
    reals: Option<&'a [f64]>,
    #[serde(default)]
    flags: &'a [bool],
    item: Option<LentItem<'a>>,
    #[serde(default)]
    items: &'a [LentItem<'a>],
}
#[derive(FromJson, ToJson, Clone, Copy, PartialEq, Debug)]
struct LentItem<'a> {
    a: Option<u32>,
    b: Option<&'a str>,
    c: f64,
    #[serde(default)]
    d: &'a [u8],
}

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
    fn of<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.below(all.len())]
    }
}

/// What a message looks like, without its values.
#[derive(Clone, Debug)]
enum Shape {
    Text,
    Int(usize),
    Real,
    Bool,
    Null,
    List(Vec<Shape>),
    Object(Vec<(String, Shape)>),
}
use Shape::*;

impl Shape {
    fn list(r: &mut Rng, one: impl Fn(&mut Rng) -> Shape) -> Shape {
        let n = [0, 1, 2, 3, 9, 20][r.below(6)];
        List((0..n).map(|_| one(r)).collect())
    }
    /// Any value.
    fn any(r: &mut Rng, depth: usize) -> Shape {
        match r.below(if depth > 0 { 8 } else { 5 }) {
            0 => Text,
            1 => Int(1 << 31),
            2 => Real,
            3 => Bool,
            4 => Null,
            5 => Shape::list(r, |r| Shape::any(r, 0)),
            6 => Shape::list(r, |r| Shape::any(r, depth - 1)),
            _ => Object((0..r.below(4)).map(|i| (format!("k{i}"), Shape::any(r, depth - 1))).collect()),
        }
    }
    fn item(r: &mut Rng, depth: usize) -> Shape {
        let mut all = vec![("c".to_string(), Real)];
        for key in ["a", "b", "d", "deep", "x"] {
            if r.below(2) == 0 {
                continue;
            }
            let v = match key {
                "a" => Int(1 << 20),
                "b" => Text,
                "d" => Shape::list(r, |_| Int(256)),
                "deep" if depth > 0 => Shape::item(r, depth - 1),
                "deep" => Null,
                _ => Shape::any(r, 2),
            };
            all.insert(r.below(all.len() + 1), (key.into(), v));
        }
        Object(all)
    }
    fn message(r: &mut Rng) -> Shape {
        let mut all = vec![("id".to_string(), Text)];
        let often = 1 + r.below(4);
        for key in [
            "name",
            "text",
            "n",
            "m",
            "small",
            "price",
            "real",
            "ok",
            "yes",
            "words",
            "nums",
            "reals",
            "flags",
            "item",
            "items",
            "next",
            "pair",
            "map",
            "lists",
            "other",
            "unknown",
            "a key that is longer than any other here",
        ] {
            if r.below(4) >= often {
                continue;
            }
            // Those that are read in another way whatever happens only now and then.
            if matches!(key, "pair" | "map" | "lists") && r.below(8) != 0 {
                continue;
            }
            let v = match key {
                "name" | "text" => Text,
                "n" => Int(1 << 40),
                "m" => Int(1 << 32),
                "small" => Int(256),
                "price" | "real" => Real,
                "ok" | "yes" => Bool,
                "words" => Shape::list(r, |_| Text),
                "nums" => Shape::list(r, |_| Int(1 << 32)),
                "reals" => Shape::list(r, |_| Real),
                "flags" => Shape::list(r, |_| Bool),
                "item" | "next" => Shape::item(r, 1),
                "items" => Shape::list(r, |r| Shape::item(r, 1)),
                "pair" => List(vec![Int(1 << 32), Text]),
                "map" => Object(vec![("x".into(), Int(9)), ("y".into(), Int(1 << 32))]),
                "lists" => Shape::list(r, |r| Shape::list(r, |_| Int(65536))),
                _ => Shape::any(r, 2),
            };
            let v = if !matches!(v, List(_)) && !matches!(key, "small" | "real" | "yes") && r.below(12) == 0 { Null } else { v };
            all.insert(r.below(all.len() + 1), (key.into(), v));
        }
        Object(all)
    }
    fn values(&self) -> usize {
        match self {
            List(all) => all.iter().map(Shape::values).sum(),
            Object(all) => all.iter().map(|(_, v)| v.values()).sum(),
            _ => 1,
        }
    }
    /// Writes a message like that. The value number `wrong` is something else.
    fn write(&self, r: &mut Rng, wrong: &mut isize, key: &mut impl FnMut(&mut Rng, &str) -> String, out: &mut String) {
        match self {
            List(all) => {
                out.push('[');
                for (i, v) in all.iter().enumerate() {
                    out.push_str(if i > 0 { "," } else { "" });
                    v.write(r, wrong, key, out);
                }
                out.push(']');
            }
            Object(all) => {
                out.push('{');
                for (i, (k, v)) in all.iter().enumerate() {
                    out.push_str(if i > 0 { "," } else { "" });
                    out.push_str(&format!("\"{}\":", key(r, k)));
                    v.write(r, wrong, key, out);
                }
                out.push('}');
            }
            _ => {
                *wrong -= 1;
                if *wrong == -1 {
                    out.push_str(r.of(&[
                        "null",
                        "true",
                        "false",
                        "0",
                        "-1",
                        "7",
                        "1.5",
                        "1e2",
                        "\"\"",
                        "\"x\"",
                        "256",
                        "4294967296",
                        "18446744073709551616",
                        "-0.0",
                        "\"\\u0041\"",
                        "\"\\n\"",
                        "tru",
                        "nul",
                        "truex",
                        "01",
                        "1.",
                        "-",
                        "1x",
                        ".5",
                        "+1",
                        "1e",
                        "\"\\x\"",
                        "\"\\u12\"",
                        "\"\\ud800\"",
                        "\"a\nb\"",
                        "\"\t\"",
                        "\"a\"b",
                        "\"é\"",
                        "a\"b\"",
                        "\"a\"\"b\"",
                        " 1",
                        "1 ",
                        "\"x\" ",
                        "\"a\\\"",
                        "\"\\\\\"",
                    ]));
                    return;
                }
                let v = match self {
                    Text => match r.below(20) {
                        0 => "\"a\\tb\\u00e9\"".into(),
                        1 => "\"naïve €\"".into(),
                        2 => format!("\"{}\"", "long ".repeat(r.below(40))),
                        _ => format!("\"{}\"", &"abc, :{}[]xyz0123456789-the quick brown fox"[..r.below(42)]),
                    },
                    Int(most) => (r.below(*most) >> [0, 0, 8, 20][r.below(4)]).to_string(),
                    Real => match r.below(8) {
                        0 => r.below(1000).to_string(),
                        1 => format!("{}e{}", r.below(1000), r.below(20) as i32 - 10),
                        2 => format!("-0.{}", r.below(1 << 50)),
                        3 => format!("{:?}", r.below(1 << 60) as f64 / 7e9),
                        _ => format!("{}.{:02}", r.below(1000), r.below(100)),
                    },
                    Bool => r.of(&["true", "false"]).into(),
                    _ => "null".into(),
                };
                out.push_str(&v);
            }
        }
    }
}

#[test]
fn same_as_serde_json() {
    let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|s| s.parse().ok()).unwrap_or(d);
    let mut r = Rng(env("SEED", 1));
    let mut all: Vec<Parser> = [4, 5, 0].map(one_that_reads).into();
    // What is right about the others is known already.
    let mut usual = one_that_reads(1);
    let (mut good, mut bad, mut missed) = (0, 0, 0);
    for round in 0..env("FUZZ", 1500) {
        if round % 40 == 39 {
            all = [4, 5, 0].map(one_that_reads).into();
        }
        let shape = Shape::message(&mut r);
        let values = shape.values();
        for i in 0..40 {
            let mut wrong = if i % 3 == 2 { r.below(values) as isize } else { isize::MAX };
            // Another key in some, as long as the right one.
            let other = if i % 8 == 7 { r.below(20) as isize } else { -1 };
            let mut n = 0;
            let mut key = |r: &mut Rng, k: &str| {
                n += 1;
                if n - 1 != other {
                    return k.to_string();
                }
                match r.below(3) {
                    0 => k.chars().rev().collect(),
                    1 => "id"[..k.len().min(2)].to_string() + &"zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"[..k.len().max(2) - 2],
                    _ => format!("{}\\", &k[..k.len() - 1]),
                }
            };
            let mut doc = String::new();
            shape.write(&mut r, &mut wrong, &mut key, &mut doc);
            let want = serde_json::from_str::<All>(&doc);
            for p in &mut all {
                p.check_unknown(true);
                match (&want, p.parse::<All>(doc.as_bytes())) {
                    (Ok(a), Ok(b)) => assert_eq!(*a, b, "{doc}"),
                    (Err(_), Err(_)) => {}
                    (a, b) => panic!("serde_json: {a:?}\nlanejson: {b:?}\n{doc}"),
                }
                let mut place = None;
                p.check_unknown(false);
                match (&want, p.parse_borrowed_into::<All>(doc.as_bytes(), &mut place)) {
                    (Ok(a), Ok(b)) => assert_eq!(a, b, "{doc}"),
                    (Err(_), Err(_)) => {}
                    // (Mistakes in values that nobody wants.)
                    (Err(_), Ok(_)) => missed += 1,
                    (a, b) => panic!("serde_json: {a:?}\nlanejson: {b:?}\n{doc}"),
                }
                p.check_unknown(true);
                let lent = |p: &mut Parser| p.parse_borrowed::<Lent>(doc.as_bytes()).map(|v| to_vec(&v)).ok();
                assert_eq!(lent(p).map(String::from_utf8), lent(&mut usual).map(String::from_utf8), "{doc}");
            }
            *if want.is_ok() { &mut good } else { &mut bad } += 1;
        }
    }
    println!("{good} documents accepted, {bad} refused, {missed} times only when checking everything");
    assert!(good > 1000 && bad > 1000 || env("FUZZ", 1500) < 1500, "{good} {bad}");
}
