// Declares structs for any string type `Str`. Included by `rtb.rs`, `few.rs` and so on.

/// `opt`: skipped when absent. `vec`: defaults to empty, skipped when empty.
macro_rules! model {
    ($(struct $name:ident { $($(#[$m:meta])* $f:ident : $kind:ident $t:ty,)* })*) => {$(
        model!(@one $name [] $($(#[$m])* $f : $kind $t,)*);
    )*};
    (@one $name:ident [$($done:tt)*]) => {
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, FromJson, ToJson)]
        pub struct $name<'a> { $($done)* #[serde(skip)] pub _p: std::marker::PhantomData<&'a ()> }
    };
    (@one $name:ident [$($done:tt)*] $(#[$m:meta])* $f:ident : req $t:ty, $($rest:tt)*) => {
        model!(@one $name [$($done)* $(#[$m])* #[serde(borrow)] pub $f: $t,] $($rest)*);
    };
    (@one $name:ident [$($done:tt)*] $(#[$m:meta])* $f:ident : num $t:ty, $($rest:tt)*) => {
        model!(@one $name [$($done)* $(#[$m])* #[serde(skip_serializing_if = "Option::is_none")] pub $f: Option<$t>,] $($rest)*);
    };
    (@one $name:ident [$($done:tt)*] $(#[$m:meta])* $f:ident : opt $t:ty, $($rest:tt)*) => {
        model!(@one $name [$($done)* $(#[$m])* #[serde(borrow, skip_serializing_if = "Option::is_none")] pub $f: Option<$t>,] $($rest)*);
    };
    (@one $name:ident [$($done:tt)*] $(#[$m:meta])* $f:ident : nums $t:ty, $($rest:tt)*) => {
        model!(@one $name [$($done)* $(#[$m])* #[serde(default, skip_serializing_if = "Vec::is_empty")] pub $f: Vec<$t>,] $($rest)*);
    };
    (@one $name:ident [$($done:tt)*] $(#[$m:meta])* $f:ident : vec $t:ty, $($rest:tt)*) => {
        model!(@one $name [$($done)* $(#[$m])* #[serde(borrow, default, skip_serializing_if = "Vec::is_empty")] pub $f: Vec<$t>,] $($rest)*);
    };
}
