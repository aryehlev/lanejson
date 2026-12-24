// The strongest C++ libraries on the bid requests, with the same timing rules as
// ../src/main.rs. `MODEL` is the header with the structs: rtb_gen.hpp, or few_gen.hpp for
// those that have only some of the fields.
#include "head.hpp"
#include <mimalloc-new-delete.h>
#include MODEL
#include "tail.hpp"

int main(int argc, char **argv) {
  for (int a = 1; a < argc; a++)
    if (int e = compare<BidRequest>(argv[a], false, rounds())) return e;
}
