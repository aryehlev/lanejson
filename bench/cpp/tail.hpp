// What all C++ benchmarks need after the types: readers and writers for containers,
// the timing, and the comparison itself.
#pragma once
namespace sj {
template <class T> static error_code get(ondemand::value v, T &o) { return read(v, o); }
template <class T> static error_code get(ondemand::value v, std::optional<T> &o) {
  auto e = read(v, o.emplace());
  if (simdjson_unlikely(e)) { bool n = false; if (v.is_null().get(n) == SUCCESS && n) { o.reset(); return SUCCESS; } }
  return e;
}
template <class T> static error_code get(ondemand::value v, List<T> &o) {
  ondemand::array a; TRY(v.get_array().get(a));
  for (auto r : a) { ondemand::value x; TRY(std::move(r).get(x)); TRY(read(x, o.emplace_back())); }
  return SUCCESS;
}
template <class T> static void put(string_builder &b, const List<T> &v) {
  b.start_array();
  for (size_t i = 0; i < v.size(); i++) { if (i) b.append_comma(); put(b, v[i]); }
  b.end_array();
}
template <Struct T> inline void put(string_builder &b, const T &v) { write(b, v); }
}
namespace yy {
template <class T> static bool get(yyjson_val *v, T &o) { return read(v, o); }
template <class T> static bool get(yyjson_val *v, std::optional<T> &o) { if (yyjson_is_null(v)) return true; return read(v, o.emplace()); }
template <class T> static bool get(yyjson_val *v, List<T> &o) {
  if (!yyjson_is_arr(v)) return false;
  o.reserve(yyjson_arr_size(v));
  yyjson_arr_iter it = yyjson_arr_iter_with(v);
  while (yyjson_val *x = yyjson_arr_iter_next(&it)) if (!read(x, o.emplace_back())) return false;
  return true;
}
}

template <class T> static void keep(const T &v) { asm volatile("" : : "g"(&v) : "memory"); }

// Median time per document, sampled only while no other tenant is using the
// physical core; see ../src/timing.rs for why and how.
#if defined(__x86_64__)
static inline uint64_t ticks() { return __builtin_ia32_rdtsc(); }
#else
static inline uint64_t ticks() { return uint64_t(std::chrono::steady_clock::now().time_since_epoch().count()); }
#endif
static double ns_per_tick() {
  static double v = [] {
    auto now = [] { return std::chrono::steady_clock::now(); };
    auto a = now(); uint64_t t = ticks();
    while (now() - a < std::chrono::milliseconds(50)) {}
    return std::chrono::duration<double, std::nano>(now() - a).count() / double(ticks() - t);
  }();
  return v;
}
static double throughput() {
  uint64_t a = 1, b = 1, c = 1, d = 1, e = 1, t = ticks();
  for (int i = 0; i < 500; i++)
#if defined(__x86_64__)
    asm volatile("lea 1(%0,%0),%0\nlea 1(%1,%1),%1\nror $3,%2\nror $3,%3\nxor %3,%4\nlea 1(%0,%0),%0\nlea 1(%1,%1),%1\nror $3,%2\nror $3,%3\nxor %2,%4"
                 : "+r"(a), "+r"(b), "+r"(c), "+r"(d), "+r"(e));
#else
    asm volatile("add %0,%0,#1\nror %1,%1,#3\nadd %2,%2,#1\neor %4,%4,%3\nadd %0,%0,#1\nror %1,%1,#3\nadd %2,%2,#1\neor %4,%4,%1"
                 : "+r"(a), "+r"(b), "+r"(c), "+r"(d), "+r"(e));
#endif
  return 1e6 / double(ticks() - t);
}
static void nap(long us) { struct timespec ts{0, us * 1000}; nanosleep(&ts, nullptr); }
static double quiet_level() {
  static double level = [] {
    if (const char *known = getenv("QUIET")) return atof(known);
    std::vector<double> v;
    auto a = std::chrono::steady_clock::now();
    while (std::chrono::steady_clock::now() - a < std::chrono::seconds(4)) { nap(200); for (int i = 0; i < 20; i++) v.push_back(throughput()); }
    std::sort(v.begin(), v.end());
    double level = v[v.size() * 85 / 100] * 0.96;
    printf("QUIET %.6f\n", level);
    return level;
  }();
  return level;
}
/// `ONLY=<name>` leaves the other libraries out, and with them their effect on the caches.
/// `ONLY==<name>` has to match exactly.
static bool wanted(const char *name) {
  const char *o = getenv("ONLY");
  return !o || (*o == '=' ? !std::strcmp(name, o + 1) : std::strstr(name, o) != nullptr);
}
/// With `COLD=1` in the environment each document finds what a server has left behind in the caches. See
/// `other_work` in ../src/timing.rs, which this is a copy of.
static bool cold() { static bool c = getenv("COLD") && strcmp(getenv("COLD"), "0"); return c; }
#if defined(__x86_64__)
asm(".text\n.p2align 12\nbench_other_code:\n.rept 24576\nror $1,%rdi\ntest $1,%dil\njz 1f\nadd $1,%rax\nnop\n1:\n.p2align 4\n.endr\nret\n");
#else
asm(".text\n.p2align 12\nbench_other_code:\n.rept 24576\nror x0,x0,#1\ntbz x0,#0,1f\nadd x1,x1,#1\nnop\n1:\n.p2align 4\n.endr\nret\n");
#endif
extern "C" void bench_other_code(uint64_t);
static void other_work() {
  constexpr size_t SIZE = (6 << 20) / 8;
  static std::vector<uint64_t> a(SIZE, 1);
  static uint64_t x = 88172645463325252;
  uint64_t sum = 0;
  for (size_t i = 0; i < SIZE; i += 8) sum += a[i];
  for (size_t p = SIZE; p; p -= 512) for (size_t i = 0; i < 512; i += 8) sum += a[p - 512 + i];
  asm volatile("" : : "r"(sum));
  x ^= x << 13; x ^= x >> 7; x ^= x << 17;
  bench_other_code(x);
}
static bool quiet() {
  // (With cold caches it is memory that matters most. This loop can't tell how fast that is.)
  return cold() || throughput() > quiet_level();
}
/// Prepares for a document that has just been received.
static void before(const std::string &d) {
  if (!cold()) return;
  other_work();
  char c = 0;
  for (size_t i = 0; i < d.size(); i += 64) c ^= d[i];
  asm volatile("" : : "r"(c));
}

struct Samples {
  std::vector<std::vector<float>> docs;
  explicit Samples(size_t n) : docs(n) { if (!cold()) quiet_level(); for (auto &d : docs) d.reserve(256); }
  template <class F> void pass(F &&f) { pass_after([](size_t) {}, f); }
  /// The same, and calls `ready` each time before the clock starts.
  template <class B, class F> void pass_after(B &&ready, F &&f) {
    constexpr size_t BLOCK = 24;
    uint64_t t[BLOCK];
    size_t n = docs.size();
    for (size_t i = 0; i < n; i += BLOCK) {
      size_t k = std::min(BLOCK, n - i);
      int waited = 0;
      while (!quiet() && waited < 20000) if (++waited % 100 == 0) nap(1000);
      if (waited >= 100) for (size_t j = 0; j < BLOCK; j++) f((i + n / 2 + j) % n);
      for (size_t j = 0; j < k; j++) { ready(i + j); uint64_t a = ticks(); f(i + j); t[j] = ticks() - a; }
      if (quiet()) for (size_t j = 0; j < k; j++) docs[i + j].push_back(float(t[j]));
    }
  }
  double raw() {
    double s = 0; size_t n = 0;
    for (auto &d : docs) { if (d.empty()) continue; auto m = d.begin() + d.size() / 2; std::nth_element(d.begin(), m, d.end()); s += *m; n++; }
    if (n * 100 < docs.size() * 99) { puts("too few quiet samples"); abort(); }
    return s / double(n);
  }
  double ns() { Samples e(1000); for (int i = 0; i < 10; i++) e.pass([](size_t) { asm volatile(""); }); return (raw() - e.raw()) * ns_per_tick(); }
};

static constexpr glz::opts read_opts{.error_on_unknown_keys = false};
static constexpr glz::opts read_min{.error_on_unknown_keys = false, .minified = true};

/// Compares all libraries on the documents in a file: one per line, or a single one.
template <class Doc> static int compare(const char *path, bool single, int rounds) {
  {
    std::ifstream in(path, std::ios::binary);
    std::vector<std::string> docs;
    size_t bytes = 0;
    if (single) docs.emplace_back(std::istreambuf_iterator<char>(in), std::istreambuf_iterator<char>());
    else for (std::string l; std::getline(in, l);) if (!l.empty()) docs.push_back(l);
    for (auto &d : docs) bytes += d.size();
    // glaze is faster if told that there is no whitespace.
    bool compact = !single || docs[0].find('\n') == std::string::npos;
    // simdjson and glaze may read past the end; give both the room they ask for.
    for (auto &d : docs) d.reserve(d.size() + SIMDJSON_PADDING);
    std::vector<std::string> scratch = docs;
    size_t n = docs.size();

    ondemand::parser parser;
    std::vector<char> pool(1 << 25);
    auto sj_read = [&](std::string &d, Doc &r) {
      ondemand::document doc;
      auto e = parser.iterate(d.data(), d.size(), d.capacity()).get(doc);
      if (e) return e;
      ondemand::value v; e = doc.get_value().get(v);
      if (e) return e;
      return sj::read(v, r);
    };
#if SIMDJSON_STATIC_REFLECTION
    // The code that simdjson generates by itself.
    auto rf_read = [&](std::string &d, Doc &r) {
      ondemand::document doc;
      auto e = parser.iterate(d.data(), d.size(), d.capacity()).get(doc);
      return e ? e : doc.get(r);
    };
#endif
    auto yy_read = [&](std::string &d, Doc &r) {
      yyjson_alc alc; yyjson_alc_pool_init(&alc, pool.data(), pool.size());
      yyjson_doc *doc = yyjson_read_opts(d.data(), d.size(), YYJSON_READ_NOFLAG, &alc, nullptr);
      return doc && yy::read(yyjson_doc_get_root(doc), r);
    };
    // Same answers first.
    std::string s1, s2, s3; size_t skipped = 0;
    for (auto &d : docs) {
      arena_reset();
      Doc x{}, y{}, z{};
      auto e1 = compact ? glz::read<read_min>(x, d) : glz::read<read_opts>(x, d);
      auto e2 = sj_read(d, y);
      bool e3 = yy_read(d, z);
#if SIMDJSON_STATIC_REFLECTION
      std::string s4, s5; (void)glz::write_json(y, s5); // (Before `u` takes over the parser's memory.)
      Doc u{}; if (auto e = rf_read(d, u)) { printf("simdjson (reflection): %s\n%.300s\n", error_message(e), d.c_str()); return 1; }
      (void)glz::write_json(u, s4);
      if (s4 != s5) { printf("simdjson's results differ\n%s\n%s\n", s4.c_str(), s5.c_str()); return 1; }
      string_builder b1, b2; b1 << u; sj::write(b2, u);
      // (It writes the one `float` in twitter.json as a `double`, with more digits.)
      auto same = [](std::string_view a, std::string_view b) {
        auto i = a.find("\"completed_in\":"), j = b.find("\"completed_in\":");
        if (i == a.npos || j == b.npos) return a == b;
        return a.substr(0, i) == b.substr(0, j) && a.substr(a.find(',', i)) == b.substr(b.find(',', j));
      };
      if (!same(b1, b2)) { printf("simdjson's output differs\n%.*s\n%.*s\n", int(b1.size()), std::string_view(b1).data(), int(b2.size()), std::string_view(b2).data()); return 1; }
#endif
      if (e1 || e2 || !e3) { printf("parse failed: glaze %d simdjson %s yyjson %d\n%.300s\n", int(bool(e1)), error_message(e2), e3, d.c_str()); return 1; }
      (void)glz::write_json(x, s1); (void)glz::write_json(y, s2); (void)glz::write_json(z, s3);
      // glaze leaves escapes in string_views alone, so only compare documents without any.
      if (d.find('\\') != std::string::npos) skipped++; else if (s1 != s2 || s1 != s3) { printf("results differ\n%s\n%s\n%s\n", s1.c_str(), s2.c_str(), s3.c_str()); return 1; }
    }
    if (cold()) {
      std::vector<std::string> few;
      for (size_t i = 0; i < n; i += (n + 399) / 400) few.push_back(docs[i]);
      docs = few; n = docs.size(); bytes = 0;
      for (auto &d : docs) { bytes += d.size(); d.reserve(d.size() + SIMDJSON_PADDING); }
    }
    auto ready = [&](size_t i) { before(docs[i]); };
    struct Row { const char *name; Samples best; };
    std::vector<Row> rows = {{"glaze", Samples(n)}, {"glaze (minified)", Samples(n)}, {ARENA ? "simdjson (arena)" : "simdjson on-demand", Samples(n)}, {"yyjson", Samples(n)}, {"simdjson (reflection)", Samples(n)}};
    for (int r = 0; r < rounds; r++) {
      if (!ARENA && wanted(rows[0].name)) rows[0].best.pass_after(ready, [&](size_t i) { Doc v{}; if (glz::read<read_opts>(v, docs[i])) abort(); keep(v); });
      if (!ARENA && compact && wanted(rows[1].name)) rows[1].best.pass_after(ready, [&](size_t i) { Doc v{}; if (glz::read<read_min>(v, docs[i])) abort(); keep(v); });
      if (wanted(rows[2].name)) rows[2].best.pass_after(ready, [&](size_t i) { arena_reset(); Doc v{}; if (sj_read(docs[i], v)) abort(); keep(v); });
      if (!ARENA && wanted(rows[3].name)) rows[3].best.pass_after(ready, [&](size_t i) { Doc v{}; if (!yy_read(docs[i], v)) abort(); keep(v); });
#if SIMDJSON_STATIC_REFLECTION
      if (!ARENA && wanted(rows[4].name)) rows[4].best.pass_after(ready, [&](size_t i) { Doc v{}; if (rf_read(docs[i], v)) abort(); keep(v); });
#endif
    }
    auto show = [&](const char *what, std::vector<Row> &rows, size_t bytes) {
      printf("\n%s %s  (%zu docs, %zu B avg)\n", what, path, n, bytes / n);
      for (auto &r : rows) { if (r.best.docs[0].empty()) continue; double m = r.best.ns(); printf("  %-22s %9.0f ns/doc  %6.2f GB/s\n", r.name, m, double(bytes) / double(n) / m); }
    };
    show("PARSE", rows, bytes);
    if (ARENA || cold()) return 0;

    std::vector<Doc> vals(n);
    for (size_t i = 0; i < n; i++) if (compact ? glz::read<read_min>(vals[i], scratch[i]) : glz::read<read_opts>(vals[i], scratch[i])) abort();
    std::string buf; string_builder sb(1 << 16); size_t out = 0;
    for (auto &v : vals) { sb.clear(); sj::write(sb, v); std::string_view w; if (sb.view().get(w)) abort(); out += w.size(); }
    std::vector<Row> wr = {{"glaze", Samples(n)}, {"simdjson builder", Samples(n)}, {"simdjson (reflection)", Samples(n)}};
    for (int r = 0; r < rounds; r++) {
      if (wanted(wr[0].name)) wr[0].best.pass([&](size_t i) { (void)glz::write_json(vals[i], buf); keep(buf); });
      if (wanted(wr[1].name)) wr[1].best.pass([&](size_t i) { sb.clear(); sj::write(sb, vals[i]); std::string_view w; if (sb.view().get(w)) abort(); keep(w); });
#if SIMDJSON_STATIC_REFLECTION
      if (wanted(wr[2].name)) wr[2].best.pass([&](size_t i) { sb.clear(); sb << vals[i]; std::string_view w; if (sb.view().get(w)) abort(); keep(w); });
#endif
    }
    show("WRITE", wr, out);
  }
  return 0;
}
static int rounds() { return getenv("ROUNDS") ? atoi(getenv("ROUNDS")) : 15; }
