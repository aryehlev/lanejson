//! `#[derive(FromJson, ToJson)]`. Reads the same `#[serde(...)]` attributes as
//! serde so the two can sit side by side on one struct, and refuses to compile
//! on any attribute it doesn't implement rather than silently ignoring it.

use proc_macro::TokenStream;
use proc_macro2::{Literal, Span, TokenStream as Ts};
use quote::quote;
use syn::{parse_macro_input, punctuated::Punctuated, spanned::Spanned, *};

#[proc_macro_derive(FromJson, attributes(serde))]
pub fn from_json(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand_de(&input).unwrap_or_else(|e| e.to_compile_error()).into()
}

#[proc_macro_derive(ToJson, attributes(serde))]
pub fn to_json(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand_ser(&input).unwrap_or_else(|e| e.to_compile_error()).into()
}

#[derive(Default, Clone, Copy)]
struct Case {
    ser: Option<Rule>,
    de: Option<Rule>,
}
#[derive(Clone, Copy)]
enum Rule {
    Lower,
    Upper,
    Pascal,
    Camel,
    Snake,
    ScreamingSnake,
    Kebab,
    ScreamingKebab,
}
impl Rule {
    fn parse(s: &LitStr) -> Result<Rule> {
        Ok(match s.value().as_str() {
            "lowercase" => Rule::Lower,
            "UPPERCASE" => Rule::Upper,
            "PascalCase" => Rule::Pascal,
            "camelCase" => Rule::Camel,
            "snake_case" => Rule::Snake,
            "SCREAMING_SNAKE_CASE" => Rule::ScreamingSnake,
            "kebab-case" => Rule::Kebab,
            "SCREAMING-KEBAB-CASE" => Rule::ScreamingKebab,
            _ => return Err(Error::new(s.span(), "unknown rename_all rule")),
        })
    }
    /// Same results as serde for struct fields (`variant == false`) and enum variants.
    fn apply(self, name: &str, variant: bool) -> String {
        let snake = if variant {
            let mut s = String::new();
            for (i, c) in name.char_indices() {
                if i > 0 && c.is_uppercase() {
                    s.push('_');
                }
                s.push(c.to_ascii_lowercase());
            }
            s
        } else {
            name.to_string()
        };
        let pascal = || -> String {
            if variant {
                return name.to_string();
            }
            let mut up = true;
            let mut s = String::new();
            for c in name.chars() {
                if c == '_' {
                    up = true;
                } else if up {
                    s.push(c.to_ascii_uppercase());
                    up = false;
                } else {
                    s.push(c);
                }
            }
            s
        };
        match self {
            Rule::Lower => {
                if variant {
                    name.to_ascii_lowercase()
                } else {
                    name.to_string()
                }
            }
            Rule::Upper => name.to_ascii_uppercase(),
            Rule::Pascal => pascal(),
            Rule::Camel => {
                let p = pascal();
                let n = p.chars().next().map_or(0, char::len_utf8);
                p[..n].to_ascii_lowercase() + &p[n..]
            }
            Rule::Snake => snake,
            Rule::ScreamingSnake => snake.to_ascii_uppercase(),
            Rule::Kebab => snake.replace('_', "-"),
            Rule::ScreamingKebab => snake.to_ascii_uppercase().replace('_', "-"),
        }
    }
}

#[derive(Default)]
struct Container {
    case: Case,
    deny_unknown: bool,
    transparent: bool,
}

impl Container {
    fn reject_transparent(&self, name: &Ident) -> Result<()> {
        if self.transparent {
            return Err(Error::new(name.span(), "lanejson supports #[serde(transparent)] on tuple structs only"));
        }
        Ok(())
    }
}

enum Dflt {
    No,
    Std,
    Path(ExprPath),
}

struct Attr {
    ser_name: Option<String>,
    de_name: Option<String>,
    aliases: Vec<String>,
    default: Dflt,
    skip_ser: bool,
    skip_de: bool,
    skip_ser_if: Option<ExprPath>,
}

fn metas(attrs: &[Attribute]) -> Result<Vec<Meta>> {
    let mut v = vec![];
    for a in attrs.iter().filter(|a| a.path().is_ident("serde")) {
        v.extend(a.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)?);
    }
    Ok(v)
}
fn lit_str(e: &Expr) -> Result<LitStr> {
    match e {
        Expr::Lit(ExprLit { lit: Lit::Str(s), .. }) => Ok(s.clone()),
        _ => Err(Error::new(e.span(), "expected a string literal")),
    }
}
/// `name = "x"` or `name(serialize = "x", deserialize = "y")`
fn ser_de(m: &Meta) -> Result<(Option<LitStr>, Option<LitStr>)> {
    match m {
        Meta::NameValue(nv) => {
            let s = lit_str(&nv.value)?;
            Ok((Some(s.clone()), Some(s)))
        }
        Meta::List(l) => {
            let (mut s, mut d) = (None, None);
            for nv in l.parse_args_with(Punctuated::<MetaNameValue, Token![,]>::parse_terminated)? {
                if nv.path.is_ident("serialize") {
                    s = Some(lit_str(&nv.value)?);
                } else if nv.path.is_ident("deserialize") {
                    d = Some(lit_str(&nv.value)?);
                } else {
                    return Err(Error::new(nv.span(), "expected serialize or deserialize"));
                }
            }
            Ok((s, d))
        }
        _ => Err(Error::new(m.span(), "expected a value")),
    }
}
fn unsupported(m: &Meta) -> Error {
    let name = m.path().get_ident().map(|i| i.to_string()).unwrap_or_default();
    Error::new(m.span(), format!("lanejson doesn't support #[serde({name})]"))
}

fn container(attrs: &[Attribute]) -> Result<Container> {
    let mut c = Container::default();
    for m in metas(attrs)? {
        let p = m.path();
        if p.is_ident("rename_all") {
            let (s, d) = ser_de(&m)?;
            c.case.ser = s.as_ref().map(Rule::parse).transpose()?;
            c.case.de = d.as_ref().map(Rule::parse).transpose()?;
        } else if p.is_ident("deny_unknown_fields") {
            c.deny_unknown = true;
        } else if p.is_ident("transparent") {
            c.transparent = true;
        } else if p.is_ident("rename") || p.is_ident("expecting") {
            // Only affects error messages in self-describing formats.
        } else {
            return Err(unsupported(&m));
        }
    }
    Ok(c)
}

fn field_attr(attrs: &[Attribute]) -> Result<Attr> {
    let mut f =
        Attr { ser_name: None, de_name: None, aliases: vec![], default: Dflt::No, skip_ser: false, skip_de: false, skip_ser_if: None };
    for m in metas(attrs)? {
        let p = m.path();
        if p.is_ident("rename") {
            let (s, d) = ser_de(&m)?;
            f.ser_name = s.map(|s| s.value());
            f.de_name = d.map(|s| s.value());
        } else if p.is_ident("alias") {
            f.aliases.push(lit_str(&m.require_name_value()?.value)?.value());
        } else if p.is_ident("default") {
            f.default = match &m {
                Meta::Path(_) => Dflt::Std,
                Meta::NameValue(nv) => Dflt::Path(lit_str(&nv.value)?.parse()?),
                _ => return Err(unsupported(&m)),
            };
        } else if p.is_ident("skip") {
            f.skip_ser = true;
            f.skip_de = true;
        } else if p.is_ident("skip_serializing") {
            f.skip_ser = true;
        } else if p.is_ident("skip_deserializing") {
            f.skip_de = true;
        } else if p.is_ident("skip_serializing_if") {
            f.skip_ser_if = Some(lit_str(&m.require_name_value()?.value)?.parse()?);
        } else if p.is_ident("borrow") {
            // Borrowing is always on.
        } else {
            return Err(unsupported(&m));
        }
    }
    Ok(f)
}

struct Field_<'a> {
    member: Member,
    ty: &'a Type,
    attr: Attr,
    ser_name: String,
    de_names: Vec<String>,
}

fn unraw(i: &Ident) -> String {
    let s = i.to_string();
    s.strip_prefix("r#").map(str::to_string).unwrap_or(s)
}

fn fields<'a>(fs: &'a Fields, case: Case) -> Result<Vec<Field_<'a>>> {
    let mut v = vec![];
    for (i, f) in fs.iter().enumerate() {
        let attr = field_attr(&f.attrs)?;
        let (member, name) = match &f.ident {
            Some(id) => (Member::Named(id.clone()), unraw(id)),
            None => (Member::Unnamed(Index::from(i)), i.to_string()),
        };
        let pick = |own: &Option<String>, r: Option<Rule>| match (own, r) {
            (Some(n), _) => n.clone(),
            (None, Some(r)) => r.apply(&name, false),
            _ => name.clone(),
        };
        let ser_name = pick(&attr.ser_name, case.ser);
        let mut de_names = vec![pick(&attr.de_name, case.de)];
        de_names.extend(attr.aliases.iter().cloned());
        v.push(Field_ { member, ty: &f.ty, attr, ser_name, de_names });
    }
    Ok(v)
}

/// Types whose `Default` is the same as their `FromJson::empty()`.
fn trivially_default(ty: &Type) -> bool {
    match ty {
        Type::Path(p) => p.path.segments.last().is_some_and(|s| {
            matches!(
                s.ident.to_string().as_str(),
                "Option"
                    | "Vec"
                    | "String"
                    | "bool"
                    | "u8"
                    | "u16"
                    | "u32"
                    | "u64"
                    | "usize"
                    | "i8"
                    | "i16"
                    | "i32"
                    | "i64"
                    | "isize"
                    | "f32"
                    | "f64"
                    | "Cow"
                    | "BTreeMap"
                    | "HashMap"
            )
        }),
        Type::Reference(_) => true,
        Type::Tuple(t) => t.elems.is_empty(),
        _ => false,
    }
}

fn de_generics(g: &Generics) -> (Ts, Ts, Ts) {
    let mut g2 = g.clone();
    let mut de = LifetimeParam::new(Lifetime::new("'de", Span::call_site()));
    let names: Vec<Lifetime> = g.lifetimes().map(|l| l.lifetime.clone()).collect();
    de.bounds.extend(names);
    for p in g2.type_params_mut() {
        p.bounds.push(parse_quote!(::lanejson::FromJson<'de>));
    }
    g2.params.insert(0, GenericParam::Lifetime(de));
    let (ig, _, wh) = g2.split_for_impl();
    let (_, tg, _) = g.split_for_impl();
    (quote!(#ig), quote!(#tg), quote!(#wh))
}

fn unit_variants(input: &DeriveInput, e: &DataEnum) -> Result<Vec<(Ident, String, Vec<String>)>> {
    let c = container(&input.attrs)?;
    let mut v = vec![];
    for var in &e.variants {
        if !matches!(var.fields, Fields::Unit) {
            return Err(Error::new(var.span(), "lanejson only supports enums whose variants carry no data"));
        }
        let a = field_attr(&var.attrs)?;
        let name = unraw(&var.ident);
        let pick = |own: &Option<String>, r: Option<Rule>| match (own, r) {
            (Some(n), _) => n.clone(),
            (None, Some(r)) => r.apply(&name, true),
            _ => name.clone(),
        };
        let mut de = vec![pick(&a.de_name, c.case.de)];
        de.extend(a.aliases.iter().cloned());
        v.push((var.ident.clone(), pick(&a.ser_name, c.case.ser), de));
    }
    if v.is_empty() {
        return Err(Error::new(input.ident.span(), "enum has no variants"));
    }
    Ok(v)
}

fn expand_de(input: &DeriveInput) -> Result<Ts> {
    let name = &input.ident;
    let (ig, tg, wh) = de_generics(&input.generics);
    let data = match &input.data {
        Data::Struct(s) => s,
        Data::Enum(e) => {
            let vs = unit_variants(input, e)?;
            let first = &vs[0].0;
            let arms = vs.iter().map(|(v, _, names)| quote!(#(#names)|* => #name::#v,));
            return Ok(quote! {
                #[automatically_derived]
                unsafe impl #ig ::lanejson::FromJson<'de> for #name #tg #wh {
                    const SCALAR: bool = true;
                    #[inline(always)]
                    fn empty() -> Self { #name::#first }
                    #[inline(always)]
                    fn scalar(t: &mut ::lanejson::de::Token<'_, 'de>) -> ::core::option::Option<Self> {
                        ::core::option::Option::Some(match &*t.text()? { #(#arms)* _ => return ::core::option::Option::None })
                    }
                }
            });
        }
        Data::Union(_) => return Err(Error::new(name.span(), "unions aren't supported")),
    };
    let c = container(&input.attrs)?;
    let fs = fields(&data.fields, c.case)?;

    if let Fields::Unnamed(u) = &data.fields {
        if u.unnamed.len() != 1 {
            return Err(Error::new(name.span(), "tuple structs must have exactly one field"));
        }
        let ty = fs[0].ty;
        // Like serde: only then may a missing field become `None`.
        let transparent = c.transparent;
        return Ok(quote! {
            #[automatically_derived]
            unsafe impl #ig ::lanejson::FromJson<'de> for #name #tg #wh {
                const SCALAR: bool = <#ty as ::lanejson::FromJson<'de>>::SCALAR;
                const OPTIONAL: bool = #transparent && <#ty as ::lanejson::FromJson<'de>>::OPTIONAL;
                const NULLABLE: bool = <#ty as ::lanejson::FromJson<'de>>::NULLABLE;
                const LIST: bool = <#ty as ::lanejson::FromJson<'de>>::LIST;
                const OWNS: bool = <#ty as ::lanejson::FromJson<'de>>::OWNS;
                const UINT: ::core::option::Option<u64> = <#ty as ::lanejson::FromJson<'de>>::UINT;
                #[inline(always)]
                fn from_uint(v: u64) -> Self { #name(<#ty as ::lanejson::FromJson<'de>>::from_uint(v)) }
                const FLOAT: bool = <#ty as ::lanejson::FromJson<'de>>::FLOAT;
                #[inline(always)]
                fn from_float(v: f64) -> Self { #name(<#ty as ::lanejson::FromJson<'de>>::from_float(v)) }
                const BORROWS: bool = <#ty as ::lanejson::FromJson<'de>>::BORROWS;
                #[inline(always)]
                unsafe fn borrowed(p: *const u8, n: usize) -> Self { #name(<#ty as ::lanejson::FromJson<'de>>::borrowed(p, n)) }
                #[inline(always)]
                fn empty() -> Self { #name(<#ty as ::lanejson::FromJson<'de>>::empty()) }
                fn build(b: &mut ::lanejson::de::Builder<'_>) { <#ty as ::lanejson::FromJson<'de>>::build(b) }
                #[inline(always)]
                fn scalar(t: &mut ::lanejson::de::Token<'_, 'de>) -> ::core::option::Option<Self> {
                    <#ty as ::lanejson::FromJson<'de>>::scalar(t).map(#name)
                }
                #[inline(always)]
                unsafe fn walk(cx: &::lanejson::de::Cx<'de>, kp: *const u32, dst: *mut Self, info: &::lanejson::de::Info) -> *const u32 {
                    <#ty as ::lanejson::FromJson<'de>>::walk(cx, kp, ::core::ptr::addr_of_mut!((*dst).0), info)
                }
            }
        });
    }

    c.reject_transparent(name)?;
    let live: Vec<&Field_> = fs.iter().filter(|f| !f.attr.skip_de).collect();
    let mut names = std::collections::HashSet::new();
    for f in &live {
        for n in &f.de_names {
            if !names.insert(n.clone()) {
                return Err(Error::new(f.member.span(), format!("duplicate JSON key {n:?}")));
            }
        }
    }
    if names.len() > 250 {
        return Err(Error::new(name.span(), "at most 250 fields are supported, aliases included"));
    }

    let empties = fs.iter().map(|f| {
        let (m, ty) = (&f.member, f.ty);
        if f.attr.skip_de {
            quote!(#m: ::core::default::Default::default())
        } else {
            quote!(#m: <#ty as ::lanejson::FromJson<'de>>::empty())
        }
    });
    let owns = fs.iter().map(|f| {
        let ty = f.ty;
        if f.attr.skip_de {
            quote!(::core::mem::needs_drop::<#ty>())
        } else {
            quote!(<#ty as ::lanejson::FromJson<'de>>::OWNS)
        }
    });
    let decls = live.iter().map(|f| {
        let (m, ty) = (&f.member, f.ty);
        let ks = &f.de_names;
        let has_default = !matches!(f.attr.default, Dflt::No);
        quote! {
            o.field::<#ty>(&[#(#ks),*], ::core::mem::offset_of!(Self, #m), !(#has_default || <#ty as ::lanejson::FromJson<'de>>::OPTIONAL));
        }
    });
    let defaults: Vec<Ts> = live
        .iter()
        .enumerate()
        .filter_map(|(i, f)| {
            let m = &f.member;
            let v = match &f.attr.default {
                Dflt::No => return None,
                Dflt::Std if trivially_default(f.ty) => return None,
                Dflt::Std => quote!(::core::default::Default::default()),
                Dflt::Path(p) => quote!(#p()),
            };
            Some(quote!(if !cx.saw(#i) { (*dst).#m = #v; }))
        })
        .collect();
    let deny = c.deny_unknown;
    let report = !defaults.is_empty();
    let count = live.len();
    let object = defaults.is_empty();
    let walk = if defaults.is_empty() {
        quote!(::lanejson::de::walk_object(cx, kp, dst as *mut u8, info))
    } else {
        quote! {{
            let kp = ::lanejson::de::walk_object(cx, kp, dst as *mut u8, info);
            if !kp.is_null() { #(#defaults)* }
            kp
        }}
    };

    Ok(quote! {
        #[automatically_derived]
        unsafe impl #ig ::lanejson::FromJson<'de> for #name #tg #wh {
            const SCALAR: bool = false;
            const OBJECT: bool = #object;
            const OWNS: bool = false #(|| #owns)*;
            #[inline(always)]
            fn empty() -> Self { #name { #(#empties),* } }
            fn build(b: &mut ::lanejson::de::Builder<'_>) {
                b.object(#count, #deny, #report, |o| unsafe { #(#decls)* });
            }
            #[inline]
            unsafe fn walk(cx: &::lanejson::de::Cx<'de>, kp: *const u32, dst: *mut Self, info: &::lanejson::de::Info) -> *const u32 {
                #walk
            }
        }
    })
}

fn json_key(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn expand_ser(input: &DeriveInput) -> Result<Ts> {
    let name = &input.ident;
    let mut g = input.generics.clone();
    for p in g.type_params_mut() {
        p.bounds.push(parse_quote!(::lanejson::ToJson));
    }
    let (ig, _, wh) = g.split_for_impl();
    let (_, tg, _) = input.generics.split_for_impl();
    let data = match &input.data {
        Data::Struct(s) => s,
        Data::Enum(e) => {
            let vs = unit_variants(input, e)?;
            let arms = vs.iter().map(|(v, s, _)| {
                let lit = json_key(s);
                quote!(#name::#v => #lit,)
            });
            return Ok(quote! {
                #[automatically_derived]
                unsafe impl #ig ::lanejson::ToJson for #name #tg #wh {
                    #[inline]
                    unsafe fn write(&self, w: &mut ::lanejson::ser::Writer, p: *mut u8) -> *mut u8 {
                        ::lanejson::ser::put_raw(w, p, match self { #(#arms)* })
                    }
                }
            });
        }
        Data::Union(_) => return Err(Error::new(name.span(), "unions aren't supported")),
    };
    let c = container(&input.attrs)?;
    let fs = fields(&data.fields, c.case)?;
    if let Fields::Unnamed(u) = &data.fields {
        if u.unnamed.len() != 1 {
            return Err(Error::new(name.span(), "tuple structs must have exactly one field"));
        }
        let inner = &u.unnamed[0].ty;
        return Ok(quote! {
            #[automatically_derived]
            unsafe impl #ig ::lanejson::ToJson for #name #tg #wh {
                const MOST: usize = <#inner as ::lanejson::ToJson>::MOST;
                #[inline(always)]
                unsafe fn write(&self, w: &mut ::lanejson::ser::Writer, p: *mut u8) -> *mut u8 { ::lanejson::ToJson::write(&self.0, w, p) }
                #[inline(always)]
                unsafe fn put(&self, p: *mut u8) -> *mut u8 { ::lanejson::ToJson::put(&self.0, p) }
            }
        });
    }
    c.reject_transparent(name)?;
    let live: Vec<&Field_> = fs.iter().filter(|f| !f.attr.skip_ser).collect();
    let always = |f: &&Field_| f.attr.skip_ser_if.is_none();
    // If the first field is always written the opening bracket can come with its key.
    // Otherwise it replaces the comma of whichever is first.
    let opened = live.first().is_some_and(always);
    let (begin, end) = if opened {
        (quote!(), quote!(w.end(p, b'}')))
    } else if live.iter().any(always) {
        (quote!(let start = w.mark(p);), quote!(*w.at(start) = b'{'; w.end(p, b'}')))
    } else {
        (quote!(let start = w.mark(p);), quote!(let s = w.at(start); w.close(s, p, b'{', b'}')))
    };
    let writes = live
        .iter()
        .enumerate()
        .map(|(i, f)| -> Result<Ts> {
            let m = &f.member;
            let text = format!("{}{}:", if i == 0 && opened { '{' } else { ',' }, json_key(&f.ser_name));
            if text.len() > 120 {
                return Err(Error::new(m.span(), "keys longer than 116 bytes aren't supported"));
            }
            let lit = Literal::byte_string(text.as_bytes());
            let key = quote! {
                const K: &[u8] = #lit;
                const P: [u8; ::lanejson::ser::KEY] = ::lanejson::ser::pad_key(K);
                p = ::lanejson::ser::put_key(p, &P, K);
            };
            let t = f.ty;
            let n = text.len();
            // `left` is how many bytes there is room for in any case. All of this is known when it is compiled.
            let before = quote! {
                let most = <#t as ::lanejson::ToJson>::MOST;
                if left < ::lanejson::ser::need(#n, most) {
                    p = w.room(p, ::lanejson::ser::SLACK);
                    left = ::lanejson::ser::SLACK;
                }
            };
            let sometimes = quote!(if most != 0 { left -= #n + most; });
            Ok(match &f.attr.skip_ser_if {
                Some(c) if quote!(#c).to_string().replace(' ', "").ends_with("Option::is_none") => quote! {{
                    #before
                    if let ::core::option::Option::Some(v) = &self.#m {
                        #key
                        p = ::lanejson::ser::put_value(v, w, p);
                    }
                    #sometimes
                }},
                Some(c) => quote! {{
                    #before
                    if !#c(&self.#m) {
                        #key
                        p = ::lanejson::ser::put_value(&self.#m, w, p);
                    }
                    #sometimes
                }},
                None => quote! {{
                    #before
                    #key
                    p = ::lanejson::ser::put_value(&self.#m, w, p);
                    left = if most != 0 { left - #n - most } else { ::lanejson::ser::SLACK };
                }},
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(quote! {
        #[automatically_derived]
        unsafe impl #ig ::lanejson::ToJson for #name #tg #wh {
            #[allow(unused_assignments, unused_mut, unused_variables)]
            unsafe fn write(&self, w: &mut ::lanejson::ser::Writer, mut p: *mut u8) -> *mut u8 {
                let mut left = ::lanejson::ser::ENOUGH;
                #begin
                #(#writes)*
                #end
            }
        }
    })
}
