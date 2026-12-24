// The strongest C++ libraries on twitter.json and citm_catalog.json, with the types
// of serde-rs/json-benchmark.
#include "head.hpp"
#include <mimalloc-new-delete.h>

#if SIMDJSON_STATIC_REFLECTION
// Types that simdjson's generated code can handle by itself. Less work for it, as
// numbers in strings stay strings.
using Null = std::optional<bool>;
using Empty = std::vector<uint32_t>;
template <class T> using NumStr = std::string_view;
using Color = std::string_view;
using NumKey = std::string_view;
#else
/// Always `null`.
using Null = std::monostate;
/// An array that is always empty.
struct Empty {};
/// A number written as a string.
template <class T> struct NumStr { T v; };
/// Six hex digits.
struct Color { uint32_t v; };
using NumKey = uint32_t;
#endif

template <class T> static bool digits(std::string_view s, T &o, int base = 10) {
  auto r = std::from_chars(s.data(), s.data() + s.size(), o, base);
  return r.ec == std::errc() && r.ptr == s.data() + s.size() && !s.empty();
}
#if !SIMDJSON_STATIC_REFLECTION
static inline std::array<char, 8> hex(Color c) {
  std::array<char, 8> t; t[0] = t[7] = '"';
  for (int i = 0; i < 6; i++) t[i + 1] = "0123456789ABCDEF"[c.v >> (20 - 4 * i) & 15];
  return t;
}

namespace glz {
template <class T> struct from<JSON, NumStr<T>> {
  template <auto Opts> static void op(auto &&o, is_context auto &&ctx, auto &&it, auto &&end) {
    std::string_view s; parse<JSON>::op<Opts>(s, ctx, it, end);
    if (!bool(ctx.error) && !digits(s, o.v)) ctx.error = error_code::parse_number_failure;
  }
};
template <class T> struct to<JSON, NumStr<T>> {
  template <auto Opts> static void op(auto &&o, is_context auto &&ctx, auto &&b, auto &&ix) {
    char t[24]; t[0] = '"'; auto r = std::to_chars(t + 1, t + 23, o.v); *r.ptr++ = '"';
    serialize<JSON>::op<Opts>(raw_json_view{std::string_view(t, r.ptr - t)}, ctx, b, ix);
  }
};
template <> struct from<JSON, Color> {
  template <auto Opts> static void op(auto &&o, is_context auto &&ctx, auto &&it, auto &&end) {
    std::string_view s; parse<JSON>::op<Opts>(s, ctx, it, end);
    if (!bool(ctx.error) && !digits(s, o.v, 16)) ctx.error = error_code::parse_number_failure;
  }
};
template <> struct to<JSON, Color> {
  template <auto Opts> static void op(auto &&o, is_context auto &&ctx, auto &&b, auto &&ix) {
    auto t = hex(o); serialize<JSON>::op<Opts>(raw_json_view{std::string_view(t.data(), 8)}, ctx, b, ix);
  }
};
template <> struct from<JSON, Empty> {
  template <auto Opts> static void op(auto &&, is_context auto &&ctx, auto &&it, auto &&end) {
    std::vector<int> v; parse<JSON>::op<Opts>(v, ctx, it, end);
    if (!v.empty()) ctx.error = error_code::syntax_error;
  }
};
template <> struct to<JSON, Empty> {
  template <auto Opts> static void op(auto &&, is_context auto &&ctx, auto &&b, auto &&ix) { serialize<JSON>::op<Opts>(raw_json_view{std::string_view("[]")}, ctx, b, ix); }
};
}
#endif
#include "std_gen.hpp"

template <class T> concept Enum = std::is_enum_v<T>;
namespace sj {
#if !SIMDJSON_STATIC_REFLECTION
inline error_code read(ondemand::value v, Null &) { bool n; TRY(v.is_null().get(n)); return n ? SUCCESS : INCORRECT_TYPE; }
#endif
inline error_code read(ondemand::value v, bool &o) { return v.get_bool().get(o); }
inline error_code read(ondemand::value v, float &o) { double x; TRY(v.get_double().get(x)); o = float(x); return SUCCESS; }
inline error_code read(ondemand::value v, std::string &o) { std::string_view s; TRY(v.get_string().get(s)); o.assign(s); return SUCCESS; }
#if !SIMDJSON_STATIC_REFLECTION
inline error_code read(ondemand::value v, Empty &) { ondemand::array a; TRY(v.get_array().get(a)); bool e; TRY(a.is_empty().get(e)); return e ? SUCCESS : INCORRECT_TYPE; }
template <class T> inline error_code read(ondemand::value v, NumStr<T> &o) {
  uint64_t x; TRY(v.get_uint64_in_string().get(x));
  o.v = T(x); return x > std::numeric_limits<T>::max() ? NUMBER_OUT_OF_RANGE : SUCCESS;
}
inline error_code read(ondemand::value v, Color &o) { std::string_view s; TRY(v.get_string().get(s)); return digits(s, o.v, 16) ? SUCCESS : INCORRECT_TYPE; }
#endif
template <Enum T> inline error_code read(ondemand::value v, T &o) { std::string_view s; TRY(v.get_string().get(s)); return parse_enum(s, o) ? SUCCESS : INCORRECT_TYPE; }
inline error_code read(ondemand::value v, std::array<uint8_t, 2> &o) {
  ondemand::array a; TRY(v.get_array().get(a)); size_t n = 0;
  for (auto r : a) { ondemand::value x; TRY(std::move(r).get(x)); if (n == 2) return INCORRECT_TYPE; TRY(read(x, o[n++])); }
  return n == 2 ? SUCCESS : INCORRECT_TYPE;
}
template <class T> static error_code get(ondemand::value v, std::unique_ptr<T> &o) {
  bool n; TRY(v.is_null().get(n)); if (n) return SUCCESS;
  o = std::make_unique<T>(); return read(v, *o);
}
inline bool key(std::string_view s, uint32_t &o) { return digits(s, o); }
inline bool key(std::string_view s, std::string_view &o) { o = s; return true; }
template <class K, class T> static error_code get(ondemand::value v, std::map<K, T> &o) {
  ondemand::object a; TRY(v.get_object().get(a));
  for (auto r : a) {
    ondemand::field f; TRY(std::move(r).get(f));
    std::string_view s; TRY(f.unescaped_key().get(s)); K k; if (!key(s, k)) return INCORRECT_TYPE;
    TRY(get(f.value(), o[k]));
  }
  return SUCCESS;
}
template <class T> inline error_code read(ondemand::value v, std::vector<T> &o) { return get(v, o); }
#if !SIMDJSON_STATIC_REFLECTION
inline void put(string_builder &b, Null) { b.append_null(); }
#endif
inline void put(string_builder &b, bool v) { b.append(v); }
inline void put(string_builder &b, float v) { char t[32]; auto r = std::to_chars(t, t + 32, v); b.append_raw(std::string_view(t, r.ptr - t)); }
inline void put(string_builder &b, const std::string &v) { b.escape_and_append_with_quotes(std::string_view(v)); }
#if !SIMDJSON_STATIC_REFLECTION
inline void put(string_builder &b, Empty) { b.append_raw(std::string_view("[]")); }
template <class T> inline void put(string_builder &b, NumStr<T> v) { b.append('"'); b.append(v.v); b.append('"'); }
inline void put(string_builder &b, Color v) { auto t = hex(v); b.append_raw(std::string_view(t.data(), 8)); }
#endif
template <Enum T> inline void put(string_builder &b, T v) { b.append('"'); b.append_raw(enum_name(v)); b.append('"'); }
inline void put(string_builder &b, std::array<uint8_t, 2> v) { b.start_array(); b.append(v[0]); b.append_comma(); b.append(v[1]); b.end_array(); }
template <class T> static void put(string_builder &b, const std::optional<T> &v) { if (v) put(b, *v); else b.append_null(); }
template <class T> static void put(string_builder &b, const std::unique_ptr<T> &v) { if (v) put(b, *v); else b.append_null(); }
inline void put_key(string_builder &b, uint32_t k) { b.append('"'); b.append(k); b.append('"'); }
inline void put_key(string_builder &b, std::string_view k) { b.escape_and_append_with_quotes(k); }
template <class K, class T> static void put(string_builder &b, const std::map<K, T> &v) {
  b.start_object(); bool first = true;
  for (auto &[k, x] : v) { if (!first) b.append_comma(); first = false; put_key(b, k); b.append_colon(); put(b, x); }
  b.end_object();
}
}
namespace yy {
#if !SIMDJSON_STATIC_REFLECTION
inline bool read(yyjson_val *v, Null &) { return yyjson_is_null(v); }
#endif
inline bool read(yyjson_val *v, bool &o) { o = yyjson_get_bool(v); return yyjson_is_bool(v); }
inline bool read(yyjson_val *v, float &o) { o = float(yyjson_get_num(v)); return yyjson_is_num(v); }
inline bool read(yyjson_val *v, std::string &o) { if (!yyjson_is_str(v)) return false; o.assign(unsafe_yyjson_get_str(v), unsafe_yyjson_get_len(v)); return true; }
#if !SIMDJSON_STATIC_REFLECTION
inline bool read(yyjson_val *v, Empty &) { return yyjson_is_arr(v) && yyjson_arr_size(v) == 0; }
template <class T> inline bool read(yyjson_val *v, NumStr<T> &o) { std::string_view s; return read(v, s) && digits(s, o.v); }
inline bool read(yyjson_val *v, Color &o) { std::string_view s; return read(v, s) && digits(s, o.v, 16); }
#endif
template <Enum T> inline bool read(yyjson_val *v, T &o) { std::string_view s; return read(v, s) && parse_enum(s, o); }
inline bool read(yyjson_val *v, std::array<uint8_t, 2> &o) { return yyjson_arr_size(v) == 2 && read(yyjson_arr_get(v, 0), o[0]) && read(yyjson_arr_get(v, 1), o[1]); }
template <class T> static bool get(yyjson_val *v, std::unique_ptr<T> &o) { if (yyjson_is_null(v)) return true; o = std::make_unique<T>(); return read(v, *o); }
template <class T> inline bool read(yyjson_val *v, std::vector<T> &o) { return get(v, o); }
inline bool key(std::string_view s, uint32_t &o) { return digits(s, o); }
inline bool key(std::string_view s, std::string_view &o) { o = s; return true; }
template <class K, class T> static bool get(yyjson_val *v, std::map<K, T> &o) {
  if (!yyjson_is_obj(v)) return false;
  yyjson_obj_iter it = yyjson_obj_iter_with(v);
  while (yyjson_val *kv = yyjson_obj_iter_next(&it)) {
    K k; if (!key(std::string_view(unsafe_yyjson_get_str(kv), unsafe_yyjson_get_len(kv)), k)) return false;
    if (!get(yyjson_obj_iter_get_val(kv), o[k])) return false;
  }
  return true;
}
}
#include "std_twitter_impl.hpp"
#include "std_citm_catalog_impl.hpp"
#if SIMDJSON_STATIC_REFLECTION
namespace simdjson {
template <class T> requires std::is_same_v<T, std::array<uint8_t, 2>>
error_code tag_invoke(deserialize_tag, ondemand::value &v, T &o) noexcept { return sj::read(v, o); }
}
#endif
#include "tail.hpp"

int main(int argc, char **argv) {
  for (int a = 1; a < argc; a++) {
    bool citm = std::string_view(argv[a]).find("citm") != std::string_view::npos;
    if (int e = citm ? compare<CitmCatalog>(argv[a], true, rounds()) : compare<Twitter>(argv[a], true, rounds())) return e;
  }
}
