//! A fast JSON parser and serializer for Rust structs.
//!
//! ```
//! use lanejson::{FromJson, Parser, ToJson, Writer};
//! use std::borrow::Cow;
//!
//! #[derive(Debug, PartialEq, FromJson, ToJson)]
//! struct Imp<'a> {
//!     id: Cow<'a, str>,
//!     #[serde(rename = "bidfloor", skip_serializing_if = "Option::is_none")]
//!     floor: Option<f64>,
//!     #[serde(default)]
//!     api: Vec<u8>,
//! }
//!
//! // One parser and one writer per thread, so that their buffers and tables are reused.
//! let mut parser = Parser::new();
//! let mut writer = Writer::new();
//!
//! let imp: Imp = parser.parse(br#"{"id": "1", "ext": {"x": [1, 2]}, "bidfloor": 0.25}"#)?;
//! assert_eq!(imp, Imp { id: "1".into(), floor: Some(0.25), api: vec![] });
//! assert_eq!(writer.write(&imp), br#"{"id":"1","bidfloor":0.25,"api":[]}"#);
//! # Ok::<(), lanejson::Error>(())
//! ```
//!
//! The derive macros read the `#[serde(...)]` attributes that structs already have.
//! Those they don't support are compile errors, not surprises at run time.
//!
//! Build with a `target-cpu` that suits the machine, such as `-C target-cpu=native`.
//! Which instructions to use is decided at compile time, and without that flag it is
//! only the few that every CPU of the architecture has.
//!
//! See the README for how it works, how fast it is, and where it isn't a good fit.
#![allow(clippy::missing_safety_doc)]

mod ahead;
#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx512f",
    target_feature = "avx512bw",
    target_feature = "avx512vl",
    target_feature = "avx512vbmi",
    target_feature = "avx512vbmi2",
    target_feature = "bmi2",
    target_feature = "pclmulqdq"
))]
#[path = "wide/mod.rs"]
mod arch;
#[cfg(not(all(
    target_arch = "x86_64",
    target_feature = "avx512f",
    target_feature = "avx512bw",
    target_feature = "avx512vl",
    target_feature = "avx512vbmi",
    target_feature = "avx512vbmi2",
    target_feature = "bmi2",
    target_feature = "pclmulqdq"
)))]
#[path = "plain/mod.rs"]
mod arch;
pub mod de;
mod num;
mod queue;
mod scan;
pub mod schema;
pub mod ser;

pub use de::{Error, ErrorKind, FromJson, Parser};
#[cfg(feature = "derive")]
pub use lanejson_derive::{FromJson, ToJson};
pub use ser::{to_string, to_vec, ToJson, Writer};
