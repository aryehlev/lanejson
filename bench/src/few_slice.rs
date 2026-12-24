//! The same bid request with lists that are borrowed from the parser.
use lanejson::{FromJson, ToJson};

pub type Str<'a> = &'a str;

include!("model_slice.rs");
include!("few_model.rs");
