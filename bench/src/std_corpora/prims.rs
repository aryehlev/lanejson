use lanejson::de::{Builder, Cx, FromKey, Info, Token};
use lanejson::ser::{put_raw, ToKey};
use lanejson::{FromJson, ToJson, Writer};
use serde::de::{Deserialize, Deserializer, Visitor};
use serde::ser::{Serialize, Serializer};
use std::borrow::Cow;
use std::fmt::{self, Display};
use std::marker::PhantomData;
use std::str::FromStr;

/// A number written as a string.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PrimStr<T>(pub T);

impl<T: Display> Serialize for PrimStr<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&self.0)
    }
}
impl<'de, T: FromStr> Deserialize<'de> for PrimStr<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T>(PhantomData<T>);
        impl<T: FromStr> Visitor<'_> for V<T> {
            type Value = PrimStr<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("number represented as string")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<PrimStr<T>, E> {
                T::from_str(v).map(PrimStr).map_err(|_| E::custom("bad number"))
            }
        }
        d.deserialize_str(V(PhantomData))
    }
}
unsafe impl<'de, T: FromJson<'de>> FromJson<'de> for PrimStr<T> {
    const SCALAR: bool = true;
    fn empty() -> Self {
        PrimStr(T::empty())
    }
    #[inline(always)]
    fn scalar(t: &mut Token<'_, 'de>) -> Option<Self> {
        T::scalar(&mut t.unquote()?).map(PrimStr)
    }
}
unsafe impl<T: ToJson> ToJson for PrimStr<T> {
    #[inline]
    unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
        *p = b'"';
        let p = self.0.write(w, p.add(1));
        *p = b'"';
        w.room(p.add(1), lanejson::ser::SLACK)
    }
}
impl<T: FromStr> FromKey<'_> for PrimStr<T> {
    fn from_key(k: Cow<str>) -> Option<Self> {
        T::from_str(&k).ok().map(PrimStr)
    }
}
impl<T: ToJson> ToKey for PrimStr<T> {
    unsafe fn write_key(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
        self.write(w, p)
    }
}

/// Six hex digits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color(pub u32);
impl Color {
    #[inline]
    fn text(self) -> [u8; 6] {
        std::array::from_fn(|i| b"0123456789ABCDEF"[(self.0 >> (20 - 4 * i)) as usize & 15])
    }
}
impl Serialize for Color {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(std::str::from_utf8(&self.text()).unwrap())
    }
}
impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl Visitor<'_> for V {
            type Value = Color;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("color string")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Color, E> {
                u32::from_str_radix(v, 16).map(Color).map_err(|_| E::custom("bad color"))
            }
        }
        d.deserialize_str(V)
    }
}
unsafe impl<'de> FromJson<'de> for Color {
    const SCALAR: bool = true;
    fn empty() -> Self {
        Color(0)
    }
    #[inline(always)]
    fn scalar(t: &mut Token<'_, 'de>) -> Option<Self> {
        u32::from_str_radix(&t.text()?, 16).ok().map(Color)
    }
}
unsafe impl ToJson for Color {
    #[inline]
    unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
        let t = self.text();
        let q = [b'"', t[0], t[1], t[2], t[3], t[4], t[5], b'"'];
        put_raw(w, p, std::str::from_utf8_unchecked(&q))
    }
}

/// An array that is always empty.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Empty;
impl Serialize for Empty {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        [(); 0].serialize(s)
    }
}
impl<'de> Deserialize<'de> for Empty {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Empty;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("empty array")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, _: A) -> Result<Empty, A::Error> {
                Ok(Empty)
            }
        }
        d.deserialize_tuple(0, V)
    }
}
unsafe impl<'de> FromJson<'de> for Empty {
    const SCALAR: bool = false;
    const LIST: bool = true;
    fn empty() -> Self {
        Empty
    }
    fn build(b: &mut Builder<'_>) {
        <Vec<()>>::build(b)
    }
    #[inline]
    unsafe fn walk(cx: &Cx<'de>, kp: *const u32, _: *mut Self, info: &Info) -> *const u32 {
        let mut v: Vec<()> = Vec::new();
        let kp = <Vec<()>>::walk(cx, kp, &mut v, info);
        if !kp.is_null() && !v.is_empty() {
            return cx.fail(lanejson::ErrorKind::BadValue, 0);
        }
        kp
    }
}
unsafe impl ToJson for Empty {
    #[inline]
    unsafe fn write(&self, w: &mut Writer, p: *mut u8) -> *mut u8 {
        put_raw(w, p, "[]")
    }
}
