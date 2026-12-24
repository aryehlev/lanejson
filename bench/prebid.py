#!/usr/bin/env python3
"""prebid.py <prebid-server checkout> <output>: the bid requests from the tests of Prebid
Server's adapters, minified, one per line. Without those few that don't fit the structs
used here, as they lack an `id` or have `null` in place of a list."""
import glob, json, sys

n = 0
with open(sys.argv[2], "w", encoding="utf-8") as out:
    for path in sorted(glob.glob(sys.argv[1] + "/adapters/**/*.json", recursive=True)):
        try:
            test = json.load(open(path, encoding="utf-8"))
        except ValueError:
            continue
        request = test.get("mockBidRequest") if isinstance(test, dict) else None
        if not isinstance(request, dict) or "id" not in request or any("id" not in i for i in request.get("imp") or []):
            continue
        line = json.dumps(request, separators=(",", ":"), ensure_ascii=False)
        if '"mimes":null' not in line:
            out.write(line + "\n")
            n += 1
print(n, "requests")
