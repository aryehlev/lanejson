#!/bin/sh
# build.sh <c++ compiler> <c compiler>
#
# Builds the comparison with the C++ libraries: build/<c++ compiler>/rtb for the bid
# requests, .../few for those read into structs that have only some of the fields,
# .../rtb_arena and .../few_arena for the same with simdjson and lists that need no malloc,
# and .../std for Twitter and CITM. Run ../get_data.sh first.
# Needs mimalloc (libmimalloc-dev), as malloc would hold these libraries back. To use the
# very same one as the Rust benchmark, set MIMALLOC to the libmimalloc.a that cargo has
# built and MIMALLOC_INCLUDE to where its headers are.
#
# With a compiler that has C++26's reflection, such as GCC 16, simdjson's use of it is
# included.
set -e
cd "$(dirname "$0")"
V=../vendor
O=build/$1
case $(uname -m) in
  aarch64 | arm64) N=-mcpu=native ;;
  *) N=-march=native ;;
esac
F="-O3 -DNDEBUG $N"
S=-std=c++23
if echo 'int x;' | "$1" -std=c++26 -freflection -x c++ -fsyntax-only - 2>/dev/null; then
  S="-std=c++26 -freflection"
fi
M=${MIMALLOC:--lmimalloc}
I="${MIMALLOC_INCLUDE:+-I$MIMALLOC_INCLUDE} -I$V/glaze/include -I$V/simdjson/singleheader -I$V/yyjson/src"
mkdir -p "$O"
python3 gen.py rtb
python3 gen.py few
python3 gen_std.py
"$2" $F -c $V/yyjson/src/yyjson.c -o "$O/yyjson.o"
"$1" $F $S $I -c $V/simdjson/singleheader/simdjson.cpp -o "$O/simdjson.o"
"$1" $F $S $I -DMODEL='"rtb_gen.hpp"' bench.cpp "$O/simdjson.o" "$O/yyjson.o" $M -o "$O/rtb"
"$1" $F $S $I -DMODEL='"few_gen.hpp"' bench.cpp "$O/simdjson.o" "$O/yyjson.o" $M -o "$O/few"
for m in rtb few; do
  "$1" $F $S $I -DARENA=1 -DMODEL="\"${m}_gen.hpp\"" bench.cpp "$O/simdjson.o" "$O/yyjson.o" $M -o "$O/${m}_arena"
done
"$1" $F $S $I bench_std.cpp "$O/simdjson.o" "$O/yyjson.o" $M -o "$O/std"
