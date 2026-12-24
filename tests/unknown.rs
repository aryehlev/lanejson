//! Keys that a struct has no field for: their values are skipped, in one of several ways depending on
//! how long they are and how many. serde_json says which documents are valid.
//!
//! `FUZZ=<rounds>` runs more rounds, `SEED=<n>` other ones, `LENGTH=<n>` longer values.
use lanejson::{ErrorKind, FromJson, Parser};
use serde::Deserialize;

mod ways;
use ways::{one_that_reads, parser, WAYS};

#[derive(Deserialize, FromJson, PartialEq, Debug)]
struct Outer {
    id: Option<String>,
    n: Option<i64>,
    price: Option<f64>,
    inner: Option<Inner>,
    #[serde(default)]
    list: Vec<Inner>,
    #[serde(default)]
    words: Vec<String>,
}
#[derive(Deserialize, FromJson, PartialEq, Debug)]
struct Inner {
    x: Option<u32>,
    text: Option<String>,
    next: Option<Box<Inner>>,
    #[serde(default)]
    flag: bool,
}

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
}

/// Writes documents.
struct Maker {
    r: Rng,
    out: String,
    /// Where the values are that nobody wants.
    unwanted: Vec<(usize, usize)>,
    /// Whether to put whitespace in between, and escapes into strings.
    spaces: bool,
    escapes: bool,
}
impl Maker {
    fn space(&mut self) {
        if self.spaces {
            for _ in 0..[0, 0, 1, 1, 2, 9, 70][self.r.below(7)] {
                self.out.push([' ', '\n', '\t', '\r'][self.r.below(4)]);
            }
        }
    }
    fn sign(&mut self, c: char) {
        self.space();
        self.out.push(c);
        self.space();
    }
    fn string(&mut self) {
        self.out.push('"');
        for _ in 0..[0, 1, 3, 8, 20, 70][self.r.below(6)] {
            if self.escapes && self.r.chance(6) {
                self.out.push_str(["\\\"", "\\\\", "\\n", "\\u00e9", "\\/", "\\ud83d\\ude00"][self.r.below(6)]);
            } else {
                self.out.push_str(["a", "b", "0", "{", "}", "[", "]", ",", ":", " ", "é", "-", "t"][self.r.below(13)]);
            }
        }
        self.out.push('"');
    }
    fn number(&mut self) {
        let n = self.r.next() >> self.r.below(64);
        let text = match self.r.below(9) {
            0..=3 => format!("{}", n as i64),
            4 => format!("{}.{:03}", n % 1000, n % 997),
            5 => format!("-{}e{}", n % 10, n % 300),
            6 => format!("{}.5E+{}", n % 100, n % 30),
            7 => "0".into(),
            _ => format!("{}.{}", n % 10, "0123456789".repeat(self.r.below(9) + 1)),
        };
        self.out.push_str(&text);
    }
    fn scalar(&mut self) {
        match self.r.below(5) {
            0 | 1 => self.string(),
            2 | 3 => self.number(),
            _ => self.out.push_str(["true", "false", "null"][self.r.below(3)]),
        }
    }
    /// Any value, with up to `size` members in each object and array.
    fn any(&mut self, depth: usize, size: usize) {
        if depth == 0 || self.r.chance(3) {
            return self.scalar();
        }
        let object = self.r.chance(2);
        self.sign(if object { '{' } else { '[' });
        for i in 0..self.r.below(size + 1) {
            if i > 0 {
                self.sign(',');
            }
            if object {
                self.string();
                self.sign(':');
            }
            self.any(depth - 1, size);
        }
        self.sign(if object { '}' } else { ']' });
    }
    /// A key that has no field, and its value.
    fn unknown(&mut self) {
        // The same key can have different types at different times.
        let name = format!("\"k{}\"", self.r.below(12));
        self.out.push_str(&name);
        self.sign(':');
        let from = self.out.len();
        match self.r.below(12) {
            0..=4 => self.scalar(),
            5..=7 => self.any(2, 3),
            8 | 9 => self.any(4, 4),
            10 if self.r.chance(4) => self.any(3, 40),
            _ => {
                let deep = self.r.below(58);
                (0..deep).for_each(|_| self.out.push_str("[{\"\":"));
                self.scalar();
                (0..deep).for_each(|_| self.out.push_str("}]"));
            }
        }
        self.unwanted.push((from, self.out.len()));
    }
    /// An object with these fields, in between up to `n` unknown keys.
    fn object(&mut self, fields: &[&str], n: usize, depth: usize) {
        self.sign('{');
        let mut first = true;
        for f in fields {
            for _ in 0..self.r.below(n + 1) {
                if !std::mem::take(&mut first) {
                    self.sign(',');
                }
                self.unknown();
            }
            if self.r.chance(3) || depth == 0 && *f == "next" {
                continue;
            }
            if !std::mem::take(&mut first) {
                self.sign(',');
            }
            self.out.push('"');
            self.out.push_str(f);
            self.out.push('"');
            self.sign(':');
            match *f {
                "id" | "text" => self.string(),
                "n" => {
                    let n = self.r.next() as i64;
                    self.out.push_str(&n.to_string());
                }
                "price" => self.number(),
                "x" => {
                    let n = self.r.next() as u32;
                    self.out.push_str(&n.to_string());
                }
                "flag" => self.out.push_str(["true", "false"][self.r.below(2)]),
                "inner" | "next" => self.object(&INNER, n, depth - 1),
                _ => {
                    self.sign('[');
                    for i in 0..self.r.below(4) {
                        if i > 0 {
                            self.sign(',');
                        }
                        if *f == "list" {
                            self.object(&INNER, n, depth - 1);
                        } else {
                            self.string();
                        }
                    }
                    self.sign(']');
                }
            }
        }
        self.sign('}');
    }
}
const OUTER: [&str; 6] = ["id", "n", "price", "inner", "list", "words"];
const INNER: [&str; 4] = ["x", "text", "next", "flag"];

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

#[test]
fn same_as_serde_json() {
    let mut m = Maker { r: Rng(env("SEED", 1)), out: String::new(), unwanted: Vec::new(), spaces: false, escapes: false };
    let mut p = parser();
    let (mut good, mut bad, mut missed) = (0, 0, 0);
    for round in 0..env("FUZZ", 3_000) {
        if round % 100 == 0 {
            p = parser();
        }
        (m.spaces, m.escapes) = (round % 3 == 0, round % 4 == 0);
        m.out.clear();
        m.unwanted.clear();
        let n = if m.r.chance(30) { 8 } else { [0, 1, 1, 2, 3][m.r.below(5)] };
        m.object(&OUTER, n, 3);
        let doc = m.out.clone();
        let want: Outer = serde_json::from_str(&doc).unwrap();
        for unchecked in [false, true] {
            p.check_unknown(!unchecked);
            assert_eq!(p.parse::<Outer>(doc.as_bytes()).as_ref(), Ok(&want), "{doc}");
            let mut place = None;
            assert!(p.parse_borrowed_into::<Outer>(doc.as_bytes(), &mut place).is_ok(), "{doc}");
            assert_eq!(place.as_ref(), Some(&want), "{doc}");
        }
        for _ in 0..40 {
            let mut d = doc.clone().into_bytes();
            let at = m.r.below(d.len());
            let blank = |c: Option<&u8>| c.is_some_and(|c| c.is_ascii_whitespace());
            let c = b"{}[],:\"\\ 01-+.eEtfnaul\n\x01"[m.r.below(24)];
            match m.r.below(4) {
                0 => d[at] = c,
                1 => d.insert(at, c),
                2 => drop(d.remove(at)),
                _ => d.truncate(at),
            }
            let Ok(text) = std::str::from_utf8(&d) else {
                p.check_unknown(true);
                assert!(p.parse::<Outer>(&d).is_err());
                p.check_unknown(false);
                assert!(p.parse::<Outer>(&d).is_err());
                continue;
            };
            let want = serde_json::from_str::<Outer>(text);
            p.check_unknown(true);
            let got = p.parse::<Outer>(&d);
            match (&want, &got) {
                (Ok(a), Ok(b)) => assert_eq!(a, b, "{text}"),
                (Err(_), Err(_)) => {}
                _ => panic!("serde_json: {want:?}\nlanejson: {got:?}\n{text}"),
            }
            p.check_unknown(false);
            let loose = p.parse::<Outer>(&d);
            match (want, loose) {
                (Ok(a), b) => {
                    good += 1;
                    assert_eq!(b, Ok(a), "{text}");
                }
                (Err(_), Err(_)) => bad += 1,
                (Err(e), Ok(_)) => {
                    // Mistakes may only go unnoticed in values that nobody wants.
                    missed += 1;
                    let near = |&(mut from, mut to): &(usize, usize)| {
                        while blank(doc.as_bytes().get(from - 1)) {
                            from -= 1;
                        }
                        while blank(doc.as_bytes().get(to)) {
                            to += 1;
                        }
                        from <= at && at <= to
                    };
                    assert!(m.unwanted.iter().any(near), "{e} not noticed at {at}\n{text}");
                }
            }
        }
    }
    println!("{good} documents accepted, {bad} refused, {missed} refused only when checking everything");
    assert!(missed > 0);
}

/// More unknown keys in one object than there is room for in the queues.
#[test]
fn many() {
    #[derive(FromJson, PartialEq, Debug)]
    struct S {
        a: u8,
        b: String,
    }
    for n in [1, 5, 40, 100, 255, 256, 257, 511, 512, 513, 5_000].repeat(WAYS as usize) {
        let mut p = parser();
        for value in ["1", "\"x\"", "true", "1.5e3", "{}", "[1,{\"x\":[]}]"] {
            let some: String = (0..n).map(|i| format!("\"k{}\":{value},", i % 700)).collect();
            let doc = format!("{{\"a\":7,{some}\"b\":\"text\"}}");
            for yes in [true, false] {
                p.check_unknown(yes);
                assert_eq!(p.parse::<S>(doc.as_bytes()), Ok(S { a: 7, b: "text".into() }));
                assert_eq!(p.parse::<S>(doc.replace("\"b\"", "\"c\"").as_bytes()).unwrap_err().kind, ErrorKind::MissingField);
            }
            // The last one is broken.
            let broken = doc.replace(&format!("{value},\"b\""), "1x,\"b\"");
            p.check_unknown(true);
            assert_eq!(p.parse::<S>(broken.as_bytes()).unwrap_err().kind, ErrorKind::BadValue);
            p.check_unknown(false);
            assert!(p.parse::<S>(broken.as_bytes()).is_ok());
        }
    }
}

/// The same while a struct of the same type around it is being read, which has to notice.
#[test]
fn changing_types_inside() {
    #[derive(FromJson, PartialEq, Debug)]
    struct S {
        next: Option<Box<S>>,
        list: Option<Vec<S>>,
    }
    for keys in 1..40 {
        let more: String = (0..keys).map(|i| format!("\"m{i}\":{i},")).collect();
        for (open, close) in [("\"next\":{", "}"), ("\"list\":[{", "}]")] {
            for value in ["{}", "[1]", "{\"x\":[1,2]}"] {
                let doc = format!("{{\"k\":1,{open}{more}\"k\":{value}{close},\"k\":{value},\"m0\":{value},\"k\":2}}");
                for way in 0..WAYS {
                    let mut p = one_that_reads(way);
                    for _ in 0..3 {
                        assert!(p.parse::<S>(doc.as_bytes()).is_ok(), "{doc}");
                    }
                }
            }
        }
    }
}

/// A key whose values are sometimes scalars and sometimes not.
#[test]
fn changing_types() {
    #[derive(FromJson, PartialEq, Debug)]
    struct S {
        a: u8,
    }
    let values = ["1", "\"x\"", "{}", "[]", "null", "{\"b\":[1,2,{\"c\":\"}\"}]}", "-0.5", "[\"]\"]"];
    let mut p = parser();
    for i in 0..3000 {
        if i % 500 == 0 {
            p = parser();
        }
        let (x, y) = (values[i % 8], values[i / 8 % 8]);
        p.check_unknown(i % 3 != 0);
        assert_eq!(p.parse::<S>(format!("{{\"k\":{x},\"a\":1,\"l\":{y}}}").as_bytes()), Ok(S { a: 1 }));
        assert_eq!(p.parse::<S>(format!("{{\"k\":{x},\"k\":{y},\"a\":2}}").as_bytes()), Ok(S { a: 2 }));
    }
}

/// What is wrong with these isn't checked, but everything else about the document is.
#[test]
fn unchecked() {
    #[derive(FromJson, PartialEq, Debug)]
    struct S {
        a: Option<u8>,
    }
    let kind = |p: &mut Parser, doc: &str| p.parse::<S>(doc.as_bytes()).map(|s| s.a).map_err(|e| e.kind);
    let mut all: Vec<Parser> = (0..WAYS).map(one_that_reads).collect();
    // (Twice, as the structure of a document may be known the second time.)
    for p in (0..2 * all.len()).map(|i| i % 6) {
        let p = &mut all[p];
        for doc in [
            "{\"k\":tru,\"a\":1}",
            "{\"k\":01,\"a\":1}",
            "{\"k\":[1,,2],\"a\":1}",
            "{\"k\":{1:2},\"a\":1}",
            "{\"k\":[}],\"a\":1}",
            "{\"k\":\"\\x\",\"a\":1}",
            "{\"k\":,\"a\":1}",
        ] {
            p.check_unknown(false);
            assert!(matches!(kind(p, doc), Ok(Some(1)) | Err(ErrorKind::Syntax)), "{doc}");
            assert!(p.validate(doc.as_bytes()).is_err());
            p.check_unknown(true);
            assert!(kind(p, doc).is_err(), "{doc}");
        }
        p.check_unknown(false);
        for doc in [
            "{\"k\":[1,\"a\":1}",
            "{\"k\":[1]]\"a\":1}",
            "{\"k\":[1]x,\"a\":1}",
            "{\"k\":x[1],\"a\":1}",
            "{\"k\":\"x\"1,\"a\":1}",
            "{\"k\":1\"x\",\"a\":1}",
            "{\"k\":\"x\"\"y\",\"a\":1}",
            "{\"k\":\"x,\"a\":1}",
            "{\"k\",\"a\":1}",
            "{\"k\",\"a\",\"a\":1}",
            "{\"a\",1,\"k\":1}",
            "{\"k\" \"a\":1}",
            "{k:1,\"a\":1}",
            "{\"k\":1,\"a\":01}",
            "{\"k\":[1],\"a\":1,}",
            "{\"k\":[1],\"a\":1",
            "{\"k\":[1],\"a\":1}}",
            "{\"k\":[1],\"a\":1,\"a\":1}",
        ] {
            assert!(kind(p, doc).is_err(), "{doc}");
        }
    }
}

/// So many duplicates that counting them might wrap around.
#[test]
fn many_duplicates() {
    macro_rules! fields {
        ($($f:ident)*) => {
            #[derive(FromJson, Debug)]
            #[allow(dead_code)]
            struct S { v: Option<Vec<String>>, $($f: Option<u8>),* }
            const NAMES: &[&str] = &["v", $(stringify!($f)),*];
        };
    }
    fields!(f0 f1 f2 f3 f4 f5 f6 f7 f8 f9 g0 g1 g2 g3 g4 g5 g6 g7 g8 g9 h0 h1 h2 h3 h4 h5 h6 h7 h8 h9 i0 i1 i2 i3 i4 i5 i6 i7 i8 i9 j0 j1 j2 j3 j4 j5 j6);
    assert_eq!(NAMES.len(), 48);
    let mut all: Vec<Parser> = (0..WAYS).map(one_that_reads).collect();
    let mut turn = 0;
    let mut refused = |members: &[usize], what: &str| {
        turn = (turn + 1) % all.len();
        let p = &mut all[turn];
        // Alternately scalars, empty lists where that is possible, and with something in between.
        for value in ["1", "null", "[]"] {
            if value == "1" && members.contains(&0) {
                continue;
            }
            for between in ["", "\"k\":2,", "\"l\":[2],"] {
                let text: String = members
                    .iter()
                    .map(|&i| format!("{between}\"{}\":{},", NAMES[i], if i == 0 || value != "[]" { value } else { "null" }))
                    .collect();
                let doc = format!("{{{}}}", text.trim_end_matches(','));
                for yes in [true, false] {
                    p.check_unknown(yes);
                    assert_eq!(p.parse::<S>(doc.as_bytes()).unwrap_err().kind, ErrorKind::DuplicateField, "{what}");
                }
            }
        }
    };
    let several = |list: &[(usize, usize)]| list.iter().flat_map(|&(field, n)| std::iter::repeat_n(field, n)).collect::<Vec<_>>();
    // 200 members, with sums that look like four.
    refused(&several(&[(47, 120), (1, 64), (10, 8), (20, 4), (30, 4)]), "1");
    refused(&several(&[(1, 64), (10, 8), (20, 4), (30, 4), (47, 120)]), "2");
    let mut r = Rng(5);
    for field in [0, 1, 46, 47] {
        for n in 2..600 {
            refused(&several(&[(field, n)]), &format!("{n} times {field}"));
            let mut some = several(&[(field, n)]);
            some.extend((0..r.below(300)).map(|_| r.below(48)));
            refused(&some, &format!("{n} times {field} and others"));
        }
    }
}

/// Every value of up to six of the characters that matter, right or wrong, in each of the ways to skip
/// one: in a short message, in a long one, inside a longer value, and as one of many.
#[test]
fn all_short_values() {
    #[derive(Deserialize, FromJson, PartialEq, Debug)]
    struct S {
        a: Option<u8>,
        b: Vec<u8>,
    }
    let zeros = |n: usize| vec!["0"; n].join(",");
    let around = [
        ("{\"k\":".into(), ",\"a\":1,\"b\":[]}".into()),
        ("{\"k\":".into(), format!(",\"a\":1,\"b\":[{}]}}", zeros(200))),
        (format!("{{\"b\":[{}],\"k\":[{},", zeros(200), zeros(70)), "],\"a\":1}".into()),
        (format!("{{\"b\":[{}],{}\"k\":", zeros(200), "\"l\":[1],".repeat(9)), ",\"a\":1}".into()),
    ];
    let signs = b"{}[],:\"1";
    let length = env("LENGTH", 5) as u32;
    let mut good = 0;
    for (which, (before, after)) in around.iter().enumerate() {
        let mut doc = Vec::new();
        for n in 0..=length {
            // The longest ones only in one way.
            for _ in 0..if n < length { WAYS } else { 1 } {
                let mut p = parser();
                for mut code in 0..8usize.pow(n) {
                    doc.clear();
                    doc.extend(before.as_bytes());
                    for _ in 0..n {
                        doc.push(signs[code % 8]);
                        code /= 8;
                    }
                    doc.extend(after.as_bytes());
                    let want = serde_json::from_slice::<S>(&doc).ok();
                    p.check_unknown(true);
                    let got = p.parse::<S>(&doc).ok();
                    assert_eq!(got, want, "{which} {}", String::from_utf8_lossy(&doc));
                    p.check_unknown(false);
                    let loose = p.parse::<S>(&doc).ok();
                    if want.is_some() {
                        good += 1;
                        assert_eq!(loose, want, "{which} {}", String::from_utf8_lossy(&doc));
                    }
                }
            }
        }
    }
    println!("{good} are fine");
}
