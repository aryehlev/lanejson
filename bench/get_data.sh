#!/bin/sh
# Fetches what the tests and benchmarks work on into data/, and the C++ libraries they
# are compared with into vendor/. Needs git and python3.
set -e
cd "$(dirname "$0")"
mkdir -p data vendor

again() { # (GitHub is too busy at times.)
  "$@" || { sleep 5; "$@"; } || { sleep 30; "$@"; }
}
clone() { # <name> <url> <tag or commit>
  [ -d "vendor/$1" ] && return
  rm -rf vendor/new
  git init -q vendor/new
  git -C vendor/new remote add origin "$2"
  again git -C vendor/new fetch -q --depth 1 origin "$3"
  git -C vendor/new checkout -q FETCH_HEAD
  mv vendor/new "vendor/$1"
}
clone JSONTestSuite https://github.com/nst/JSONTestSuite 1ef36fa01286573e846ac449e8683f8833c5b26a
clone prebid-server https://github.com/prebid/prebid-server v4.12.0
clone simdjson https://github.com/simdjson/simdjson v5.5.0
clone glaze https://github.com/stephenberry/glaze v9.1.0
clone yyjson https://github.com/ibireme/yyjson a20d571a4f209db1be4d6028774cf29ab57d9e34
clone json-benchmark https://github.com/serde-rs/json-benchmark 17b13dd2d7a5e5fdd5594e847077932f955b5e2b

cp vendor/json-benchmark/data/twitter.json vendor/json-benchmark/data/citm_catalog.json data/
python3 prebid.py vendor/prebid-server data/prebid.ndjson
python3 gen_rtb.py data
