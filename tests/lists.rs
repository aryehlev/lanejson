//! Lists that are borrowed from the parser: the same documents as with `Vec`s lead to the same values,
//! and the same ones are refused.
//!
//! `FUZZ=<rounds>` runs more rounds, `SEED=<n>` other ones.
use lanejson::{to_vec, ErrorKind, FromJson, ToJson};

mod memory;
mod ways;
use ways::{one_that_reads, parser};

#[derive(FromJson, ToJson, Clone, Copy, PartialEq, Debug)]
struct Lent<'a> {
    id: Option<u32>,
    #[serde(default)]
    words: &'a [&'a str],
    #[serde(default)]
    small: &'a [u8],
    #[serde(default)]
    wide: &'a [i64],
    #[serde(default)]
    reals: &'a [Option<f64>],
    #[serde(default)]
    items: &'a [LentItem<'a>],
    #[serde(default)]
    pairs: &'a [(i32, bool)],
    #[serde(default)]
    lists: &'a [&'a [u16]],
    maybe: Option<&'a [i32]>,
    some: Option<&'a [LentItem<'a>]>,
}
#[derive(FromJson, ToJson, Clone, Copy, PartialEq, Debug)]
struct LentItem<'a> {
    name: Option<&'a str>,
    #[serde(default)]
    n: i32,
    #[serde(default)]
    flags: &'a [bool],
    #[serde(default)]
    items: &'a [LentItem<'a>],
}

#[derive(FromJson, ToJson, Clone, PartialEq, Debug)]
struct Owned<'a> {
    id: Option<u32>,
    #[serde(default)]
    words: Vec<&'a str>,
    #[serde(default)]
    small: Vec<u8>,
    #[serde(default)]
    wide: Vec<i64>,
    #[serde(default)]
    reals: Vec<Option<f64>>,
    #[serde(default)]
    items: Vec<OwnedItem<'a>>,
    #[serde(default)]
    pairs: Vec<(i32, bool)>,
    #[serde(default)]
    lists: Vec<Vec<u16>>,
    maybe: Option<Vec<i32>>,
    some: Option<Vec<OwnedItem<'a>>>,
}
#[derive(FromJson, ToJson, Clone, PartialEq, Debug)]
struct OwnedItem<'a> {
    name: Option<&'a str>,
    #[serde(default)]
    n: i32,
    #[serde(default)]
    flags: Vec<bool>,
    #[serde(default)]
    items: Vec<OwnedItem<'a>>,
}

/// Counts what is allocated by each thread.
struct Counting(memory::Tight);
thread_local!(static NET: std::cell::Cell<isize> = const { std::cell::Cell::new(0) });
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        NET.with(|n| n.set(n.get() + 1));
        self.0.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        NET.with(|n| n.set(n.get() - 1));
        self.0.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: std::alloc::Layout, size: usize) -> *mut u8 {
        self.0.realloc(p, l, size)
    }
}
#[global_allocator]
static ALLOC: Counting = Counting(memory::Tight::new());

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
    fn list(&mut self, out: &mut String, most: &[usize], mut one: impl FnMut(&mut Rng, &mut String)) {
        let most = most[self.below(most.len())];
        out.push('[');
        for i in 0..self.below(most + 1) {
            if i > 0 {
                out.push_str(if self.below(40) == 0 { " , " } else { "," });
            }
            one(self, out);
        }
        out.push(']');
    }
    fn string(&mut self, out: &mut String) {
        out.push('"');
        for _ in 0..self.below(12) {
            out.push_str(["a", "b", "ü", "7", "\\n", "\\u00e9", ",", "]"][self.below(8)]);
        }
        out.push('"');
    }
    fn item(&mut self, out: &mut String, depth: usize) {
        out.push('{');
        let mut first = true;
        let mut key = |r: &mut Rng, out: &mut String, k: &str| {
            let yes = r.below(3) > 0;
            if yes {
                out.push_str(if std::mem::take(&mut first) { "" } else { "," });
                out.push_str(&format!("\"{k}\":"));
            }
            yes
        };
        if key(self, out, "name") {
            self.string(out);
        }
        if key(self, out, "n") {
            out.push_str(&format!("{}", self.below(1 << 31) as i64 - (1 << 30)));
        }
        if key(self, out, "what") {
            self.list(out, &[3], |r, o| r.string(o));
        }
        if key(self, out, "flags") {
            self.list(out, &[2, 9, 100], |r, o| o.push_str(["true", "false"][r.below(2)]));
        }
        if depth > 0 && key(self, out, "items") {
            self.list(out, &[1, 3, 12], |r, o| r.item(o, depth - 1));
        }
        out.push('}');
    }
    fn document(&mut self) -> String {
        let mut s = String::from("{\"id\":7");
        for k in ["words", "small", "wide", "reals", "items", "pairs", "lists", "maybe", "some", "other"] {
            if self.below(3) == 0 {
                continue;
            }
            s.push_str(&format!(",\"{k}\":"));
            match k {
                "words" => self.list(&mut s, &[2, 10, 70, 300], |r, o| r.string(o)),
                "small" => self.list(&mut s, &[2, 10, 70, 300], |r, o| o.push_str(&r.below(256).to_string())),
                "wide" => self.list(&mut s, &[2, 10, 200], |r, o| o.push_str(&(r.below(1 << 62) as i64 - (1 << 61)).to_string())),
                "reals" => self.list(&mut s, &[2, 10, 200], |r, o| o.push_str(["null", "1.5", "-2e9", "0.125", "3"][r.below(5)])),
                "maybe" | "some" if self.below(5) == 0 => s.push_str("null"),
                "maybe" => self.list(&mut s, &[2, 10, 200], |r, o| o.push_str(&(r.below(1 << 31) as i64 - (1 << 30)).to_string())),
                "items" | "some" => self.list(&mut s, &[1, 5, 40], |r, o| r.item(o, 2)),
                "pairs" => self.list(&mut s, &[1, 5, 40], |r, o| o.push_str(&format!("[{},{}]", r.below(100), r.below(2) == 0))),
                "lists" => self.list(&mut s, &[1, 5, 40], |r, o| r.list(o, &[3, 70], |r, o| o.push_str(&r.below(65536).to_string()))),
                _ => self.item(&mut s, 1),
            }
        }
        s.push('}');
        s
    }
}

#[test]
fn same_as_vec() {
    let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|s| s.parse().ok()).unwrap_or(d);
    let mut r = Rng(env("SEED", 5));
    let (mut p, mut q) = (parser(), parser());
    let (mut good, mut bad) = (0, 0);
    for round in 0..env("FUZZ", 2000) * 3 {
        if round % 200 == 199 {
            p = parser();
        }
        let mut doc = r.document().into_bytes();
        if round % 2 == 1 {
            for _ in 0..1 + r.below(2) {
                let i = r.below(doc.len());
                match r.below(3) {
                    0 => drop(doc.remove(i)),
                    1 => doc.insert(i, b"{}[],:\"\\ 1-.et"[r.below(14)]),
                    _ => doc[i] = b"{}[],:\"\\ 1-.et"[r.below(14)],
                }
            }
        }
        let check = round % 4 < 2;
        p.check_unknown(check);
        q.check_unknown(check);
        let text = String::from_utf8_lossy(&doc);
        let a = p.parse_borrowed::<Lent>(&doc).map(|v| to_vec(&v));
        let b = q.parse_borrowed::<Owned>(&doc).map(|v| to_vec(&v));
        // Without checking everything it depends on how it is read whether a mistake in what nobody wants is noticed.
        let unsure = !check && q.check_unknown(true).parse::<Owned>(&doc).is_err();
        q.check_unknown(check);
        match (&a, &b) {
            (Ok(a), Ok(b)) => {
                if let Some(i) = a.iter().zip(b).position(|(x, y)| x != y).or((a.len() != b.len()).then_some(a.len().min(b.len()))) {
                    let part = |v: &Vec<u8>| String::from_utf8_lossy(&v[i.saturating_sub(100)..(i + 60).min(v.len())]).into_owned();
                    panic!("{}\n{}\n{text}", part(a), part(b));
                }
            }
            (Err(_), Err(_)) => {}
            _ => assert!(unsure, "{:?} {:?}\n{text}", a.is_ok(), b.is_ok()),
        }
        *if a.is_ok() { &mut good } else { &mut bad } += 1;
        let mut place = None;
        assert!(p.parse_borrowed_into::<Lent>(&doc, &mut place).map(|v| to_vec(v)).is_ok() == b.is_ok() || unsure);
        // Without borrowing from the parser there is nowhere to put them.
        if let Err(e) = p.parse::<Lent>(&doc) {
            assert!(unsure || b.is_err() || matches!(e.kind, ErrorKind::NotBorrowed | ErrorKind::BadValue), "{e}\n{text}");
        }
    }
    println!("{good} documents accepted, {bad} refused");
    assert!(good > bad / 4 && bad > good / 9);
}

#[test]
fn not_borrowed() {
    let mut all = [0, 1, 2, 3, 4, 5].map(one_that_reads);
    for turn in 0..30 {
        let p = &mut all[turn % 6];
        assert_eq!(p.parse::<Lent>(br#"{"id":1,"small":[],"items":[]}"#).unwrap().id, Some(1));
        for doc in [r#"{"small":[1]}"#, r#"{"items":[{}]}"#, r#"{"lists":[[]]}"#, r#"{"pairs":[[1,true]]}"#] {
            assert_eq!(p.parse::<Lent>(doc.as_bytes()).unwrap_err().kind, ErrorKind::NotBorrowed);
            let mut place = None;
            assert_eq!(p.parse_into::<Lent>(doc.as_bytes(), &mut place).unwrap_err().kind, ErrorKind::NotBorrowed);
            assert!(p.parse_borrowed::<Lent>(doc.as_bytes()).is_ok());
        }
    }
}

/// Elements are made before it is clear how many there are. Those have to go again.
#[test]
fn nothing_leaks() {
    #[derive(FromJson, PartialEq, Debug)]
    struct Item {
        inner: Box<Inner>,
        n: Option<u8>,
    }
    #[derive(FromJson, PartialEq, Debug)]
    struct Inner {
        #[serde(default)]
        n: u8,
    }
    let before = NET.with(|n| n.get());
    let mut p = parser();
    let mut r = Rng(3);
    for round in 0..9000 {
        if round % 1000 == 999 {
            p = parser();
        }
        let n = [0, 1, 3, 9, 40, 150][r.below(6)];
        let mut doc = format!("[{}]", vec![r#"{"n":1,"inner":{"n":2}}"#; n].join(","));
        if round % 3 == 2 {
            doc.insert(r.below(doc.len()), ['}', ',', ' ', '1'][r.below(4)]);
        }
        let v = p.parse::<Vec<Item>>(doc.as_bytes());
        assert!(round % 3 == 2 || v.unwrap().len() == n);
    }
    drop(p);
    assert_eq!(NET.with(|n| n.get()), before);
}

/// In a map, and by themselves.
#[test]
fn elsewhere() {
    let mut p = parser();
    for n in (0..80).chain(0..80).chain(0..80) {
        if n % 20 == 0 {
            p = parser();
        }
        let list = format!("[{}]", (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(","));
        let want: Vec<u16> = (0..n).collect();
        let doc = format!(r#"{{"a":{list},"b":[],"c":{list}}}"#);
        let m = p.parse_borrowed::<std::collections::BTreeMap<&str, &[u16]>>(doc.as_bytes()).unwrap();
        assert_eq!((m["a"], m["b"], m["c"], m.len()), (&want[..], &[][..], &want[..], 3));
        assert_eq!(p.parse_borrowed::<&[u16]>(list.as_bytes()).unwrap(), want);
        let nested = format!("[{list},{list},[]]");
        assert_eq!(p.parse_borrowed::<Vec<&[u16]>>(nested.as_bytes()).unwrap(), [&want[..], &want[..], &[]]);
        assert_eq!(p.parse_borrowed::<(&[u16], Option<&[u16]>, &[f64])>(nested.as_bytes()).unwrap(), (&want[..], Some(&want[..]), &[][..]));
    }
}

/// What a parser remembers about messages doesn't grow forever, even if there are new keys in each.
#[test]
fn random_keys() {
    let mut r = Rng(5);
    for way in 0..ways::WAYS {
        let mut p = one_that_reads(way);
        let mut some = || {
            for _ in 0..20_000 {
                let (a, b, key) = (r.below(30), r.below(30), r.below(usize::MAX));
                let list = |n: usize| vec!["1"; n].join(",");
                let doc = format!(r#"{{"id":{a},"x{key:016x}":[1],"small":[{}],"wide":[{}]}}"#, list(a), list(b));
                let v = p.parse_borrowed::<Lent>(doc.as_bytes()).unwrap();
                assert_eq!((v.id, v.small.len(), v.wide.len()), (Some(a as u32), a, b));
            }
            NET.get()
        };
        let (before, after) = (some(), some());
        assert!(after - before < 2000, "way {way}: {before} pieces of memory, then {after}");
    }
}

/// Values without a size, and large ones.
#[test]
fn sizes() {
    #[derive(FromJson, Clone, Copy, PartialEq, Debug)]
    struct Nothing {}
    #[derive(FromJson, Clone, Copy, PartialEq, Debug)]
    #[repr(align(128))]
    struct Large {
        n: u8,
    }
    #[derive(FromJson, Clone, Copy, PartialEq, Debug)]
    struct Both<'a> {
        a: &'a [Nothing],
        b: Option<&'a [Large]>,
        c: Option<&'a [()]>,
    }
    for n in (1..100usize).chain(1..100).chain(1..100) {
        let mut p = parser();
        for _ in 0..3 {
            let all = |one: &str| vec![one; n].join(",");
            let doc = format!(r#"{{"a":[{}],"b":[{}],"c":[{}]}}"#, all(r#"{"x":[1]}"#), all(r#"{"n":3}"#), all("null"));
            let v = p.parse_borrowed::<Both>(doc.as_bytes()).unwrap();
            assert_eq!((v.a, v.b, v.c), (&vec![Nothing {}; n][..], Some(&vec![Large { n: 3 }; n][..]), Some(&vec![(); n][..])));
            assert!(v.b.unwrap().as_ptr().is_aligned());
        }
    }
    // Also where they aren't in a list, or in one with memory of its own.
    #[derive(FromJson, PartialEq, Debug)]
    struct Owner {
        n: Nothing,
        o: Option<Nothing>,
        l: Vec<Nothing>,
        s: String,
        all: Vec<Large>,
        next: Option<Box<Owner>>,
    }
    for _ in 0..24 {
        let mut p = parser();
        for i in 0..20usize {
            assert_eq!(p.parse::<Nothing>(if i % 2 == 0 { b"{}" } else { br#"{"x":{"y":[1]}}"# }).unwrap(), Nothing {});
            assert_eq!(p.parse::<Vec<Nothing>>(br#"[{},{"x":1},{"n":{}}]"#).unwrap().len(), 3);
            let (list, large) = (vec!["{}"; i % 3].join(","), vec![r#"{"n":7}"#; 1 + i % 2].join(","));
            let one = format!(r#""n":{{}},"o":{{"a":{i}}},"l":[{list}],"s":"text {i}","all":[{large}]"#);
            let v = p.parse_borrowed::<Owner>(format!(r#"{{{one},"next":{{{one}}}}}"#).as_bytes()).unwrap();
            let want = |next| Owner {
                n: Nothing {},
                o: Some(Nothing {}),
                l: vec![Nothing {}; i % 3],
                s: format!("text {i}"),
                all: vec![Large { n: 7 }; 1 + i % 2],
                next,
            };
            assert!(v.all.as_ptr().is_aligned());
            assert_eq!(v, want(Some(Box::new(want(None)))));
        }
    }
}

/// A list of its own is where it should be, whatever its elements need.
#[test]
fn alignment() {
    #[derive(FromJson, Clone, Copy, PartialEq, Debug)]
    struct Mixed<'a> {
        a: &'a [u8],
        b: &'a [u64],
        c: &'a [u16],
        d: &'a [f64],
    }
    let mut p = parser();
    for n in (1..80usize).chain(1..80).chain(1..80) {
        if n % 15 == 0 {
            p = parser();
        }
        let ones = |k: usize| vec!["1"; k].join(",");
        let doc = format!(r#"[{{"a":[{}],"b":[{}],"c":[{}],"d":[1.5]}}]"#, ones(n), ones(n % 7 + 1), ones(n % 5 + 1));
        let v = p.parse_borrowed::<&[Mixed]>(doc.as_bytes()).unwrap()[0];
        assert_eq!((v.a, v.b, v.c, v.d), (&vec![1u8; n][..], &vec![1u64; n % 7 + 1][..], &vec![1u16; n % 5 + 1][..], &[1.5][..]));
        assert!(v.b.as_ptr().is_aligned() && v.c.as_ptr().is_aligned() && v.d.as_ptr().is_aligned());
    }
}

/// Keys that are written in an unusual way are found all the same, in whatever state the tables are.
#[test]
fn escaped_keys() {
    #[derive(FromJson, PartialEq, Debug)]
    struct Outer {
        id: Option<u32>,
        inner: Option<Inner>,
        #[serde(default)]
        list: Vec<Inner>,
    }
    #[derive(FromJson, PartialEq, Debug)]
    struct Inner {
        id: Option<u32>,
        #[serde(rename = "a\"b")]
        quote: Option<u32>,
    }
    #[derive(FromJson, PartialEq, Debug)]
    #[serde(deny_unknown_fields)]
    struct Strict {
        id: Option<u32>,
    }
    let docs = [
        r#"{"id":1,"x":0,"inner":{"id":2,"a\"b":3},"list":[{"id":4},{"y":0,"a\"b":5}]}"#,
        r#"{"\u0069d":1,"x":0,"inner":{"i\u0064":2,"\u0061\"b":3},"list":[{"\u0069\u0064":4},{"y":0,"a\u0022b":5}]}"#,
        r#"{ "\u0069d" : 1 , "\u0078" : 0 , "inner" : { "id" : 2 , "a\"\u0062" : 3 } , "list" : [ { "id" : 4 } , { "a\"b" : 5 } ] }"#,
    ];
    let mut p = parser();
    for round in 0..6000 {
        if round % 1000 == 999 {
            p = parser();
        }
        p.check_unknown(round % 3 != 0);
        for doc in docs {
            let v = p.parse::<Outer>(doc.as_bytes()).unwrap();
            let inner = |id, quote| Inner { id, quote };
            assert_eq!(
                v,
                Outer { id: Some(1), inner: Some(inner(Some(2), Some(3))), list: vec![inner(Some(4), None), inner(None, Some(5))] }
            );
        }
        assert_eq!(p.parse::<Outer>(br#"{"id":1,"\u0069d":1}"#).unwrap_err().kind, ErrorKind::DuplicateField);
        assert_eq!(p.parse::<Strict>(br#"{"\u0069d":1}"#).unwrap().id, Some(1));
        assert_eq!(p.parse::<Strict>(br#"{"\u0069e":1}"#).unwrap_err().kind, ErrorKind::UnknownField);
        // More and more keys that aren't fields.
        let doc = format!(r#"{{"id":1,"k{round}":[1],"{round}":"x","inner":{{"q{round}":1,"id":2}}}}"#);
        assert_eq!(p.parse::<Outer>(doc.as_bytes()).unwrap().inner.unwrap().id, Some(2));
    }
}
