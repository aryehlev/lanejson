#!/usr/bin/env python3
"""run.py [cold] [rounds] [corpora]: compares all libraries, and prints tables in Markdown.

Every library runs in a process of its own, so that none of them suffers from what
another one does to the caches. They take turns, `rounds` times (5 if not given), and the
fastest run is reported, as what disturbs them only ever adds time. C++ libraries are
included if cpp/build.sh has been run; if that was done with several compilers, the best
one counts, for each library and corpus.

With `cold`, something else happens before each message, as in a server: a few MB of other
data are read, and a lot of other code runs. This is only for parsing bid requests. Here the
median of all runs is reported, and there are 15 of them if not told otherwise: how long memory
takes to answer differs a lot from one process to the next.

LIBS=<name>,<name> in the environment leaves out all libraries but those that begin like this.

Corpora: one mixed shuffled prebid twitter citm, and few_one few_mixed few_shuffled
few_prebid for structs that have only some of the fields (all if not given)."""
import collections, glob, json, os, re, statistics, subprocess, sys

HERE = os.path.dirname(os.path.abspath(__file__))
RUST = os.path.join(HERE, "../target/release/bench")
TITLES = {
    "one": "Bid requests, one exchange",
    "mixed": "Bid requests, 12 exchanges",
    "shuffled": "Bid requests, keys shuffled",
    "prebid": "Prebid Server's test requests",
    "twitter": "twitter.json",
    "citm": "citm_catalog.json",
}
FILES = dict(one="rtb_one.ndjson", mixed="rtb_mixed.ndjson", shuffled="rtb_shuffled.ndjson",
             prebid="prebid.ndjson", twitter="twitter.json", citm="citm_catalog.json")
REQUESTS = ["one", "mixed", "shuffled", "prebid"]
for c in REQUESTS:
    TITLES["few_" + c] = TITLES[c]
    FILES["few_" + c] = FILES[c]
RUST_LIBS = ["serde_json", "sonic-rs", "sonic-rs (unchecked)", "simd-json", "lanejson", "lanejson (in place)", "lanejson (unchecked)",
             "lanejson (lists borrowed)"]
CPP_LIBS = ["simdjson on-demand", "simdjson builder", "simdjson (reflection)", "simdjson (arena)", "glaze", "glaze (minified)", "yyjson"]
ORDER = ["lanejson (lists borrowed)", "lanejson (unchecked)", "lanejson (in place)", "lanejson", "simdjson (arena)", "simdjson",
         "simdjson (reflection)", "glaze", "yyjson", "sonic-rs (unchecked)", "sonic-rs", "simd-json", "serde_json"]
# The same thing goes by different names for reading and writing.
SAME = {"simdjson on-demand": "simdjson", "simdjson builder": "simdjson", "glaze (minified)": "glaze"}


quiet = {}


def run(cmd, lib, passes, cold):
    env = dict(os.environ, ONLY="=" + lib, ROUNDS=str(passes), COLD=str(int(cold)))
    # What the machine is like when nobody else uses it: the first run of each program finds out.
    if cmd[0] in quiet:
        env["QUIET"] = quiet[cmd[0]]
    out = subprocess.run(cmd, capture_output=True, text=True, env=env).stdout
    what, found = None, {}
    for line in out.splitlines():
        if line.startswith("QUIET"):
            quiet[cmd[0]] = line.split()[1]
        if line.startswith(("PARSE", "WRITE")):
            what = line[:5].lower()
        m = re.match(r"\s+(.+?)\s+(\d+) ns/doc", line)
        if m and m[1] == lib:
            found[what] = float(m[2])
    return found


def main():
    args = sys.argv[1:]
    cold = args[:1] == ["cold"]
    args = args[cold:]
    rounds = int(args.pop(0)) if args and args[0].isdigit() else 15 if cold else 5
    corpora = args or [c for c in TITLES if not cold or c not in ("twitter", "citm")]
    wanted = tuple(os.environ.get("LIBS", "").split(","))
    libs = lambda names: [lib for lib in names if lib.startswith(wanted)]
    compilers = sorted(os.path.basename(d) for d in glob.glob(HERE + "/cpp/build/*") if os.path.isdir(d))
    ns = collections.defaultdict(list)
    for r in range(rounds):
        for c in corpora:
            single = c in ("twitter", "citm")
            passes = 3 if cold else 150 if single else 15 if c.endswith("prebid") else 7
            todo = [([RUST, c], lib, "") for lib in libs(RUST_LIBS)]
            for k in compilers:
                exe = f"{HERE}/cpp/build/{k}/{'std' if single else 'few' if c.startswith('few_') else 'rtb'}"
                for lib in libs(CPP_LIBS):
                    arena = lib == "simdjson (arena)"
                    if not (arena and single or cold and "builder" in lib):
                        todo.append(([exe + "_arena" * arena, f"{HERE}/data/{FILES[c]}"], lib, k))
            for cmd, lib, compiler in todo:
                for what, v in run(cmd, lib, passes, cold).items():
                    ns[c, what, lib, compiler].append(v)
        print(f"round {r + 1} of {rounds} done", file=sys.stderr, flush=True)

    raw = {" | ".join(k): v for k, v in ns.items()}
    json.dump(raw, open(HERE + ("/results_cold.json" if cold else "/results.json"), "w"), indent=1)
    # The best compiler, and the best way to use a library.
    best = {}
    for (c, what, lib, _), v in ns.items():
        key = c, what, SAME.get(lib, lib)
        best[key] = min(best.get(key, 1e99), statistics.median(v) if cold else min(v))
    few = [c for c in corpora if c.startswith("few_")]
    whole = [c for c in corpora if c not in few]
    for title, what, corpora in (("Parsing", "parse", whole), ("Parsing, only some of the fields", "parse", few), ("Writing", "write", whole)):
        rows = [r for r in ORDER if any((c, what, r) in best for c in corpora)]
        if not rows:
            continue
        unit = lambda c: 1000 if c in ("twitter", "citm") else 1
        print(f"\n{title}{', after other work' if cold else ''}, ns per document (µs for twitter and citm)\n")
        print("| | " + " | ".join(TITLES[c] for c in corpora) + " |\n|---|" + "---:|" * len(corpora))
        for r in rows:
            cells = [f"{best[c, what, r] / unit(c):.0f}" if (c, what, r) in best else "–" for c in corpora]
            print(f"| {r} | " + " | ".join(cells) + " |")


main()
