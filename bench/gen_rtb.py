#!/usr/bin/env python3
"""Deterministic OpenRTB 2.6-style traffic generator.

Models N exchanges ("dialects"). Each dialect has its own key order for every
object type, its own set of always/sometimes/never-present optional fields and
its own unknown vendor extensions. Values are random per request.
"""
import json, random, sys, uuid

R = random.Random(20261222)

UAS = [
 "Mozilla/5.0 (Linux; Android {a}; {m}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{c}.0.{b}.{p} Mobile Safari/537.36",
 "Mozilla/5.0 (iPhone; CPU iPhone OS {i}_{j} like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148",
 "Mozilla/5.0 (iPhone; CPU iPhone OS {i}_{j} like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/{i}.{j} Mobile/15E148 Safari/604.1",
 "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{c}.0.{b}.{p} Safari/537.36",
 "Mozilla/5.0 (Linux; Android {a}; {m} Build/TP1A.{b}.{p}; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/{c}.0.{b}.{p} Mobile Safari/537.36",
 "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/{i}.{j} Safari/605.1.15",
]
MODELS = ["SM-G991B","SM-A536E","Pixel 8 Pro","Redmi Note 12","CPH2387","moto g54 5G","iPhone15,3","iPhone14,7","SM-S918U","V2206","M2101K6G","RMX3085"]
MAKES = ["Samsung","Google","Xiaomi","OPPO","Motorola","Apple","vivo","realme","HUAWEI","OnePlus"]
CARR = ["Verizon","T-Mobile","AT&T","Vodafone","Orange","Jio","Partner","Cellcom","Telefónica","中国移动","MTN","Claro"]
CITIES = ["New York","São Paulo","München","Tel Aviv","Mumbai","東京","London","Paris","Kraków","Warsaw","Lagos","Dallas","Toronto","Sydney","Jakarta","Zürich"]
WORDS = "news sport weather finance recipes travel puzzle racing merge idle farm live scores video stream photo editor chat music radio daily crypto deals fashion health kids quiz trivia words match blast saga heroes clash arena tycoon simulator".split()
TLD = ["com","net","io","co.uk","de","fr","in","com.br","org","tv","app"]
CUR = ["USD","EUR","GBP","USD","USD","USD"]
CTRY = ["USA","GBR","DEU","FRA","IND","BRA","ISR","JPN","POL","CAN","AUS","IDN"]

def hexs(n): return "%0*x" % (n, R.getrandbits(4*n))
def b64(n): return "".join(R.choices("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_", k=n))
def uid(): return str(uuid.UUID(int=R.getrandbits(128)))
def iab(): return "IAB%d%s" % (R.randint(1,26), "" if R.random()<.3 else "-%d" % R.randint(1,20))
def dom(): return "%s%s.%s" % (R.choice(WORDS), R.choice(WORDS), R.choice(TLD))
def ua(): return R.choice(UAS).format(a=R.randint(9,15), m=R.choice(MODELS), c=R.randint(110,142), b=R.randint(1000,7999), p=R.randint(10,220), i=R.randint(15,18), j=R.randint(0,7))
def url(): return "https://%s%s/%s/%s-%s-%d%s" % (R.choice(["","www.","m."]), dom(), R.choice(WORDS), R.choice(WORDS), R.choice(WORDS), R.randint(1000,9999999), "" if R.random()<.5 else "?utm_source=%s&utm_medium=%s&cid=%s" % (R.choice(WORDS), R.choice(WORDS), hexs(12)))
def price(): return R.choice([round(R.uniform(.01,5),2), round(R.uniform(.01,12),4), round(R.uniform(.001,2),3), round(R.uniform(0.05,3),6)])
def ip(): return "%d.%d.%d.%d" % (R.randint(1,223),R.randint(0,255),R.randint(0,255),R.randint(1,254))
def ip6(): return ":".join("%x" % R.getrandbits(16) for _ in range(8))
def ints(lo,hi,a,b): return lambda: sorted(R.sample(range(lo,hi+1), R.randint(a,b)))
def I(lo,hi): return lambda: R.randint(lo,hi)
def many(f,a,b): return lambda: [f() for _ in range(R.randint(a,b))]
def kw(): return ",".join(R.sample(WORDS, R.randint(2,7)))
def native_req():
    a=[{"id":1,"required":1,"title":{"len":R.choice([25,50,90])}},{"id":2,"required":1,"img":{"type":3,"wmin":R.choice([300,600,1200]),"hmin":R.choice([250,314,627])}},{"id":3,"required":0,"data":{"type":R.choice([1,2,12]),"len":R.choice([25,90])}}]
    return json.dumps({"ver":"1.2","context":R.randint(1,3),"plcmttype":R.randint(1,4),"plcmtcnt":1,"assets":a[:R.randint(2,3)],"eventtrackers":[{"event":1,"methods":[1,2]}]}, separators=(",",":"))

SIZES=[(320,50),(300,250),(728,90),(320,480),(160,600),(970,250),(336,280),(300,600),(480,320),(768,1024)]

# name -> [(field, generator | object-name | [object-name, lo, hi], required)]
S = {}
S["Format"]=[("w",lambda:R.choice(SIZES)[0],1),("h",lambda:R.choice(SIZES)[1],1),("wratio",I(1,16),0),("hratio",I(1,9),0),("wmin",I(100,300),0)]
S["Banner"]=[("format",["Format",1,4],0),("w",lambda:R.choice(SIZES)[0],1),("h",lambda:R.choice(SIZES)[1],1),("btype",ints(1,4,1,3),0),("battr",ints(1,17,1,8),0),("pos",I(0,7),0),("mimes",lambda:R.sample(["image/jpeg","image/png","image/gif","text/javascript","text/html"],R.randint(1,4)),0),("topframe",I(0,1),0),("expdir",ints(1,5,1,4),0),("api",ints(1,7,1,4),0),("id",lambda:str(R.randint(1,9)),0),("vcm",I(0,1),0)]
S["Video"]=[("mimes",lambda:R.sample(["video/mp4","video/webm","video/3gpp","application/javascript","video/x-flv"],R.randint(1,4)),1),("minduration",I(0,6),0),("maxduration",I(15,120),1),("startdelay",I(-2,30),0),("maxseq",I(1,6),0),("poddur",I(30,180),0),("protocols",ints(1,14,2,8),1),("w",lambda:R.choice(SIZES)[0],1),("h",lambda:R.choice(SIZES)[1],1),("placement",I(1,5),0),("plcmt",I(1,4),0),("linearity",I(1,2),0),("skip",I(0,1),0),("skipmin",I(0,15),0),("skipafter",I(5,15),0),("sequence",I(1,3),0),("battr",ints(1,17,1,8),0),("maxextended",I(-1,30),0),("minbitrate",I(100,300),0),("maxbitrate",I(1500,8000),0),("boxingallowed",I(0,1),0),("playbackmethod",ints(1,6,1,3),0),("playbackend",I(1,3),0),("delivery",ints(1,3,1,2),0),("pos",I(0,7),0),("api",ints(1,7,1,4),0),("companiontype",ints(1,3,1,3),0)]
S["Native"]=[("request",native_req,1),("ver",lambda:R.choice(["1.1","1.2"]),1),("api",ints(1,7,1,3),0),("battr",ints(1,17,1,5),0)]
S["Deal"]=[("id",lambda:"deal-%s"%hexs(10),1),("bidfloor",price,1),("bidfloorcur",lambda:R.choice(CUR),0),("at",I(1,3),0),("wseat",many(lambda:str(R.randint(100,9999)),1,3),0),("wadomain",many(dom,1,3),0)]
S["Pmp"]=[("private_auction",I(0,1),1),("deals",["Deal",1,3],1)]
S["Imp"]=[("id",lambda:str(R.randint(1,5)),1),("banner","Banner",0),("video","Video",0),("native","Native",0),("pmp","Pmp",0),("displaymanager",lambda:R.choice(["GoogleAdManager","MoPub","AppLovin","ironSource","Prebid.js"]),0),("displaymanagerver",lambda:"%d.%d.%d"%(R.randint(1,22),R.randint(0,9),R.randint(0,30)),0),("instl",I(0,1),0),("tagid",lambda:R.choice([hexs(16),str(R.randint(10**5,10**8)),"/%d/%s_%s"%(R.randint(10**6,10**8),R.choice(WORDS),R.choice(WORDS))]),1),("bidfloor",price,1),("bidfloorcur",lambda:R.choice(CUR),0),("clickbrowser",I(0,1),0),("secure",I(0,1),1),("iframebuster",many(lambda:R.choice(WORDS),1,2),0),("rwdd",I(0,1),0),("ssai",I(0,3),0),("exp",I(60,3600),0)]
S["Producer"]=[("id",lambda:hexs(8),0),("name",lambda:R.choice(WORDS).title()+" Studios",1),("cat",many(iab,1,2),0),("domain",dom,0)]
S["Segment"]=[("id",lambda:str(R.randint(1,99999)),1),("name",lambda:R.choice(WORDS),0),("value",lambda:hexs(6),0)]
S["Data"]=[("id",lambda:hexs(6),0),("name",dom,1),("segment",["Segment",1,6],1)]
S["Content"]=[("id",lambda:hexs(12),0),("episode",I(1,24),0),("title",lambda:" ".join(R.sample(WORDS,3)).title(),0),("series",lambda:R.choice(WORDS).title(),0),("season",lambda:"S%d"%R.randint(1,9),0),("genre",lambda:R.choice(WORDS),0),("producer","Producer",0),("url",url,0),("cat",many(iab,1,3),0),("prodq",I(1,3),0),("context",I(1,7),0),("contentrating",lambda:R.choice(["PG","TV-14","G","R"]),0),("keywords",kw,0),("livestream",I(0,1),0),("len",I(30,7200),0),("language",lambda:R.choice(["en","de","fr","he","pt"]),0),("embeddable",I(0,1),0)]
S["Publisher"]=[("id",lambda:R.choice([hexs(12),str(R.randint(1000,999999))]),1),("name",lambda:R.choice(WORDS).title()+" Media",0),("cat",many(iab,1,3),0),("domain",dom,0)]
S["Site"]=[("id",lambda:str(R.randint(10**4,10**8)),1),("name",lambda:R.choice(WORDS).title()+R.choice(WORDS).title(),0),("domain",dom,1),("cat",many(iab,1,4),0),("sectioncat",many(iab,1,3),0),("pagecat",many(iab,1,3),0),("page",url,1),("ref",url,0),("search",lambda:R.choice(WORDS),0),("mobile",I(0,1),0),("privacypolicy",I(0,1),0),("publisher","Publisher",1),("content","Content",0),("keywords",kw,0)]
S["App"]=[("id",lambda:R.choice([uid(),str(R.randint(10**5,10**9))]),1),("name",lambda:R.choice(WORDS).title()+" "+R.choice(WORDS).title(),1),("bundle",lambda:R.choice(["com.%s.%s"%(R.choice(WORDS),R.choice(WORDS)),str(R.randint(3*10**8,17*10**8))]),1),("domain",dom,0),("storeurl",lambda:"https://play.google.com/store/apps/details?id=com.%s.%s"%(R.choice(WORDS),R.choice(WORDS)),0),("cat",many(iab,1,4),0),("sectioncat",many(iab,1,3),0),("pagecat",many(iab,1,3),0),("ver",lambda:"%d.%d.%d"%(R.randint(1,12),R.randint(0,20),R.randint(0,99)),0),("privacypolicy",I(0,1),0),("paid",I(0,1),0),("publisher","Publisher",1),("content","Content",0),("keywords",kw,0)]
S["Geo"]=[("lat",lambda:round(R.uniform(-55,65),R.choice([2,4,5,6])),0),("lon",lambda:round(R.uniform(-170,170),R.choice([2,4,5,6])),0),("type",I(1,3),0),("accuracy",I(5,5000),0),("lastfix",I(1,3000),0),("ipservice",I(1,4),0),("country",lambda:R.choice(CTRY),1),("region",lambda:R.choice(["NY","CA","TX","BE","MH","SP","TA"]),0),("metro",lambda:str(R.randint(500,881)),0),("city",lambda:R.choice(CITIES),0),("zip",lambda:"%05d"%R.randint(501,99950),0),("utcoffset",lambda:R.choice([-480,-300,-180,0,60,120,330,540]),0)]
S["Brand"]=[("brand",lambda:R.choice(["Chromium","Google Chrome","Not_A Brand","Safari"]),1),("version",many(lambda:str(R.randint(1,140)),1,4),1)]
S["Sua"]=[("browsers",["Brand",1,3],0),("platform","Brand",0),("mobile",I(0,1),0),("architecture",lambda:R.choice(["x86","arm"]),0),("bitness",lambda:R.choice(["64","32"]),0),("model",lambda:R.choice(MODELS),0),("source",I(0,3),0)]
S["Device"]=[("geo","Geo",1),("dnt",I(0,1),0),("lmt",I(0,1),1),("ua",ua,1),("sua","Sua",0),("ip",ip,1),("ipv6",ip6,0),("devicetype",I(1,7),1),("make",lambda:R.choice(MAKES),0),("model",lambda:R.choice(MODELS),0),("os",lambda:R.choice(["Android","iOS","Windows","macOS"]),1),("osv",lambda:"%d.%d"%(R.randint(9,18),R.randint(0,7)),0),("hwv",lambda:R.choice(["15 Pro","5S","G991"]),0),("h",I(568,3200),0),("w",I(320,1440),0),("ppi",I(160,640),0),("pxratio",lambda:R.choice([1,1.5,2,2.625,3,3.5]),0),("js",I(0,1),0),("geofetch",I(0,1),0),("language",lambda:R.choice(["en","de","fr","he","pt","ja"]),0),("carrier",lambda:R.choice(CARR),0),("mccmnc",lambda:"%d-%03d"%(R.randint(202,748),R.randint(1,260)),0),("connectiontype",I(0,7),1),("ifa",uid,0),("didsha1",lambda:hexs(40),0),("dpidsha1",lambda:hexs(40),0),("dpidmd5",lambda:hexs(32),0)]
S["Uid"]=[("id",lambda:b64(R.randint(20,60)),1),("atype",I(1,3),0)]
S["Eid"]=[("source",lambda:R.choice(["adserver.org","id5-sync.com","liveramp.com","uidapi.com","criteo.com","pubcid.org"]),1),("uids",["Uid",1,2],1)]
S["User"]=[("id",uid,0),("buyeruid",lambda:b64(R.randint(18,40)),0),("yob",I(1945,2008),0),("gender",lambda:R.choice("MFO"),0),("keywords",kw,0),("customdata",lambda:b64(R.randint(30,120)),0),("geo","Geo",0),("data",["Data",1,3],0),("consent",lambda:"CP"+b64(R.randint(150,420)),0),("eids",["Eid",1,4],0)]
S["SNode"]=[("asi",dom,1),("sid",lambda:str(R.randint(1000,9999999)),1),("rid",uid,0),("name",lambda:R.choice(WORDS).title(),0),("domain",dom,0),("hp",lambda:1,1)]
S["SChain"]=[("complete",lambda:1,1),("nodes",["SNode",1,4],1),("ver",lambda:"1.0",1)]
S["Source"]=[("fd",I(0,1),0),("tid",uid,0),("pchain",lambda:hexs(24),0),("schain","SChain",0)]
S["Regs"]=[("coppa",I(0,1),0),("gdpr",I(0,1),0),("us_privacy",lambda:R.choice(["1YNN","1---","1YYN"]),0),("gpp",lambda:"DBAA"+b64(R.randint(10,60)),0),("gpp_sid",ints(2,12,1,3),0)]
S["BidRequest"]=[("id",lambda:R.choice([uid(),hexs(32)]),1),("imp",["Imp",1,3],1),("site","Site",0),("app","App",0),("device","Device",1),("user","User",1),("test",lambda:0,0),("at",I(1,2),1),("tmax",I(80,500),1),("wseat",many(lambda:str(R.randint(100,9999)),1,3),0),("bseat",many(lambda:str(R.randint(100,9999)),1,3),0),("allimps",I(0,1),0),("cur",lambda:["USD"],0),("wlang",lambda:["en"],0),("bcat",many(iab,1,14),0),("badv",many(dom,1,12),0),("bapp",many(lambda:"com.%s.%s"%(R.choice(WORDS),R.choice(WORDS)),1,5),0),("source","Source",0),("regs","Regs",0)]

EXTVAL=[lambda:R.randint(0,1),lambda:R.randint(1,10**6),lambda:hexs(16),lambda:R.choice(WORDS),lambda:round(R.uniform(0,1),4),lambda:R.random()<.5,lambda:None,lambda:[R.randint(1,99) for _ in range(R.randint(1,4))],lambda:{"id":hexs(8),"v":R.randint(0,9),"src":R.choice(WORDS)}]

class Dialect:
    def __init__(s, k):
        s.order={}; s.p={}; s.ext={}
        s.appish = R.choice([0.0,1.0,0.5,1.0])
        s.fmt = R.choice([("banner",),("banner","video"),("banner","video","native"),("banner",)])
        s.esc = (k % 4 == 3)     # PHP/Java-style escaped slashes
        for name,fs in S.items():
            o=list(range(len(fs)))
            if k % 2: R.shuffle(o)
            else:
                for _ in range(R.randint(0,3)):
                    i=o.pop(R.randrange(len(o))); o.insert(R.randrange(len(o)+1), i)
            s.order[name]=o
            pr={}
            for f,_,req in fs:
                if req: pr[f]=1.0
                else:
                    x=R.random(); pr[f]=0.0 if x<.45 else (1.0 if x<.80 else R.uniform(.1,.9))
            s.p[name]=pr
            s.ext[name]=None
            if name in ("BidRequest","Imp","Device","User","Site","App","Publisher","Regs") and R.random()<.45:
                s.ext[name]=[("%s_%s"%(R.choice(WORDS),R.choice(WORDS)), R.choice(EXTVAL)) for _ in range(R.randint(1,5))]
    def obj(s, name, shuffle=False):
        fs=S[name]; out=[]; o=s.order[name]
        app = R.random()<s.appish
        for i in o:
            f,g,req=fs[i]
            p=s.p[name][f]
            if name=="BidRequest":
                if f=="site": p=0.0 if app else 1.0
                if f=="app": p=1.0 if app else 0.0
            if name=="Imp" and f in ("banner","video","native"):
                p=0.0
                if f in s.fmt: p=1.0 if len(s.fmt)==1 else .6
            if p<1.0 and R.random()>=p: continue
            if callable(g): v=g()
            elif isinstance(g,str): v=s.obj(g,shuffle)
            else: v=[s.obj(g[0],shuffle) for _ in range(R.randint(g[1],g[2]))]
            out.append((f,v))
        if s.ext[name]: out.append(("ext",{k:g() for k,g in s.ext[name]}))
        if shuffle: R.shuffle(out)
        return dict(out)

def dump(d, esc):
    t=json.dumps(d,separators=(",",":"),ensure_ascii=False)
    return t.replace("/","\\/") if esc else t

def main(out):
    ds=[Dialect(k) for k in range(12)]
    w=[R.uniform(.3,1.5)**2 for _ in ds]
    def write(fn, n, pick, shuffle=False, extra=None):
        tot=0
        with open(f"{out}/{fn}","w",encoding="utf-8") as f:
            for _ in range(n):
                k=pick(); t=dump(ds[k].obj("BidRequest",shuffle), ds[k].esc)
                f.write(t+"\n"); tot+=len(t.encode())
        print(f"{fn}: {n} docs, avg {tot/n:.0f} B")
    write("rtb_mixed.ndjson", 4000, lambda: R.choices(range(12),w)[0])
    write("rtb_one.ndjson", 4000, lambda: 0)
    write("rtb_shuffled.ndjson", 4000, lambda: R.choices(range(12),w)[0], True)

main(sys.argv[1])
