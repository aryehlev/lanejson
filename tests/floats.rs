//! Numbers with a point, many at once, compared with the standard library.
use lanejson::FromJson;

mod ways;
use ways::parser;

#[derive(FromJson, Debug)]
struct Values {
    v: Vec<f64>,
}
#[derive(FromJson, Debug)]
struct Optional {
    v: Vec<Option<f64>>,
}

struct Random(u64);
impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 20) % n
    }
}
fn number(r: &mut Random) -> String {
    let digits = |r: &mut Random, n: u64| (0..n).map(|_| (b'0' + r.below(10) as u8) as char).collect::<String>();
    let sign = if r.below(3) == 0 { "-" } else { "" };
    match r.below(15) {
        // With an exponent, of all kinds.
        12..=14 => {
            let (a, b) = (r.below(4), r.below(20));
            let whole = if r.below(8) == 0 { "0".into() } else { format!("{}{}", 1 + r.below(9), digits(r, a)) };
            let rest = if b == 0 { String::new() } else { format!(".{}", digits(r, b)) };
            let most = [10, 30, 60, 320][r.below(4) as usize];
            let e = r.below(most);
            let minus = ["-", "-", "-", "+", ""][r.below(5) as usize];
            // (Nothing that is too large.)
            let e = if minus == "-" { e } else { e % 290 };
            let e = if r.below(3) == 0 { format!("{e:02}") } else { format!("{e}") };
            format!("{sign}{whole}{rest}{}{minus}{e}", ["e", "e", "E"][r.below(3) as usize])
        }
        0 => format!("{sign}{}", r.below(20)),
        1 => format!("{sign}{}.{}", r.below(1000), r.below(1000)),
        2 => {
            let n = 1 + r.below(19);
            format!("{sign}0.{}", digits(r, n))
        }
        3 => {
            let n = 1 + r.below(24);
            format!("{sign}{}.{}", 1 + r.below(9), digits(r, n))
        }
        4 => {
            let (a, b) = (r.below(20), 1 + r.below(22));
            format!("{sign}{}{}.{}", 1 + r.below(9), digits(r, a), digits(r, b))
        }
        5 => {
            let a = r.below(22);
            format!("{sign}{}{}", 1 + r.below(9), digits(r, a))
        }
        6 => format!("{:?}", f64::from_bits(r.next() >> 2 | 1 << 60).min(1e300)),
        7 => format!("{:.*}", r.below(18) as usize, (r.next() as f64 / u64::MAX as f64 - 0.5) * 360.0),
        // Just between two of them, or nearly.
        8 => {
            let (m, e) = (r.next() >> 11 | 1 << 52, r.below(5) as u32);
            let half = (2 * m as u128 + 1) * 5u128.pow(e) + r.below(3) as u128 - 1;
            let t = half.to_string();
            let at = t.len() - (e as usize).max(1);
            format!("{sign}{}.{}", &t[..at], &t[at..])
        }
        9 => format!("{sign}{}e{}", r.below(100), r.below(40) as i64 - 20),
        10 => format!("{sign}0.{}{}", "0".repeat(r.below(20) as usize), 1 + r.below(1000)),
        _ => format!(
            "{sign}{}",
            ["0", "0.0", "0.5", "1.0", "100", "9007199254740993", "9007199254740992.0", "0.00", "10.10"][r.below(9) as usize]
        ),
    }
}

#[test]
fn values() {
    let mut r = Random(7);
    let mut p = parser();
    let rounds = if cfg!(debug_assertions) { 3_000 } else { 100_000 };
    for round in 0..rounds {
        if round % 1000 == 999 {
            p = parser();
        }
        let n = 1 + r.below(if round % 50 == 0 { 300 } else { 40 }) as usize;
        let t: Vec<String> = (0..n).map(|_| number(&mut r)).collect();
        let text = format!("{{\"v\":[{}]}}", t.join(","));
        let got: Values = p.parse(text.as_bytes()).unwrap_or_else(|e| panic!("{e} {text}"));
        assert_eq!(got.v.len(), n);
        for (g, t) in got.v.iter().zip(&t) {
            assert_eq!(g.to_bits(), t.parse::<f64>().unwrap().to_bits(), "{t}");
        }
        let t: Vec<String> = (0..n).map(|_| if r.below(4) == 0 { "null".into() } else { number(&mut r) }).collect();
        let text = format!("{{\"v\":[{}]}}", t.join(","));
        let got: Optional = p.parse(text.as_bytes()).unwrap_or_else(|e| panic!("{e} {text}"));
        for (g, t) in got.v.iter().zip(&t) {
            assert_eq!(g.map(f64::to_bits), t.parse::<f64>().ok().map(f64::to_bits), "{t}");
        }
    }
}

#[test]
fn mistakes() {
    let mut r = Random(99);
    let mut p = parser();
    const BAD: &[&str] = &[
        "1e5e5",
        "1e--5",
        "1e-",
        "1.5e+",
        "1e+-5",
        "1ee5",
        "1.5e5.",
        "1.5e1.5",
        "1.5e-0x1",
        "e5",
        "-e5",
        "1.e-5",
        ".5e-5",
        "01e-5",
        "1.2345678901234e-0a",
        "1.5e-:5",
        "1.5e/5",
        "1.5e",
        "1.5E-",
        "1e5-",
        "1e5-1",
        "-",
        "--1",
        "-.5",
        ".5",
        "1.",
        "-1.",
        "01",
        "-01",
        "1.e5",
        "1e",
        "1e+",
        "+1",
        "00.5",
        "00",
        "1e999",
        "nan",
        "1.5.5",
        "1-",
        "1..5",
        "0x1",
        "1.-5",
        "1/2",
        "1234567890123456.",
        "12345678901234567.",
        "1.2345678901234567.",
        "0123456789.5",
        "nul",
        "null1",
        "true",
        "\"1\"",
        "-null",
        "1.2345678.9012345",
        "1.23456789012345678.1",
        "0.1.",
        "12:5",
        "1.2/3",
        "-0123456789.5",
        "123456789012345678.1234.5",
        "012345678901234.5",
        "1.234567890123456a",
    ];
    for (i, bad) in BAD.iter().cycle().take(6 * BAD.len()).enumerate() {
        if i % BAD.len() == 0 {
            p = parser();
        }
        for n in [1, 3, 8, 9, 30] {
            for _ in 0..4 {
                let mut t: Vec<String> = (0..n).map(|_| number(&mut r)).collect();
                let at = r.below(n) as usize;
                t[at] = bad.to_string();
                let text = format!("{{\"v\":[{}]}}", t.join(","));
                assert!(p.parse::<Values>(text.as_bytes()).is_err(), "{text}");
                assert!(p.parse::<Optional>(text.as_bytes()).is_err(), "{text}");
            }
        }
    }
    // Everything that can be made of a few characters.
    const ALL: &[u8] = b"0159.-e+";
    for n in [6, 1, 2, 3, 4, 5, 1, 2, 3, 4, 5, 1, 2, 3, 4, 5, 1, 2, 3, 4, 5, 1, 2, 3, 4, 5, 1, 2, 3, 4, 5] {
        if n == 1 {
            p = parser();
        }
        for i in 0..ALL.len().pow(n) {
            let s: String = (0..n).map(|k| ALL[i / ALL.len().pow(k) % ALL.len()] as char).collect();
            let want = serde_json::from_str::<f64>(&s).ok();
            let text = format!("{{\"v\":[1.5,2,{s},0.25]}}");
            let got = p.parse::<Values>(text.as_bytes()).ok().map(|v| v.v[2]);
            assert_eq!(got.map(f64::to_bits), want.map(f64::to_bits), "{s}");
        }
    }
}

macro_rules! tuples {
    ($name:ident, $n:literal, $t:ty) => {
        #[test]
        fn $name() {
            #[derive(FromJson, Debug)]
            struct Lists {
                a: Vec<Vec<$t>>,
                b: Option<i32>,
            }
            let mut r = Random(5 + $n);
            let mut p = parser();
            let rounds = if cfg!(debug_assertions) { 2_000 } else { 60_000 };
            for round in 0..rounds {
                if round % 1000 == 999 {
                    p = parser();
                }
                let mut want = vec![];
                let mut lists = vec![];
                for _ in 0..r.below(4) {
                    let n = r.below(if round % 20 == 0 { 100 } else { 12 }) as usize;
                    let all: Vec<Vec<String>> = (0..n).map(|_| (0..$n).map(|_| number(&mut r)).collect()).collect();
                    want.push(
                        all.iter().map(|t| t.iter().map(|x| x.parse::<f64>().unwrap().to_bits()).collect::<Vec<_>>()).collect::<Vec<_>>(),
                    );
                    lists.push(format!("[{}]", all.iter().map(|t| format!("[{}]", t.join(","))).collect::<Vec<_>>().join(",")));
                }
                let mut text = format!("{{\"a\":[{}],\"b\":7}}", lists.join(","));
                if r.below(4) == 0 {
                    text = text.replace(',', ", ").replace('[', "[ ");
                }
                let got: Lists = p.parse(text.as_bytes()).unwrap_or_else(|e| panic!("{e} {text}"));
                let flat = |v: &$t| {
                    // Safety: this is all there is in it.
                    let v: [f64; $n] = unsafe { std::mem::transmute_copy(v) };
                    v.map(f64::to_bits).to_vec()
                };
                assert_eq!(got.a.iter().map(|l| l.iter().map(flat).collect::<Vec<_>>()).collect::<Vec<_>>(), want, "{text}");
                assert_eq!(got.b, Some(7));
                // One character that is wrong: the result has to be the same as serde's.
                let mut bad = text.clone().into_bytes();
                let at = r.below(bad.len() as u64) as usize;
                bad[at] = b"[],.:{}\"0-e x"[r.below(13) as usize];
                #[derive(serde::Deserialize)]
                #[allow(dead_code)]
                struct Theirs {
                    a: Vec<Vec<$t>>,
                    b: Option<i32>,
                }
                for check in [true, false] {
                    p.check_unknown(check);
                    let (ours, theirs) = (p.parse::<Lists>(&bad), serde_json::from_slice::<Theirs>(&bad));
                    if check || theirs.is_ok() {
                        assert_eq!(ours.is_ok(), theirs.is_ok(), "{}", String::from_utf8_lossy(&bad));
                    }
                    if let (Ok(o), Ok(t)) = (ours, theirs) {
                        assert_eq!(
                            o.a.iter().map(|l| l.iter().map(flat).collect::<Vec<_>>()).collect::<Vec<_>>(),
                            t.a.iter().map(|l| l.iter().map(flat).collect::<Vec<_>>()).collect::<Vec<_>>()
                        );
                    }
                }
                p.check_unknown(true);
            }
        }
    };
}
tuples!(ones, 1, (f64,));
tuples!(pairs, 2, (f64, f64));
tuples!(threes, 3, (f64, f64, f64));
tuples!(fours, 4, (f64, f64, f64, f64));
