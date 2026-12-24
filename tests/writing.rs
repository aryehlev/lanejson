//! What is written fits into its buffer, wherever that ends. (That only shows with a sanitizer and `--cfg exact_buffers`.)
use lanejson::{to_vec, ToJson, Writer};
use serde::Serialize;
use std::collections::BTreeMap;

/// The first field is written before anything else is, so in there it is keys only for a long time.
#[derive(ToJson, Serialize)]
struct Node {
    next: Option<Box<Node>>,
    x: u8,
}
#[derive(ToJson, Serialize)]
struct Long {
    #[serde(rename = "a key that is about as long as a key can be, which is a hundred and sixteen bytes, and that is what this one has..")]
    next: Option<Box<Long>>,
    #[serde(
        rename = "another key that is about as long as a key can be, which is a hundred and sixteen bytes, and this one has as many..",
        skip_serializing_if = "Option::is_none"
    )]
    other: Option<Box<Long>>,
}
#[derive(ToJson, Serialize)]
struct Sometimes {
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<Box<Sometimes>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    n: Option<u64>,
}
/// Many short values without a string in between.
#[derive(ToJson, Serialize, Clone, Copy, Default)]
struct Short {
    a: u64,
    b: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    c: Option<f64>,
    d: f64,
    e: bool,
    f: f32,
    a_key_that_is_longer_than_thirty_two_bytes_and_has_to_be_copied_in_another_way: Option<f64>,
    g: (),
    h: (u64, f64, i8, bool),
    i: (i64, i64, i64),
    j: u8,
    k: i64,
    l: f64,
    #[serde(skip_serializing_if = "is_zero")]
    m: f64,
    n: Inner,
    o: f64,
    p: f64,
    q: u64,
    r: u64,
    s: u64,
    t: u64,
}
fn is_zero(x: &f64) -> bool {
    *x == 0.0
}
#[derive(ToJson, Serialize, Clone, Copy, Default)]
struct Inner(f64);
#[derive(ToJson, Serialize)]
struct Text<'a, T> {
    text: &'a str,
    value: T,
}

fn check<T: ToJson + Serialize>(v: &T) {
    // The buffer is as long as it was for the longest message before, so with other text in front this ends anywhere in it.
    let mut w = Writer::with_capacity(0);
    for n in (0..700).step_by(7) {
        let v = Text { text: &"x".repeat(n), value: v };
        let want = serde_json::to_vec(&v).unwrap();
        assert_eq!(String::from_utf8_lossy(w.write(&v)), String::from_utf8_lossy(&want));
        assert_eq!(to_vec(&v), want);
    }
}

#[test]
fn deep() {
    for depth in [0, 1, 2, 5, 11, 40, 120] {
        let mut a = Node { next: None, x: 1 };
        let mut b = Long { next: None, other: None };
        let mut c = Sometimes { next: None, n: None };
        for i in 0..depth {
            a = Node { next: Some(Box::new(a)), x: 200 };
            b = if i % 3 == 0 { Long { next: None, other: Some(Box::new(b)) } } else { Long { next: Some(Box::new(b)), other: None } };
            c = Sometimes { next: Some(Box::new(c)), n: (i % 2 == 0).then_some(u64::MAX) };
        }
        check(&a);
        check(&b);
        check(&c);
    }
}

#[test]
fn short_values() {
    let long = Short {
        a: u64::MAX,
        b: Some(i64::MIN),
        c: Some(-1.2345678901234567e-300),
        d: -0.00012345678901234567,
        e: false,
        f: -1.1754944e-38,
        a_key_that_is_longer_than_thirty_two_bytes_and_has_to_be_copied_in_another_way: Some(f64::MIN),
        g: (),
        h: (u64::MAX, -2.2250738585072014e-308, i8::MIN, false),
        i: (i64::MIN, 1, i64::MIN),
        j: 255,
        k: i64::MIN,
        l: 1.7976931348623157e308,
        m: -1234567890123456.7,
        n: Inner(-9.876543210987654e-5),
        o: 0.1,
        p: 123456789.12345678,
        q: u64::MAX,
        r: 1,
        s: u64::MAX / 7,
        t: u64::MAX,
    };
    check(&Short::default());
    check(&long);
    check(&vec![long; 9]);
    check(&vec![Some(long), None, Some(Short::default())]);
    check(&vec![(long, long); 3]);
    check(&(0..5).map(|i| (i, long)).collect::<BTreeMap<u32, Short>>().into_values().collect::<Vec<_>>());
}

#[test]
fn lists() {
    for n in (0..140).chain([1000]) {
        check(&vec![u64::MAX; n]);
        check(&vec![-0.00012345678901234567; n]);
        check(&vec![Some(i64::MIN); n]);
        check(&vec![false; n]);
        check(&vec![(); n]);
        check(&vec![(u64::MAX, "\n", -1.5e-300, vec![1u8; n % 5]); n % 20]);
        check(&vec![vec![f64::MAX; n % 7]; n % 11]);
    }
    let map: BTreeMap<String, f64> = (0..50).map(|i| ("k".repeat(i), 1e300 / (i + 1) as f64)).collect();
    check(&map);
}
