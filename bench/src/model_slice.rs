// The same as `model.rs`, but with lists that are borrowed from the parser instead of `Vec`s.
macro_rules! model {
    ($(struct $name:ident { $($(#[$m:meta])* $f:ident : $kind:ident $t:ty,)* })*) => {$(
        model!(@one $name [] $($(#[$m])* $f : $kind $t,)*);
    )*};
    (@one $name:ident [$($done:tt)*]) => {
        #[derive(Clone, Copy, Debug, PartialEq, FromJson, ToJson)]
        pub struct $name<'a> { $($done)* #[serde(skip)] pub _p: std::marker::PhantomData<&'a ()> }
    };
    (@one $name:ident [$($done:tt)*] $(#[$m:meta])* $f:ident : req $t:ty, $($rest:tt)*) => {
        model!(@one $name [$($done)* $(#[$m])* pub $f: $t,] $($rest)*);
    };
    (@one $name:ident [$($done:tt)*] $(#[$m:meta])* $f:ident : num $t:ty, $($rest:tt)*) => {
        model!(@one $name [$($done)* $(#[$m])* #[serde(skip_serializing_if = "Option::is_none")] pub $f: Option<$t>,] $($rest)*);
    };
    (@one $name:ident [$($done:tt)*] $(#[$m:meta])* $f:ident : opt $t:ty, $($rest:tt)*) => {
        model!(@one $name [$($done)* $(#[$m])* #[serde(skip_serializing_if = "Option::is_none")] pub $f: Option<$t>,] $($rest)*);
    };
    (@one $name:ident [$($done:tt)*] $(#[$m:meta])* $f:ident : nums $t:ty, $($rest:tt)*) => {
        model!(@one $name [$($done)* $(#[$m])* #[serde(default, skip_serializing_if = "<[_]>::is_empty")] pub $f: &'a [$t],] $($rest)*);
    };
    (@one $name:ident [$($done:tt)*] $(#[$m:meta])* $f:ident : vec $t:ty, $($rest:tt)*) => {
        model!(@one $name [$($done)* $(#[$m])* #[serde(default, skip_serializing_if = "<[_]>::is_empty")] pub $f: &'a [$t],] $($rest)*);
    };
}
