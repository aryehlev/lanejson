//! The same bid request for someone who has no use for most of it. What a struct has no field
//! for has to be skipped.
use crate::rtb::Str;
use lanejson::{FromJson, ToJson};
use serde::{Deserialize, Serialize};

include!("model.rs");
include!("few_model.rs");
