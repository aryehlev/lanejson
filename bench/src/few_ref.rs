//! The same with plain `&str`s.
use crate::rtb_ref::Str;
use lanejson::{FromJson, ToJson};
use serde::{Deserialize, Serialize};

include!("model.rs");
include!("few_model.rs");
