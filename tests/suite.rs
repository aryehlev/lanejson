//! Nicolas Seriot's JSONTestSuite: valid documents must be accepted, invalid ones
//! rejected. `bench/get_data.sh` fetches it; without it the test passes without doing
//! anything.
use lanejson::Parser;

#[test]
fn json_test_suite() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/bench/vendor/JSONTestSuite/test_parsing");
    let Ok(files) = std::fs::read_dir(dir) else {
        eprintln!("skipped: JSONTestSuite is missing, run bench/get_data.sh");
        return;
    };
    let mut p = Parser::new();
    let (mut wrong, mut n) = (vec![], [0; 3]);
    for f in files {
        let f = f.unwrap();
        let name = f.file_name().into_string().unwrap();
        let doc = std::fs::read(f.path()).unwrap();
        let ok = p.validate(&doc).is_ok();
        match name.as_bytes()[0] {
            b'y' => {
                n[0] += 1;
                if !ok {
                    wrong.push(name);
                }
            }
            b'n' => {
                n[1] += 1;
                if ok {
                    wrong.push(name);
                }
            }
            // Up to the implementation.
            _ => {
                n[2] += 1;
                println!("{} {name}", if ok { "accepted" } else { "rejected" });
            }
        }
    }
    println!("{} valid, {} invalid, {} optional", n[0], n[1], n[2]);
    assert!(n[0] > 90 && n[1] > 180);
    assert!(wrong.is_empty(), "{wrong:#?}");
}
