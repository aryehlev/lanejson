# lanejson

[![Tests](https://github.com/aryehlev/lanejson/actions/workflows/tests.yml/badge.svg)](https://github.com/aryehlev/lanejson/actions/workflows/tests.yml)

JSON to Rust structs and back, for servers that receive messages of a few KB while they do other
things, such as bid requests. lanejson is built to give the CPU little to guess, and to wait less for
memory when the caches are full of something else.

With AVX-512, bid requests of 3 KB are read 1.5 to 2.3 times as fast as by the fastest of the other libraries it was compared
with, which is simdjson, if lists [need no allocation](#without-allocations), and 1.4 to 1.8 times as fast
with `Vec`s. Lists of numbers or strings take between a third and a half of the time, and log lines two thirds. For bid responses,
tiny messages and big files the lead is small or there is none. If only a few fields of messages of 350 bytes to 2.5 KB are
wanted, simdjson is the faster one, by 15 to 30%. Writing is 1.4 to 2.3 times as fast as with the fastest of the others, but
for one file. ([Results](#results))

Compared with sonic-rs, bid requests are read 1.7 to 3 times as fast with everything checked, and written about twice as fast.
([In nanoseconds](#in-nanoseconds))

On ARM (Neoverse N2 and V3) bid requests are read 1.7 to 3.4 times as fast as with sonic-rs, with everything checked. With lists
that need no allocation it is ahead of all others, simdjson included, when caches are cold, by 6 to 76%. ([On ARM](#on-arm))

It is a prototype. It is tested hard (see [Testing](#testing)), but it is new, has a lot of
`unsafe`, and nobody has used it in production.

```toml
[dependencies]
lanejson = { git = "https://github.com/aryehlev/lanejson" }
```

```rust
use lanejson::{FromJson, Parser, ToJson, Writer};
use std::borrow::Cow;

#[derive(FromJson, ToJson)]
struct Imp<'a> {
    id: Cow<'a, str>,
    #[serde(rename = "bidfloor", skip_serializing_if = "Option::is_none")]
    floor: Option<f64>,
}

// One of each per thread: they keep buffers and tables that are worth reusing.
let mut parser = Parser::new();
let mut writer = Writer::new();

let imp: Imp = parser.parse(input)?;
let json: &[u8] = writer.write(&imp);
```

The derive macros read existing `#[serde(...)]` attributes. The output is the same as
serde_json's, byte for byte, in all tests.

**Build with `-C target-cpu=native`**, or the name of the CPU it is for, such as
`neoverse-n1`. Without it only the most basic SIMD instructions are used. Much of what is new in
0.4 needs AVX-512 (Ice Lake, Zen 4 or later).

**Build with a profile** as well, if you can. With `cargo pgo` (profile-guided optimization) 0.3
took 5 to 15% less time when caches are cold, as the code that is really used then lies closer
together.

### Without allocations

Big structs are copied when they are returned by value, which matters if messages are small.
`parse_into` puts the result where you want it. `parse_borrowed` and `parse_borrowed_into`
can also borrow from memory that belongs to the parser, until it is used again. That is for strings
that contain escapes, and for lists:

```rust
#[derive(FromJson, Clone, Copy)]
struct BidRequest<'a> {
    id: &'a str,
    imp: &'a [Imp<'a>],      // instead of Vec<Imp<'a>>
    bcat: Option<&'a [&'a str]>,
}

let mut place = None;
let request: &mut BidRequest = parser.parse_borrowed_into(input, &mut place)?;
```

With such lists nothing has to be allocated or freed. What is in them has to be `Copy`.

### Fields you don't use

Leave them out of the struct. Reading less is the easiest way to be faster. What a struct has
no field for is skipped, but still checked for mistakes, as serde_json does. If that doesn't
matter to you, turn it off:

```rust
parser.check_unknown(false);
```

Then the values of unknown keys can be nonsense like `tru`, `01` or `[1,,2}`. Which mistakes go
unnoticed depends on the messages before. Fields that the struct does have are checked as before. So
is what concerns the message as a whole: it has to be UTF-8, with no control characters in strings,
and all strings and brackets have to be closed.

## Results

On an Intel Xeon with AVX-512 (Emerald Rapids, a cloud VM), with rustc 1.97, clang 20 and
GCC 16.2.

### Against the fastest of the others

How many times as fast lanejson is as whichever other library is the fastest for the same document.
**Below 1 it is slower**, as in 24 of the 107 cases here. In 9 it is at least twice as fast. For reading the others are simdjson (code written by hand for its On-Demand parser,
and what its C++26 reflection generates), glaze, yyjson and sonic-rs, for writing simdjson, glaze and
sonic-rs.

In a loop, which is how parsers are usually compared:

| | All fields, lists borrowed | All fields, `Vec`s | Few fields, lists borrowed | Few fields, `Vec`s | Writing |
|---|---:|---:|---:|---:|---:|
| Bid requests of 12 exchanges, 3.2 KB | 1.97 | 1.71 | 1.52 | 1.37 | 1.47 |
| – the same from one exchange | 1.53 | 1.38 | 1.25 | 1.22 | 1.51 |
| – with another key order in each | 2.3 | 1.82 | 1.67 | 1.55 |  |
| – with a space after commas and colons | 1.85 | 1.63 | 1.36 | 1.31 |  |
| – over many lines, 5.6 KB | 1.51 | 1.41 | 1.18 | 1.12 |  |
| Bid requests from Prebid's tests, 350 bytes | 1.16 | 1.07 | **0.88** | **0.85** | 1.43 |
| – with a space after commas and colons | 1.05 | **0.99** | **0.80** | **0.77** |  |
| Bid responses with HTML or VAST, 2.5 KB | 1.06 | 1.04 | **0.84** | **0.86** | 1.54 |
| Log lines, 570 bytes | 1.53 | 1.47 | 1.08 | 1.07 | 1.72 |
| Tiny messages, 50 bytes | 1.13 | 1.12 | 1.13 | 1.13 | 1.55 |
| – with a space after commas and colons | 1.08 | 1.07 | **0.99** | **0.98** |  |
| A list of 900 integers | 2.9 | 3.1 |  |  | 2.2 |
| A list of 900 decimals | 3.4 | 3.1 |  |  | 2.0 |
| A list of 900 strings | 2.3 | 2.5 |  |  | 1.62 |
| A list of 300 small structs | 1.27 | 1.41 |  |  | 1.72 |
| `canada.json`, coordinates, 2.2 MB | 1.94 | 1.48 |  |  | 1.95 |
| `twitter.json`, 630 KB |  | **0.96** |  |  |  |
| – minified, 470 KB |  | 1.08 |  |  | 1.40 |
| `citm_catalog.json`, 1.7 MB |  | 1.05 |  |  |  |
| – minified, 500 KB |  | 1.03 |  |  | 1.18 |

As in a server. In a benchmark a parser has the caches to itself. In a server the core does a lot of other work
between two messages, and by the time the next one comes, the parser's code, tables and buffers have
left the nearest caches. Then everything takes three to five times as long (small messages far more), and most of
that is waiting for memory. So here, before each message, 6 MB of other data are read and 384 KB of other
code are run:

| | All fields, lists borrowed | All fields, `Vec`s | Few fields, lists borrowed | Few fields, `Vec`s |
|---|---:|---:|---:|---:|
| Bid requests of 12 exchanges, 3.2 KB | 1.74 | 1.46 | 1.16 | 1.25 |
| – the same from one exchange | 1.91 | 1.40 | 1.21 | 1.32 |
| – with another key order in each | 1.67 | 1.52 | 1.14 | 1.24 |
| Bid requests from Prebid's tests, 350 bytes | 1.28 | 1.14 | 1.05 | 1.04 |
| – with a space after commas and colons | 1.16 | 1.03 | **0.93** | **0.97** |
| Bid responses with HTML or VAST, 2.5 KB | 1.01 | 1.10 | **0.83** | **0.84** |
| Log lines, 570 bytes | **0.94** | 1.06 | **0.86** | **0.90** |
| Tiny messages, 50 bytes | **0.88** | 1.01 | **0.72** | **0.84** |
| – with a space after commas and colons | **0.75** | **0.96** | **0.84** | **0.89** |

How much a server resembles this depends on the server.

- **Lists borrowed** is `parse_borrowed_into` with `&[T]` for lists, compared with C++ libraries that take
  memory for theirs from an arena. **`Vec`s** is the same with `Vec<T>`, compared with `std::vector`. Strings are
  borrowed everywhere, unless they have escapes. glaze leaves those as they are in its borrowed strings, which is
  less work, and makes it the fastest of the others for bid responses.
- **Few fields** are 45 of 248 for the bid requests, and a quarter to a half of the fields for the others.
- What a struct has no field for isn't checked (`check_unknown(false)`), as simdjson doesn't do that either. With the check it is
  about even with simdjson for few fields of large requests, and 0.7 times as fast for those from Prebid's tests.
- In the bid requests of 12 exchanges each has its own key order, optional fields and extensions. They are made by
  `bench/gen_rtb.py`. The bid responses are made up as well. The requests from Prebid's tests are the 3,766 in
  the tests of Prebid Server's adapters. The files are the usual ones, with the structs of serde-rs/json-benchmark.

Where it isn't faster: lanejson first lists all brackets, commas and colons of a message, and what is what among
them. That pays off if most of it is wanted, or if it is long. simdjson finds its way as it goes, which is less
work if only a few fields of a small message are wanted. When caches are cold, tiny messages suffer from there being more
code and tables to wait for. And with files of 500 KB and more there is no lead left unless they are mostly numbers, probably
because those lists don't fit into the nearest caches any more.

### In nanoseconds

In a loop, per message. Structs with all fields:

| | One exchange | 12 exchanges | Shuffled keys | Prebid |
|---|---:|---:|---:|---:|
| lanejson, lists borrowed | 2520 | 2512 | 2837 | 434 |
| lanejson, unchecked | 3651 | 3550 | 4226 | 554 |
| lanejson, in place | 3428 | 3947 | 4512 | 598 |
| lanejson | 4086 | 4413 | 5028 | 682 |
| simdjson, arena | 3856 | 4950 | 6439 | 502 |
| simdjson | 5033 | 6084 | 7700 | 594 |
| simdjson, reflection | 5992 | 7166 | 8626 | 725 |
| glaze | 6289 | 7658 | 9323 | 668 |
| yyjson | 7114 | 9397 | 11351 | 754 |
| sonic-rs | 9760 | 11231 | 13443 | 1458 |

Structs with 45 of the 248 fields:

| | One exchange | 12 exchanges | Shuffled keys | Prebid |
|---|---:|---:|---:|---:|
| lanejson, lists borrowed | 1653 | 1674 | 1887 | 369 |
| lanejson, unchecked | 1860 | 2319 | 2211 | 456 |
| lanejson, in place | 2572 | 3202 | 3350 | 535 |
| lanejson | 2653 | 3161 | 3467 | 546 |
| simdjson, arena | 2060 | 2544 | 3160 | 323 |
| simdjson | 2266 | 3180 | 3416 | 387 |
| simdjson, reflection | 2368 | 3483 | 3816 | 472 |
| glaze | 3403 | 4577 | 5356 | 482 |
| yyjson | 5322 | 7835 | 8375 | 633 |
| sonic-rs | 5388 | 7484 | 7842 | 910 |

Writing:

| | One exchange | 12 exchanges | Prebid | Bid responses | Log lines | Decimals |
|---|---:|---:|---:|---:|---:|---:|
| lanejson | 2614 | 3342 | 575 | 1317 | 278 | 10390 |
| simdjson | 4831 | 5658 | 825 | 2226 | 614 | 27712 |
| simdjson, reflection | 3938 | 4906 | 868 | 2312 | 479 | 25736 |
| glaze | 5462 | 6347 | 1062 | 2026 | 637 | 21054 |
| sonic-rs | 6438 | 7174 | 1070 | 2835 | 945 | 47879 |

- **lanejson** is plain `parse`, with `Cow<str>` fields. It returns the struct, as the other Rust
  libraries do. **In place** is `parse_borrowed_into`, with `&str` fields. The C++ libraries do the
  same: they fill in a struct that is there already, with strings that point into the message or into
  the parser. **Unchecked** is that with `check_unknown(false)`. **Lists borrowed** is that with `&[T]` instead
  of `Vec<T>`.
- **Arena** is a `std::vector` with an allocator that hands out memory from one large piece and takes it all
  back before the next message.
- C++ libraries were built with both compilers, and the better result counts. All programs were
  linked to the same version of mimalloc.

All libraries were loaded into one program and took turns: 16 messages to get used to them again, then 16 that
count. What counts is the median of many rounds, averaged over all messages, and of 7 such runs again the median. The
machine is shared, and what others do on it makes everything slower at times, by up to a half. So numbers can
be compared within a table, but not with those of other runs, and differences of less than 10% mean
little. (`bench/run.py` is simpler: it runs each library by itself.)

### On ARM

`bench/run.py` on machines of GitHub ([workflow](https://github.com/aryehlev/lanejson/actions/workflows/benchmark.yml), with all numbers in nanoseconds): two with a
Neoverse N2, and one with a Neoverse V3. The two ways of reading that are new in 0.4 need AVX-512, so there it is only one.
How many times as fast as the fastest of the others, with lists borrowed:

| | N2, cold caches | N2, in a loop | V3, cold caches | V3, in a loop |
|---|---:|---:|---:|---:|
| Bid requests, 12 exchanges | 1.73 | 1.27 | 1.59 | 1.38 |
| The same, keys shuffled | 1.76 | 1.46 | 1.69 | 1.61 |
| Prebid Server's test requests | 1.32 | 1.03 | 1.28 | 0.97 |
| 45 of 248 fields: bid requests | 1.35 | 1.14 | 1.20 | 1.19 |
| 45 fields: keys shuffled | 1.42 | 1.27 | 1.31 | 1.43 |
| 45 fields: Prebid | 1.14 | 0.90 | 1.06 | 0.85 |
| Writing: bid requests | | 1.41 | | 1.63 |
| Writing: Prebid | | 1.17 | | 1.66 |

And how many times as fast as sonic-rs, with `Vec`s and everything checked (*in place* above):

| | N2, cold caches | N2, in a loop | V3, cold caches | V3, in a loop |
|---|---:|---:|---:|---:|
| Bid requests, 12 exchanges | 3.31 | 2.29 | 3.43 | 2.33 |
| The same, keys shuffled | 3.41 | 2.38 | 3.39 | 2.51 |
| Prebid Server's test requests | 2.78 | 2.44 | 3.44 | 2.47 |
| 45 of 248 fields: bid requests | 2.49 | 1.77 | 2.20 | 1.81 |
| 45 fields: keys shuffled | 2.52 | 1.78 | 2.19 | 1.84 |
| 45 fields: Prebid | 2.47 | 1.68 | 2.54 | 1.70 |
| Writing: bid requests | | 2.34 | | 2.92 |
| Writing: Prebid | | 2.06 | | 2.94 |

It hasn't been measured on a Neoverse N1. For that one instructions were counted under QEMU, for 60 of the bid requests of
12 exchanges:

| | Reading | 45 fields | Writing |
|---|---:|---:|---:|
| lanejson, lists borrowed | 39,500 | 27,000 | |
| lanejson | 48,300 | 36,700 | 10,900 |
| simdjson | 52,500 | 26,300 | 18,000 |
| sonic-rs | 81,400 | 54,300 | 36,600 |

How often the CPU has to guess, and guesses wrong, for 60 others of these requests after 200 to get used to them:

| | Instructions | Branches | Mispredicted |
|---|---:|---:|---:|
| lanejson, lists borrowed | 40,100 | 3,800 | 108 |
| lanejson, in place | 42,500 | 4,600 | 131 |
| simdjson, arena | 40,100 | 5,800 | 168 |
| sonic-rs | 75,600 | 16,200 | 167 |

(The last column is from a simulated predictor of the TAGE kind, not from a real one.) So compared with sonic-rs most of
what is gained there is less work, and fewer wrong guesses are the smaller part.

## How it works

Parsers usually finish one value before they look at the next: find the key, jump to the code
for that field, convert the value, store it. Real messages differ from each other, so the CPU
guesses many of those jumps wrong, and each wrong guess costs it as much time as a few dozen
instructions. lanejson does the work in passes instead, in which there is less to do and less to guess:

1. **Scan.** One pass with SIMD finds all brackets, commas and colons outside of strings. It
   also makes a copy without whitespace and checks for invalid UTF-8 and control characters.
2. **Walk.** One loop goes through these positions. If keys mostly come in the same order, it first compares each
   with the one it expects next. Otherwise, or if it is another one, its hash leads to a single table
   entry; the hash is chosen so that no two fields of the struct lead to the same one. The entry has
   the field's offset and type. The value isn't converted yet. Its position is added to a queue. So all
   plain fields run through the same few instructions, whichever they are and whatever their order.
   Structs in structs are read by the same loop.
3. **Convert.** The values of one type are picked out of the queue and converted together: strings,
   prices, or integers, eight at a time. Types that only differ in how they are stored, such as
   `u32` and `Option<u8>`, go through the same code at once. (Without AVX-512 it is one type at a time, and one
   value after the other.)

This works for any struct, and doesn't need messages to be alike.

**With AVX-512 there are two more ways** to do what comes after the scan:

- *Without a walk* (`src/wide/flow.rs`). SIMD instructions make a list of all members of all structs in
  the message, with how deep in brackets each is and what kind of value it has, and check the structure
  of 64 brackets, commas and colons at a time. Then one loop runs over that list. It has no branch that
  depends on the message, other than for unknown keys: where a struct goes is looked up by depth. This is
  the quickest way for bid requests of 3 KB, and hardly cares about the order of keys.
- *By structure* (`src/wide/same.rs`), for messages of up to 2 KB. If brackets, commas, colons and
  the lengths of all keys are the same as in an earlier message, then so is where everything goes. Only the
  keys are compared, all at once. The result begins as a copy of what was made of the earlier one before
  its values were filled in, and the values are converted from a list that is known in advance. Log lines
  are an example.

Which way is the quickest depends on the messages and on the CPU. So the parser measures it: for each
type and three classes of length it reads some messages in one way and some in the other in turns, keeps
what wins, and tries again later, less and less often.

**Tiny messages**, up to 128 bytes with up to eight members, are read without writing anything down in
between: all of it stays in SIMD registers.

**When caches are cold** most of the time goes into waiting for memory: some 500 to 800 pieces of
64 bytes, for a bid request of 3.2 KB. If they are asked for one by one, as the need arises, each can
take as long as a hundred instructions or more. But hardly anything of what is needed changes from
one message to the next. So for 32 messages in up to a million it is noted which parts of the tables,
of the buffers and of the code they use. The tables are then put into the order in which they are
used. From then on, as long as messages are more than about 20 µs apart, all of this is requested
while a message is being scanned, many pieces at a time. When the other passes begin, most of it
has arrived. (This is for the first way only, so that is the one that is used then.)

**Unknown keys** are remembered, so that they cost no more than others. If the value is a number or
string, it goes into the queue like any other. If it is an object or a list, all that is needed at first
is the bracket that closes it, and with AVX-512 that is found by looking at 64 brackets, commas and
colons at once. Whether the values are valid is left for the end, and is then checked for all of them
together. What is right in JSON is mostly a matter of neighbors, such as a colon after a key, and can be
seen for 64 of them at a time.

**Numbers with a point** are converted eight at a time, with exponents and up to 17 digits and more, by
the method of Eisel and Lemire where that is needed.

**For writing**, each key is stored together with its comma, quotes and colon in one instruction.
Strings are copied and checked for characters to escape in one go, and if there are any, all of a
block of 64 bytes are escaped at once. All digits of a number are made at once.

The shortest decimal for an `f64` is found with one exact multiplication: if it is scaled by a
power of ten such that its neighbors are between 0.1 and 1 apart, there is at most one integer that
is close enough, and if there is none, one digit more will do. From 2<sup>-16</sup> to 2<sup>52</sup> all
of this fits into 128 bits without an error, so there are no special cases, and point and zeros are put
in place with one instruction that moves bytes. (Scaling like that is the idea of Raffaele Giulietti's
Schubfach. Other numbers are written by [zmij](https://crates.io/crates/zmij).)

The ideas behind the scan and the UTF-8 check are simdjson's (Langdale, Keiser, Lemire).

## Limits

- Structs can be read from JSON objects only, while serde also accepts arrays.
- Not supported, and a compile error: enums with data, `flatten`, `tag`, `with`, `default` on
  a whole struct, more than 250 fields (aliases included), keys longer than 116 bytes.
- There is no `Value` type. To parse without a schema, simdjson is the one to use.
- Invalid UTF-8 is refused everywhere, also in parts that are skipped.
- Half a surrogate pair (`"\ud83d"`) is an error in a field, but accepted in what is skipped.
- `-0` is accepted for integers.
- Values can be nested 128 levels deep.
- If there are several errors in a message, which one is reported can vary.
- The messages for which it is noted what they use take longer: about 15 µs for bid requests of
  3.2 KB, and the last one up to 0.1 ms. That is 32 messages after the first 128, then after another
  1,024, 8,192, and so on, up to every million.
- A parser takes about 1 MB of memory, or up to 2 or 3 if there are many small messages of different structures. (With
  AVX-512 it keeps up to 256 of them for each type.)
- The two ways of reading that are new in 0.4 are for structs with up to 47 fields. Messages with others in them
  are read in the usual way.
- Arrays (`[T; N]`) aren't supported, only `Vec`, slices, and tuples of up to four.
- Input has to be smaller than 4 GB.

## Testing

```
bench/get_data.sh                                # once: documents and other libraries
cargo test --release                             # everything below, briefly
FUZZ=26000 SEED=1 cargo test --release           # more rounds of random documents
WAY=3 cargo test --release                       # only one of the ways to read (1 to 5)
```

- Random documents, valid and broken, are compared with serde_json: same verdict, same values,
  same output. About 20 million of them for this version, and no differences other than the ones above. Some have
  many unknown keys, some only differ from each other in their values, and for borrowed lists it is checked
  that they lead to the same results as `Vec`s.
- All of this is done with each of the ways to read a message, whichever would be the fastest.
- The same for every value of up to six of the characters `{}[],:"1` under an unknown key (up to four on ARM).
- Nothing is lost or dropped twice when a message turns out to be broken halfway.
- Most of these tests also run with an allocator that puts everything side by side and overwrites what is freed.
- What is written is compared with serde_json's output: strings with escapes of all kinds, and millions of
  `f64` and `f32`, among them many that lie just between two others or next to short ones.
- [JSONTestSuite](https://github.com/nst/JSONTestSuite): all 95 valid documents are accepted,
  all 188 invalid ones refused.
- All of these pass with AVX-512, AVX2 and SSE2, and on ARM. [They run](https://github.com/aryehlev/lanejson/actions/workflows/tests.yml) for every change, though
  with fewer random documents.
- AddressSanitizer, with buffers that have no room to spare (`--cfg exact_buffers`) and checks for overflows
  and unsafe preconditions, finds nothing in the AVX-512 version and on ARM. Valgrind finds nothing in the AVX2 version. (There
  the test that writes millions of numbers was left out, as it takes too long.)

## Benchmarks

```
bench/get_data.sh
cargo build --release -p bench
bench/cpp/build.sh clang++-20 clang-20           # optional: the C++ libraries
bench/run.py                                     # in a loop
bench/run.py cold                                # as in a server
bench/run.py cold 5 mixed few_mixed              # five rounds, two data sets
```

To try other traffic, put it in `bench/data/rtb_mixed.ndjson`, one request per line. All of
this works on ARM as well, see [the workflow](https://github.com/aryehlev/lanejson/actions/workflows/benchmark.yml) that does it there.

## Changes

**0.4**

- With AVX-512 there are two more ways to read a message, for irregular ones and for those with the same structure as
  an earlier one. The parser finds out which one is the quickest. In a loop, bid requests of 3 KB take
  13 to 24% less time than with 0.3, bid responses 12 to 19% less, and log lines, tiny messages, small structs and
  numbers with a fraction half as much or less. Those of 350 bytes take about the same, and so does everything in a
  server with cold caches.
- Tiny messages have a way of their own.
- In all ways, also on ARM: values wait in one queue instead of one for each type, the next key is guessed first, and
  unknown keys are remembered.
- Lists of numbers and strings are converted eight at a time, also with exponents and more than 16 digits.
- `\u003c` and the like, as Go writes them, are decoded for 64 bytes at once.
- Writing: `f64`s with many digits take a fifth of the time, and bid responses with HTML in them 30% less.
- **Fixed: writing could go past the end of its buffer**, for structs nested many levels deep where each is the first
  field of the one around it. With very long names a few levels could be enough. All earlier versions have this mistake.
- For the test suite: `Parser::only` makes a parser read everything in one way.

**0.3**

- Made for servers, where caches are cold: tables are compact and in the order in which they are
  used, and what most messages need is fetched ahead.
- Lists can be borrowed from the parser: `&[T]` instead of `Vec<T>`.
- Whether a value is nested is found out sooner.
- In a loop, reading all fields takes 10 to 20% less time than with 0.2 if messages come from different
  sources. Otherwise it is about the same. Borrowed lists save another 15%.

**0.2**

- What a struct has no field for is skipped with less work. The bid requests of 3.2 KB take 25 to
  35% less time than with 0.1 if only 45 fields are used. (Those of 350 bytes take as long as
  before.)
- `Parser::check_unknown(false)` skips it without checking. That makes it half the time for the
  former, and 12% less for the latter.
- On ARM, parsing all fields takes 8% fewer instructions.
- Fixed: if a key was there twice in one object of a message with more than about 1,000 brackets,
  commas and colons, the first value could leak its memory. (Such messages are refused.)

## License

MIT or Apache 2.0, as you prefer.
