// The structs of an OpenRTB 2.6 bid request. Included by `rtb.rs` and `rtb_ref.rs`.

model! {
    struct BidRequest {
        id: req Str<'a>, imp: vec Imp<'a>, site: opt Site<'a>, app: opt App<'a>, device: opt Device<'a>, user: opt User<'a>,
        test: num u8, at: num u8, tmax: num u32, wseat: vec Str<'a>, bseat: vec Str<'a>, allimps: num u8, cur: vec Str<'a>,
        wlang: vec Str<'a>, bcat: vec Str<'a>, cattax: num u32, badv: vec Str<'a>, bapp: vec Str<'a>, source: opt Source<'a>,
        regs: opt Regs<'a>,
    }
    struct Imp {
        id: req Str<'a>, banner: opt Banner<'a>, video: opt Video<'a>, native: opt Native<'a>, pmp: opt Pmp<'a>,
        displaymanager: opt Str<'a>, displaymanagerver: opt Str<'a>, instl: num u8, tagid: opt Str<'a>, bidfloor: num f64,
        bidfloorcur: opt Str<'a>, clickbrowser: num u8, secure: num u8, iframebuster: vec Str<'a>, rwdd: num u8, ssai: num u8,
        exp: num u32,
    }
    struct Format { w: num u32, h: num u32, wratio: num u32, hratio: num u32, wmin: num u32, }
    struct Banner {
        format: vec Format<'a>, w: num u32, h: num u32, btype: nums u8, battr: nums u8, pos: num u8, mimes: vec Str<'a>,
        topframe: num u8, expdir: nums u8, api: nums u8, id: opt Str<'a>, vcm: num u8,
    }
    struct Video {
        mimes: vec Str<'a>, minduration: num u32, maxduration: num u32, startdelay: num i32, maxseq: num u32, poddur: num u32,
        protocols: nums u8, w: num u32, h: num u32, placement: num u8, plcmt: num u8, linearity: num u8, skip: num u8,
        skipmin: num u32, skipafter: num u32, sequence: num u32, battr: nums u8, maxextended: num i32, minbitrate: num u32,
        maxbitrate: num u32, boxingallowed: num u8, playbackmethod: nums u8, playbackend: num u8, delivery: nums u8,
        pos: num u8, api: nums u8, companiontype: nums u8,
    }
    struct Native { request: opt Str<'a>, ver: opt Str<'a>, api: nums u8, battr: nums u8, }
    struct Pmp { private_auction: num u8, deals: vec Deal<'a>, }
    struct Deal { id: req Str<'a>, bidfloor: num f64, bidfloorcur: opt Str<'a>, at: num u8, wseat: vec Str<'a>, wadomain: vec Str<'a>, }
    struct Site {
        id: opt Str<'a>, name: opt Str<'a>, domain: opt Str<'a>, cattax: num u32, cat: vec Str<'a>, sectioncat: vec Str<'a>,
        pagecat: vec Str<'a>, page: opt Str<'a>, #[serde(rename = "ref")] referrer: opt Str<'a>, search: opt Str<'a>,
        mobile: num u8, privacypolicy: num u8, publisher: opt Publisher<'a>, content: opt Content<'a>, keywords: opt Str<'a>,
    }
    struct App {
        id: opt Str<'a>, name: opt Str<'a>, bundle: opt Str<'a>, domain: opt Str<'a>, storeurl: opt Str<'a>, cattax: num u32,
        cat: vec Str<'a>, sectioncat: vec Str<'a>, pagecat: vec Str<'a>, ver: opt Str<'a>, privacypolicy: num u8, paid: num u8,
        publisher: opt Publisher<'a>, content: opt Content<'a>, keywords: opt Str<'a>,
    }
    struct Publisher { id: opt Str<'a>, name: opt Str<'a>, cattax: num u32, cat: vec Str<'a>, domain: opt Str<'a>, }
    struct Content {
        id: opt Str<'a>, episode: num u32, title: opt Str<'a>, series: opt Str<'a>, season: opt Str<'a>, artist: opt Str<'a>,
        genre: opt Str<'a>, album: opt Str<'a>, isrc: opt Str<'a>, producer: opt Producer<'a>, url: opt Str<'a>,
        cat: vec Str<'a>, prodq: num u8, context: num u8, contentrating: opt Str<'a>, userrating: opt Str<'a>,
        qagmediarating: num u8, keywords: opt Str<'a>, livestream: num u8, sourcerelationship: num u8, len: num u32,
        language: opt Str<'a>, embeddable: num u8, data: vec Data<'a>,
    }
    struct Producer { id: opt Str<'a>, name: opt Str<'a>, cat: vec Str<'a>, domain: opt Str<'a>, }
    struct Device {
        geo: opt Geo<'a>, dnt: num u8, lmt: num u8, ua: opt Str<'a>, sua: opt UserAgent<'a>, ip: opt Str<'a>, ipv6: opt Str<'a>,
        devicetype: num u8, make: opt Str<'a>, model: opt Str<'a>, os: opt Str<'a>, osv: opt Str<'a>, hwv: opt Str<'a>,
        h: num u32, w: num u32, ppi: num u32, pxratio: num f64, js: num u8, geofetch: num u8, flashver: opt Str<'a>,
        language: opt Str<'a>, langb: opt Str<'a>, carrier: opt Str<'a>, mccmnc: opt Str<'a>, connectiontype: num u8,
        ifa: opt Str<'a>, didsha1: opt Str<'a>, didmd5: opt Str<'a>, dpidsha1: opt Str<'a>, dpidmd5: opt Str<'a>,
        macsha1: opt Str<'a>, macmd5: opt Str<'a>,
    }
    struct UserAgent {
        browsers: vec BrandVersion<'a>, platform: opt BrandVersion<'a>, mobile: num u8, architecture: opt Str<'a>,
        bitness: opt Str<'a>, model: opt Str<'a>, source: num u8,
    }
    struct BrandVersion { brand: opt Str<'a>, version: vec Str<'a>, }
    struct Geo {
        lat: num f64, lon: num f64, #[serde(rename = "type")] kind: num u8, accuracy: num u32, lastfix: num u32,
        ipservice: num u8, country: opt Str<'a>, region: opt Str<'a>, regionfips104: opt Str<'a>, metro: opt Str<'a>,
        city: opt Str<'a>, zip: opt Str<'a>, utcoffset: num i32,
    }
    struct User {
        id: opt Str<'a>, buyeruid: opt Str<'a>, yob: num u32, gender: opt Str<'a>, keywords: opt Str<'a>, customdata: opt Str<'a>,
        geo: opt Geo<'a>, data: vec Data<'a>, consent: opt Str<'a>, eids: vec Eid<'a>,
    }
    struct Data { id: opt Str<'a>, name: opt Str<'a>, segment: vec Segment<'a>, }
    struct Segment { id: opt Str<'a>, name: opt Str<'a>, value: opt Str<'a>, }
    struct Eid { source: opt Str<'a>, uids: vec Uid<'a>, }
    struct Uid { id: opt Str<'a>, atype: num i32, }
    struct Source { fd: num u8, tid: opt Str<'a>, pchain: opt Str<'a>, schain: opt SupplyChain<'a>, }
    struct SupplyChain { complete: num u8, nodes: vec ChainNode<'a>, ver: opt Str<'a>, }
    struct ChainNode { asi: opt Str<'a>, sid: opt Str<'a>, rid: opt Str<'a>, name: opt Str<'a>, domain: opt Str<'a>, hp: num u8, }
    struct Regs { coppa: num u8, gdpr: num u8, us_privacy: opt Str<'a>, gpp: opt Str<'a>, gpp_sid: nums i32, }
}
