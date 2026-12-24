//! The same bid request with plain `&str`s, which is what `string_view` is in C++.
//! serde can't read strings with escapes into those.
use lanejson::{FromJson, ToJson};
use serde::{Deserialize, Serialize};

pub type Str<'a> = &'a str;

include!("model.rs");
include!("rtb_model.rs");
