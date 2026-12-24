//! Random documents, intact and damaged, for a set of types that covers every
//! feature. serde_json says what the result should be.
//!
//! `FUZZ=<rounds>` runs more rounds, `SEED=<n>` other ones.
use lanejson::{FromJson, Parser, ToJson};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

mod ways;
use ways::parser;

#[derive(Serialize, Deserialize, FromJson, ToJson, PartialEq, Debug, Clone)]
struct Node<'a> {
    id: u64,
    #[serde(borrow)]
    name: Cow<'a, str>,
    x: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    y: Option<f64>,
    flag: bool,
    small: Option<u8>,
    int: i32,
    long: i64,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    nums: Vec<u32>,
    floats: Option<Vec<f64>>,
    pair: Option<(i8, f64)>,
    lists: Option<(Vec<u16>, Vec<bool>, String, Vec<Vec<i16>>)>,
    kind: Option<Kind>,
    #[serde(default)]
    map: BTreeMap<String, i64>,
    maps: Option<HashMap<String, Vec<Option<bool>>, Fixed>>,
    named: Option<BTreeMap<Cow<'a, str>, Leaf>>,
    #[serde(default)]
    kids: Vec<Node<'a>>,
    next: Option<Box<Node<'a>>>,
    nothing: Option<()>,
    twice: Option<Option<u8>>,
    #[serde(rename = "a \"quoted\" key\n")]
    quoted: Option<u8>,
    #[serde(rename = "a_key_that_is_a_good_deal_longer_than_thirty_two_bytes")]
    long_key: Option<String>,
    #[serde(rename = "a_key_that_is_a_good_deal_longer_than_thirty_two_bits")]
    long_key_2: Option<u8>,
    #[serde(rename = "a_key_that_is_a_good_deal_longer_than_the_other_ones")]
    long_key_3: Option<Leaf>,
    #[serde(rename = "")]
    empty_key: Option<u8>,
    #[serde(default = "seven")]
    seven: u8,
    #[serde(default)]
    leaf: Leaf,
    #[serde(alias = "z1", alias = "z2")]
    z: Option<u8>,
    wrap: Option<Wrap>,
    wraps: Option<Vec<WrapList>>,
}
/// Hashes the same way every time, so that equal maps print the same.
type Fixed = std::hash::BuildHasherDefault<std::hash::DefaultHasher>;
fn seven() -> u8 {
    7
}
#[derive(Serialize, Deserialize, FromJson, ToJson, PartialEq, Debug, Clone, Default)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Leaf {
    mark: Mark,
    #[serde(default)]
    a_b: u8,
    #[serde(default)]
    c_d: Option<String>,
    #[serde(skip)]
    hidden: Option<String>,
}
/// serde also reads structs from arrays, and we don't. This makes sure that none
/// of the arrays in these tests could be a `Leaf`.
#[derive(Serialize, Deserialize, FromJson, ToJson, PartialEq, Debug, Clone, Copy, Default)]
enum Mark {
    #[default]
    ThisIsALeaf,
}
#[derive(Serialize, Deserialize, FromJson, ToJson, PartialEq, Debug, Clone, Copy)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Kind {
    OneThing,
    #[serde(alias = "two")]
    Another,
    #[serde(rename = "3")]
    Third,
}
#[derive(Serialize, Deserialize, FromJson, ToJson, PartialEq, Debug, Clone)]
struct Wrap(u16);
#[derive(Serialize, Deserialize, FromJson, ToJson, PartialEq, Debug, Clone)]
struct WrapList(Vec<u16>);

/// More fields than fit in one register.
macro_rules! wide {
    ($($f:ident)*) => {
        #[derive(Serialize, Deserialize, FromJson, ToJson, PartialEq, Debug, Clone, Default)]
        struct Wide { $(#[serde(default, skip_serializing_if = "Option::is_none")] $f: Option<u16>,)* must: u8, also: Vec<u8> }
        const WIDE: &[&str] = &[$(stringify!($f)),*];
        impl Wide {
            fn set(&mut self, i: usize, v: u16) { let mut n = 0; $( if n == i { self.$f = Some(v); } n += 1; )* let _ = n; }
        }
    };
}
wide!(a0 a1 a2 a3 a4 a5 a6 a7 a8 a9 b0 b1 b2 b3 b4 b5 b6 b7 b8 b9 c0 c1 c2 c3 c4 c5 c6 c7 c8 c9 d0 d1 d2 d3 d4 d5 d6 d7 d8 d9
      e0 e1 e2 e3 e4 e5 e6 e7 e8 e9 f0 f1 f2 f3 f4 f5 f6 f7 f8 f9 g0 g1 g2 g3 g4 g5 g6 g7 g8 g9 h0 h1 h2 h3 h4 h5 h6 h7 h8 h9);

/// More scalar types than there are queues.
#[derive(Serialize, Deserialize, FromJson, ToJson, PartialEq, Debug, Clone)]
struct Own<const N: usize>(String);
macro_rules! types {
    ($($f:ident $n:literal)*) => {
        #[derive(Serialize, Deserialize, FromJson, ToJson, PartialEq, Debug, Clone)]
        struct Types { $($f: Own<$n>,)* lists: (Vec<Own<100>>, Vec<Own<101>>), last: Vec<Own<102>> }
        impl Types {
            fn random(r: &mut Rng) -> Types {
                Types { $($f: Own(r.string()),)* lists: ((0..r.below(4)).map(|_| Own(r.string())).collect(), vec![]), last: (0..r.below(90)).map(|_| Own(r.string())).collect() }
            }
        }
    };
}
types!(a 0 b 1 c 2 d 3 e 4 f 5 g 6 h 7 i 8 j 9 k 10 l 11 m 12 n 13 o 14 p 15 q 16 r 17 s 18 t 19 u 20 v 21 w 22 x 23 y 24 z 25
       a2 26 b2 27 c2 28 d2 29 e2 30 f2 31 g2 32 h2 33 i2 34 j2 35 k2 36);

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn chance(&mut self, one_in: usize) -> bool {
        self.below(one_in) == 0
    }
    fn maybe<T>(&mut self, f: impl FnOnce(&mut Rng) -> T) -> Option<T> {
        if self.chance(2) {
            Some(f(self))
        } else {
            None
        }
    }
    fn many<T>(&mut self, mut f: impl FnMut(&mut Rng) -> T) -> Vec<T> {
        let n = match self.below(12) {
            0..5 => 0,
            5..11 => self.below(6),
            _ => self.below(140),
        };
        (0..n).map(|_| f(self)).collect()
    }
    fn uint(&mut self) -> u64 {
        let v = self.next();
        v >> (v & 63)
    }
    fn float(&mut self) -> f64 {
        match self.below(6) {
            0 => self.below(10) as f64,
            1 => self.uint() as f64,
            2 => (self.below(2_000_000) as f64 - 1e6) / 1000.0,
            3 => -(self.below(1 << 30) as f64) / 1e6,
            _ => loop {
                let v = f64::from_bits(self.next());
                if v.is_finite() {
                    break v;
                }
            },
        }
    }
    fn string(&mut self) -> String {
        let n = match self.below(8) {
            0 => 0,
            7 => self.below(200),
            _ => self.below(20),
        };
        let plain = !self.chance(4);
        (0..n)
            .map(|_| match self.below(if plain { 8 } else { 14 }) {
                0..8 => (b' ' + self.below(95) as u8) as char,
                8 => '"',
                9 => '\\',
                10 => self.below(32) as u8 as char,
                11 => 'é',
                12 => '😀',
                _ => '/',
            })
            .filter(|&c| !plain || (c != '"' && c != '\\'))
            .collect()
    }
    fn leaf(&mut self) -> Leaf {
        Leaf { mark: Mark::ThisIsALeaf, a_b: self.next() as u8, c_d: self.maybe(Rng::string), hidden: None }
    }
    fn node(&mut self, depth: usize) -> Node<'static> {
        Node {
            id: self.uint(),
            name: self.string().into(),
            x: self.float(),
            y: self.maybe(Rng::float),
            flag: self.chance(2),
            small: self.maybe(|r| r.next() as u8),
            int: self.uint() as i32,
            long: (self.uint() as i64).wrapping_neg(),
            tags: self.many(Rng::string),
            nums: self.many(|r| r.uint() as u32),
            floats: self.maybe(|r| r.many(Rng::float)),
            pair: self.maybe(|r| (r.next() as i8, r.float())),
            lists: self
                .maybe(|r| (r.many(|r| r.next() as u16), r.many(|r| r.chance(2)), r.string(), r.many(|r| r.many(|r| r.next() as i16)))),
            kind: self.maybe(|r| [Kind::OneThing, Kind::Another, Kind::Third][r.below(3)]),
            map: self.many(|r| (r.string(), r.uint() as i64)).into_iter().collect(),
            maps: self.maybe(|r| r.many(|r| (r.string(), r.many(|r| r.maybe(|r| r.chance(2))))).into_iter().collect()),
            named: self.maybe(|r| r.many(|r| (r.string().into(), r.leaf())).into_iter().collect()),
            kids: if depth > 0 { (0..self.below(4)).map(|_| self.node(depth - 1)).collect() } else { vec![] },
            next: if depth > 0 { self.maybe(|r| Box::new(r.node(depth - 1))) } else { None },
            nothing: None,
            twice: self.maybe(|r| r.maybe(|r| r.next() as u8)),
            quoted: self.maybe(|r| r.next() as u8),
            long_key: self.maybe(Rng::string),
            long_key_2: self.maybe(|r| r.next() as u8),
            long_key_3: self.maybe(Rng::leaf),
            empty_key: self.maybe(|r| r.next() as u8),
            seven: self.next() as u8,
            leaf: self.leaf(),
            z: self.maybe(|r| r.next() as u8),
            wrap: self.maybe(|r| Wrap(r.next() as u16)),
            wraps: self.maybe(|r| r.many(|r| WrapList(r.many(|r| r.next() as u16)))),
        }
    }
    /// Rewrites a document without changing what it means: members in another
    /// order, unknown ones added, whitespace, and other spellings of strings.
    fn respell(&mut self, v: &serde_json::Value, out: &mut String, space: bool, escape: bool, strict: bool) {
        use serde_json::Value as V;
        let gap = |r: &mut Rng, out: &mut String| {
            if space {
                for _ in 0..r.below(3) {
                    out.push([' ', '\n', '\t', '\r'][r.below(4)]);
                }
            }
        };
        gap(self, out);
        match v {
            V::Array(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    self.respell(x, out, space, escape, strict);
                }
                if a.is_empty() {
                    gap(self, out);
                }
                out.push(']');
            }
            V::Object(o) => {
                out.push('{');
                let mut m: Vec<(String, String)> = o
                    .iter()
                    .map(|(k, x)| {
                        let mut t = String::new();
                        self.respell(x, &mut t, space, escape, strict);
                        (k.clone(), t)
                    })
                    .collect();
                if !strict {
                    for _ in 0..self.below(3) {
                        let k = format!("unknown{}", self.below(150));
                        let mut t = String::new();
                        let x = self.any(3);
                        self.respell(&x, &mut t, space, escape, strict);
                        m.push((k, t));
                    }
                    for i in (1..m.len()).rev() {
                        m.swap(i, self.below(i + 1));
                    }
                }
                for (i, (k, x)) in m.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    gap(self, out);
                    self.quote(k, out, escape);
                    gap(self, out);
                    out.push(':');
                    out.push_str(x);
                }
                if m.is_empty() {
                    gap(self, out);
                }
                out.push('}');
            }
            V::String(s) => self.quote(s, out, escape),
            _ => out.push_str(&v.to_string()),
        }
        gap(self, out);
    }
    fn quote(&mut self, s: &str, out: &mut String, escape: bool) {
        out.push('"');
        for c in s.chars() {
            let must = c < ' ' || c == '"' || c == '\\';
            if !must && !(escape && self.chance(8)) {
                out.push(c);
                continue;
            }
            let short = "\"\\/\u{8}\u{c}\n\r\t".find(c).filter(|_| self.chance(2));
            if let Some(i) = short {
                out.push('\\');
                out.push(b"\"\\/bfnrt"[i] as char);
            } else {
                for u in c.encode_utf16(&mut [0; 2]) {
                    if self.chance(2) {
                        out.push_str(&format!("\\u{u:04x}"))
                    } else {
                        out.push_str(&format!("\\u{u:04X}"))
                    }
                }
            }
        }
        out.push('"');
    }
    /// Any JSON value.
    fn any(&mut self, depth: usize) -> serde_json::Value {
        match self.below(if depth > 0 { 8 } else { 6 }) {
            0 => serde_json::Value::Null,
            1 => self.chance(2).into(),
            2 => self.uint().into(),
            3 => self.float().into(),
            4 | 5 => self.string().into(),
            6 => (0..self.below(5)).map(|_| self.any(depth - 1)).collect::<Vec<_>>().into(),
            _ => serde_json::Value::Object((0..self.below(5)).map(|_| (self.string(), self.any(depth - 1))).collect()),
        }
    }
    /// Damages a document a little.
    fn damage(&mut self, doc: &mut Vec<u8>) {
        for _ in 0..1 + self.below(3) {
            if doc.is_empty() {
                return;
            }
            let i = self.below(doc.len());
            let most = if self.chance(4) { 60 } else { 3 };
            let n = (1 + self.below(most)).min(doc.len() - i);
            match self.below(8) {
                0 => doc.truncate(i),
                1 | 2 => drop(doc.drain(i..i + n)),
                3 => {
                    let part = doc[i..i + n].to_vec();
                    let j = self.below(doc.len());
                    doc.splice(j..j, part);
                }
                4 => {
                    let j = self.below(doc.len());
                    doc.swap(i, j);
                }
                _ => {
                    let c = if self.chance(8) { self.next() as u8 } else { b"{}[],:\"\\ \n\t0123456789-+.eEtrufalsnx/"[self.below(36)] };
                    if self.chance(2) {
                        doc[i] = c
                    } else {
                        doc.insert(i, c)
                    }
                }
            }
        }
    }
}

struct Stats {
    good: usize,
    bad: usize,
}

/// `-0` is an integer to us but not to serde_json.
fn minus_zero(doc: &str) -> bool {
    doc.as_bytes().windows(3).any(|w| w[0] == b'-' && w[1] == b'0' && !matches!(w[2], b'.' | b'e' | b'E'))
}

macro_rules! compare {
    ($t:ident, $p:expr, $doc:expr, $stats:expr) => {{
        let doc: &[u8] = $doc;
        let got = $p.parse::<$t>(doc);
        match std::str::from_utf8(doc) {
            Err(_) => assert!(got.is_err()),
            Ok(s) => match (serde_json::from_str::<$t>(s), got) {
                (Ok(a), Ok(b)) => {
                    same(&a, &b, s);
                    $stats.good += 1;
                }
                (Err(_), Err(_)) => $stats.bad += 1,
                (Err(e), Ok(_)) if !minus_zero(s) => failed(s, &format!("should be refused: {e}")),
                (Err(_), Ok(_)) => {}
                (Ok(_), Err(e)) => failed(s, &format!("should be accepted: {e}")),
            },
        }
        // Strings may come from elsewhere, but the values are the same.
        // (With several errors, which one is reported depends on the parser's past.)
        let kept = $p.parse_borrowed::<$t>(doc).map(|v| lanejson::to_vec(&v)).ok();
        let again = Parser::new().parse::<$t>(doc).map(|v| lanejson::to_vec(&v)).ok();
        assert_eq!(kept, again);
        // The same in a place that already holds a value, whatever that is.
        let mut place = $p.parse::<$t>(br#"{}"#).ok();
        let ok = $p.parse_into::<$t>(doc, &mut place).is_ok();
        assert_eq!(ok, place.is_some());
        assert_eq!(place.as_ref().map(lanejson::to_vec), again);
        let mut place = None;
        let ok = $p.parse_borrowed_into::<$t>(doc, &mut place).is_ok();
        assert_eq!(ok, place.is_some());
        assert_eq!(place.as_ref().map(lanejson::to_vec), again);
        // Skipping is checked against serde_json's own.
        if let Ok(s) = std::str::from_utf8(doc) {
            valid(&mut $p, s);
        } else {
            assert!($p.validate(doc).is_err());
        }
    }};
}

fn failed(doc: &str, why: &str) {
    panic!("{why}\n{doc}");
}

/// Checks that skipping a value accepts the same documents as serde_json does.
fn valid(p: &mut Parser, doc: &str) {
    let (want, got) = (serde_json::from_str::<serde::de::IgnoredAny>(doc), p.validate(doc.as_bytes()));
    if want.is_ok() != got.is_ok() {
        failed(doc, &format!("serde_json: {want:?}\nlanejson: {got:?}"));
    }
}

/// Shows where two values differ, as they can be long.
fn same<T: PartialEq + std::fmt::Debug>(want: &T, got: &T, doc: &str) {
    if want != got {
        let (a, b) = (format!("{want:?}"), format!("{got:?}"));
        let at = a.bytes().zip(b.bytes()).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
        let near = |s: &str| String::from_utf8_lossy(&s.as_bytes()[at.saturating_sub(60)..(at + 60).min(s.len())]).into_owned();
        failed(doc, &format!("different values\nwant ..{}..\n got ..{}..", near(&a), near(&b)));
    }
}

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

#[test]
fn same_as_serde_json() {
    let rounds = env("FUZZ", 2_000);
    let mut r = Rng(env("SEED", 1));
    let mut p = parser();
    let mut stats = Stats { good: 0, bad: 0 };
    for round in 0..rounds {
        if round % 100 == 0 {
            // Unknown keys are remembered; start over now and then.
            p = parser();
        }
        macro_rules! case {
            ($t:ident, $v:expr) => {{
                let v: $t = $v;
                let text = lanejson::to_vec(&v);
                let theirs = serde_json::to_vec(&v).unwrap();
                // Written differently in places (0.000001 or 1e-6), so compare meaning.
                assert_eq!(serde_json::from_slice::<$t>(&text).unwrap(), serde_json::from_slice::<$t>(&theirs).unwrap());
                compare!($t, p, &text, stats);
                let generic: serde_json::Value = serde_json::from_slice(&text).unwrap();
                for i in 0..4 {
                    let mut doc = String::new();
                    r.respell(&generic, &mut doc, i & 1 != 0, i & 2 != 0, stringify!($t) == "Types");
                    let doc = doc.into_bytes();
                    compare!($t, p, &doc, stats);
                    for _ in 0..12 {
                        let mut d = doc.clone();
                        r.damage(&mut d);
                        compare!($t, p, &d, stats);
                    }
                }
            }};
        }
        case!(Node, r.node(2));
        case!(Wide, {
            let mut w = Wide { must: 1, also: r.many(|r| r.next() as u8), ..Default::default() };
            for _ in 0..r.below(90) {
                w.set(r.below(WIDE.len()), r.next() as u16);
            }
            w
        });
        if round % 4 == 0 {
            case!(Types, Types::random(&mut r));
        }
        let v = r.any(5);
        let mut doc = String::new();
        r.respell(&v, &mut doc, round & 1 != 0, round & 2 != 0, false);
        let mut doc = doc.into_bytes();
        assert_eq!(p.validate(&doc), Ok(()));
        r.damage(&mut doc);
        if let Ok(s) = std::str::from_utf8(&doc) {
            valid(&mut p, s);
        }
    }
    println!("{} documents accepted by both, {} refused by both", stats.good, stats.bad);
}

/// An unknown key whose name looks like the escaped form of a known one.
#[test]
fn remembered_keys() {
    #[derive(FromJson, PartialEq, Debug)]
    struct S {
        d5: Option<u8>,
    }
    let mut p = parser();
    for i in 0..60 {
        if i % 10 == 0 {
            p = parser();
        }
        assert_eq!(p.parse::<S>(br#"{"\\u00645":1}"#), Ok(S { d5: None }));
        assert_eq!(p.parse::<S>(br#"{"\u00645":1}"#), Ok(S { d5: Some(1) }));
        assert_eq!(p.parse::<S>(br#"{"d5":1}"#), Ok(S { d5: Some(1) }));
        assert_eq!(p.parse::<S>(br#"{"\u00645":1,"d5":1}"#).unwrap_err().kind, lanejson::ErrorKind::DuplicateField);
    }
}

/// Structs in structs with many scalars after them, in documents of many sizes, so
/// that the queues run full at every possible point.
#[test]
fn full_queues() {
    macro_rules! level {
        ($name:ident, $inner:ty) => {
            #[derive(Serialize, Deserialize, FromJson, ToJson, PartialEq, Debug, Clone, Default)]
            struct $name {
                inner: $inner,
                a0: u8,
                a1: u8,
                a2: u8,
                a3: u8,
                a4: u8,
                a5: u8,
                a6: u8,
                a7: u8,
                a8: u8,
                a9: u8,
                b0: u8,
                b1: u8,
                b2: u8,
                b3: u8,
                b4: u8,
                b5: u8,
                b6: u8,
                b7: u8,
                b8: u8,
                b9: u8,
                c0: u8,
                c1: u8,
                c2: u8,
                c3: u8,
                c4: u8,
                c5: u8,
                c6: u8,
                c7: u8,
                c8: u8,
                c9: u8,
                d0: u8,
                d1: u8,
                d2: u8,
                d3: u8,
                d4: u8,
                d5: u8,
                d6: u8,
                d7: u8,
                d8: u8,
                d9: u8,
                list: Vec<u8>,
                e0: u8,
                e1: u8,
                e2: u8,
                e3: u8,
                e4: u8,
            }
        };
    }
    level!(L0, Option<Leaf>);
    level!(L1, L0);
    level!(L2, Option<L1>);
    level!(L3, L2);
    level!(L4, L3);
    level!(L5, Option<L4>);
    level!(L6, L5);
    level!(L7, L6);
    level!(L8, L7);
    level!(L9, L8);
    #[derive(Serialize, Deserialize, FromJson, ToJson, PartialEq, Debug, Clone)]
    struct Doc {
        first: Vec<Vec<u8>>,
        all: Vec<L9>,
        last: u8,
    }
    let mut r = Rng(9);
    let mut p = parser();
    for n in 0..1100 {
        if n % 100 == 99 {
            p = parser();
        }
        let mut one = L9::default();
        let l4 = one.inner.inner.inner.inner.inner.insert(L4::default());
        let l1 = l4.inner.inner.inner.insert(L1::default());
        l1.inner.inner = Some(r.leaf());
        // (A list that isn't empty is another point at which there is a check.)
        l1.list = vec![7; if n % 3 == 0 { n % 65 } else { 0 }];
        let mut first = vec![vec![3; 63]; n / 63];
        first.push(vec![4; n % 63]);
        let doc = Doc { first, all: vec![one; 1 + n % 3], last: 1 };
        let text = lanejson::to_vec(&doc);
        assert_eq!(p.parse::<Doc>(&text).unwrap(), doc);
        // Errors when they are full.
        for _ in 0..5 {
            let mut bad = text.clone();
            r.damage(&mut bad);
            let want = serde_json::from_slice::<Doc>(&bad);
            let got = p.parse::<Doc>(&bad);
            assert_eq!(want.is_ok(), got.is_ok());
            if let Ok(want) = want {
                assert_eq!(want, got.unwrap());
            }
        }
    }
}

/// Values are converted in batches. So when something is wrong, some have been and others haven't. None
/// of them may get lost or be dropped twice.
#[test]
fn nothing_leaks() {
    use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};
    static ALIVE: AtomicIsize = AtomicIsize::new(0);
    /// A string that counts how many there are of it.
    struct Counted(bool);
    impl Drop for Counted {
        fn drop(&mut self) {
            ALIVE.fetch_sub(self.0 as isize, Relaxed);
        }
    }
    unsafe impl<'de> FromJson<'de> for Counted {
        const SCALAR: bool = true;
        fn empty() -> Self {
            Counted(false)
        }
        fn scalar(t: &mut lanejson::de::Token<'_, 'de>) -> Option<Self> {
            t.str()?;
            ALIVE.fetch_add(1, Relaxed);
            Some(Counted(true))
        }
    }
    #[derive(FromJson)]
    #[allow(dead_code)]
    struct S {
        id: Option<Counted>,
        name: Counted,
        n: Option<u32>,
        words: Option<Vec<Counted>>,
        kids: Option<Vec<S>>,
        next: Option<Box<S>>,
        pair: Option<(Counted, u8, Counted)>,
        map: Option<BTreeMap<String, Counted>>,
        lists: Option<Vec<Vec<Counted>>>,
    }
    fn many(r: &mut Rng, open: &str, close: &str, mut one: impl FnMut(&mut Rng) -> String) -> String {
        let n = [0, 1, 2, 5, 30, 70, 400][r.below(7)];
        let all: Vec<String> = (0..n).map(|_| one(r)).collect();
        format!("{open}{}{close}", all.join(","))
    }
    fn object(r: &mut Rng, depth: usize) -> String {
        let mut names = vec!["name"];
        for _ in 0..r.below(12) {
            names.push(["id", "name", "n", "words", "kids", "next", "pair", "map", "lists", "other"][r.below(10)]);
        }
        if !r.chance(3) {
            // No duplicates this time.
            names.sort_unstable();
            names.dedup();
        }
        for i in (1..names.len()).rev() {
            names.swap(i, r.below(i + 1));
        }
        let members: Vec<String> = names
            .into_iter()
            .map(|name| {
                let value = match name {
                    "n" => r.below(100).to_string(),
                    "words" => many(r, "[", "]", |_| "\"w\"".into()),
                    "kids" if depth > 0 => {
                        many(r, "[", "]", |r| if r.chance(20) { object(r, depth - 1) } else { "{\"name\":\"x\"}".into() })
                    }
                    "next" if depth > 0 => object(r, depth - 1),
                    "kids" | "next" => "null".into(),
                    "pair" => "[\"p\",1,\"q\"]".into(),
                    "map" => many(r, "{", "}", |r| format!("\"{}\":\"v\"", r.below(1 << 40))),
                    "lists" => many(r, "[", "]", |r| ["[]", "[\"l\"]", "[\"l\",\"m\"]"][r.below(3)].into()),
                    _ => "\"s\"".into(),
                };
                format!("\"{name}\":{value}")
            })
            .collect();
        format!("{{{}}}", members.join(","))
    }
    let mut r = Rng(env("SEED", 1));
    let mut p = parser();
    let (mut good, mut bad) = (0, 0);
    for round in 0..env("FUZZ", 2_000) {
        if round % 100 == 99 {
            p = parser();
        }
        let doc = object(&mut r, 3).into_bytes();
        for i in 0..8 {
            let mut d = doc.clone();
            if i > 0 {
                r.damage(&mut d);
            }
            p.check_unknown(round % 2 == 0);
            let ok = p.parse::<S>(&d).is_ok();
            assert_eq!(ALIVE.load(Relaxed), 0, "parse {ok} {}", String::from_utf8_lossy(&d));
            let mut place = None;
            // (Without checking everything it depends on earlier messages what goes unnoticed.)
            let same = p.parse_into::<S>(&d, &mut place).is_ok() == ok;
            assert!(same || round % 2 != 0, "{}", String::from_utf8_lossy(&d));
            drop(place);
            assert_eq!(ALIVE.load(Relaxed), 0, "parse_into {ok} {}", String::from_utf8_lossy(&d));
            *if ok { &mut good } else { &mut bad } += 1;
        }
    }
    println!("{good} good documents, {bad} bad ones");
}

/// Types that contain themselves must not be able to overflow the stack.
#[test]
fn deep_nesting() {
    #[derive(FromJson, PartialEq, Debug)]
    struct List {
        #[serde(default)]
        l: Vec<List>,
    }
    #[derive(FromJson, PartialEq, Debug)]
    struct Map {
        #[serde(default)]
        l: BTreeMap<String, Map>,
    }
    #[derive(FromJson, PartialEq, Debug)]
    struct Boxed {
        l: Option<Box<Boxed>>,
    }
    let doc = |n: usize, a: &str, b: &str| format!("{}{{}}{}", a.repeat(n), b.repeat(n)).into_bytes();
    for n in [1, 20, 100, 1000, 100_000].repeat(6) {
        let mut p = parser();
        let ok = n <= 100;
        assert_eq!(p.parse::<List>(&doc(n, r#"{"l":["#, "]}")).is_ok(), ok);
        assert_eq!(p.parse::<Map>(&doc(n, r#"{"l":{"k":"#, "}}")).is_ok(), ok);
        assert_eq!(p.parse::<Boxed>(&doc(n, r#"{"l":"#, "}")).is_ok(), ok);
        assert_eq!(p.validate(&doc(n, r#"{"l":"#, "}")).is_ok(), ok);
        assert_eq!(p.parse::<Boxed>(&doc(n, r#"{"unknown":"#, "}")).is_ok(), ok);
    }
}
