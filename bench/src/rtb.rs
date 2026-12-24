//! OpenRTB 2.6 bid request, declared once and shared by every Rust library.
use lanejson::{FromJson, ToJson};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fmt;

/// A string that borrows from the input unless it contained escapes.
///
/// Plain `Option<Cow<str>>` always allocates under serde, which would slow the
/// serde-based libraries down unfairly, so this wrapper borrows whenever the
/// deserializer offers a borrowed string.
#[derive(Clone, Debug, PartialEq, Default, FromJson, ToJson)]
pub struct Str<'a>(pub Cow<'a, str>);

impl<'de: 'a, 'a> Deserialize<'de> for Str<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Cow<'de, str>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a string")
            }
            fn visit_borrowed_str<E>(self, v: &'de str) -> Result<Self::Value, E> {
                Ok(Cow::Borrowed(v))
            }
            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(Cow::Owned(v.to_owned()))
            }
            fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
                Ok(Cow::Owned(v))
            }
        }
        d.deserialize_str(V).map(Str)
    }
}
impl Serialize for Str<'_> {
    #[inline]
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

include!("model.rs");
include!("rtb_model.rs");
