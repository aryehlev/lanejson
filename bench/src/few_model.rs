// The fields that a bidder may actually use, 45 out of 248. Included by `few.rs` and
// `few_ref.rs`.

model! {
    struct BidRequest {
        id: req Str<'a>, imp: vec Imp<'a>, site: opt Site<'a>, app: opt App<'a>, device: opt Device<'a>, user: opt User<'a>,
        tmax: num u32, cur: vec Str<'a>, bcat: vec Str<'a>,
    }
    struct Imp {
        id: req Str<'a>, banner: opt Banner<'a>, video: opt Video<'a>, tagid: opt Str<'a>, bidfloor: num f64,
        bidfloorcur: opt Str<'a>, secure: num u8,
    }
    struct Format { w: num u32, h: num u32, }
    struct Banner { format: vec Format<'a>, w: num u32, h: num u32, }
    struct Video { mimes: vec Str<'a>, minduration: num u32, maxduration: num u32, w: num u32, h: num u32, }
    struct Site { id: opt Str<'a>, domain: opt Str<'a>, publisher: opt Publisher<'a>, }
    struct App { id: opt Str<'a>, bundle: opt Str<'a>, publisher: opt Publisher<'a>, }
    struct Publisher { id: opt Str<'a>, }
    struct Device {
        geo: opt Geo<'a>, ua: opt Str<'a>, ip: opt Str<'a>, devicetype: num u8, os: opt Str<'a>, osv: opt Str<'a>, ifa: opt Str<'a>,
    }
    struct Geo { country: opt Str<'a>, region: opt Str<'a>, city: opt Str<'a>, }
    struct User { id: opt Str<'a>, buyeruid: opt Str<'a>, }
}
