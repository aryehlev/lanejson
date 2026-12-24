// What all C++ benchmarks need before the types: readers and writers for plain
// values, and declarations of those for containers.
#pragma once
#include <algorithm>
#include <array>
#include <charconv>
#include <chrono>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <iterator>
#include <map>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <variant>
#include <vector>

#include "glaze/glaze.hpp"
#include "simdjson.h"
#include "yyjson.h"

// What simdjson's reflection needs to know about fields. (Before C++26 there is none.)
#if SIMDJSON_STATIC_REFLECTION
#define RENAME(key) [[= simdjson::rename<key>]]
#define OPTIONAL [[= simdjson::skip_serializing_if<simdjson::is_none>]]
#define LIST [[= simdjson::default_value, = simdjson::skip_serializing_if<simdjson::is_empty>]]
#define ABSENT [[= simdjson::default_value]]
// Without a constructor, a struct that begins with a string_view could be made from one,
// and then simdjson can't decide how to read it.
#define CONSTRUCTOR(name) name() = default;
#else
#define RENAME(key)
#define OPTIONAL
#define LIST
#define ABSENT
#define CONSTRUCTOR(name)
#endif

#if ARENA
// Lists get memory that is only given back all at once, before the next message.
inline char arena[1 << 22];
inline char *arena_next = arena;
inline void arena_reset() { arena_next = arena; }
template <class T> struct Allocator {
  using value_type = T;
  Allocator() = default;
  template <class U> Allocator(const Allocator<U> &) {}
  T *allocate(size_t n) {
    char *p = reinterpret_cast<char *>((reinterpret_cast<uintptr_t>(arena_next) + alignof(T) - 1) & -alignof(T));
    arena_next = p + n * sizeof(T);
    if (arena_next > arena + sizeof arena) abort();
    return reinterpret_cast<T *>(p);
  }
  void deallocate(T *p, size_t n) { if (reinterpret_cast<char *>(p + n) == arena_next) arena_next = reinterpret_cast<char *>(p); }
  template <class U> bool operator==(const Allocator<U> &) const { return true; }
};
template <class T> using List = std::vector<T, Allocator<T>>;
#else
#define ARENA 0
inline void arena_reset() {}
template <class T> using List = std::vector<T>;
#endif

using namespace simdjson;
using simdjson::builder::string_builder;
#define TRY(x) do { auto e_ = (x); if (simdjson_unlikely(e_)) return e_; } while (0)

namespace sj {
template <class T> static error_code read(ondemand::value v, T &o);
inline error_code read(ondemand::value v, std::string_view &o) { return v.get_string().get(o); }
inline error_code read(ondemand::value v, double &o) { return v.get_double().get(o); }
template <std::unsigned_integral T> inline error_code read(ondemand::value v, T &o) {
  uint64_t x; TRY(v.get_uint64().get(x));
  if (x > std::numeric_limits<T>::max()) return NUMBER_OUT_OF_RANGE;
  o = T(x); return SUCCESS;
}
template <std::signed_integral T> inline error_code read(ondemand::value v, T &o) {
  int64_t x; TRY(v.get_int64().get(x));
  if (x > std::numeric_limits<T>::max() || x < std::numeric_limits<T>::min()) return NUMBER_OUT_OF_RANGE;
  o = T(x); return SUCCESS;
}
template <class T> concept Struct = std::is_class_v<T> && !std::is_same_v<T, std::string_view>;
template <Struct T> inline void put(string_builder &b, const T &v);
}
namespace sj {
template <class T> static error_code get(ondemand::value v, T &o);
template <class T> static error_code get(ondemand::value v, std::optional<T> &o);
template <class T> static error_code get(ondemand::value v, List<T> &o);
template <class T> static void put(string_builder &b, const List<T> &v);
inline void put(string_builder &b, std::string_view v) { b.escape_and_append_with_quotes(v); }
inline void put(string_builder &b, double v) { b.append(v); }
template <std::integral T> inline void put(string_builder &b, T v) { b.append(v); }
}
namespace yy {
template <class T> static bool get(yyjson_val *v, T &o);
template <class T> static bool get(yyjson_val *v, std::optional<T> &o);
template <class T> static bool get(yyjson_val *v, List<T> &o);
inline bool read(yyjson_val *v, std::string_view &o) { if (!yyjson_is_str(v)) return false; o = {unsafe_yyjson_get_str(v), unsafe_yyjson_get_len(v)}; return true; }
inline bool read(yyjson_val *v, double &o) { if (!yyjson_is_num(v)) return false; o = yyjson_get_num(v); return true; }
template <std::unsigned_integral T> inline bool read(yyjson_val *v, T &o) { if (!yyjson_is_uint(v)) return false; uint64_t x = unsafe_yyjson_get_uint(v); o = T(x); return x <= std::numeric_limits<T>::max(); }
template <std::signed_integral T> inline bool read(yyjson_val *v, T &o) { if (!yyjson_is_int(v)) return false; int64_t x = unsafe_yyjson_get_sint(v); o = T(x); return x <= std::numeric_limits<T>::max() && x >= std::numeric_limits<T>::min(); }
}
