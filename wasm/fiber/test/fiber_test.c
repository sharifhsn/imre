/* imre_fiber conformance test (backend-independent). Prints PASS/FAIL lines. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#define IMPORT(name) __attribute__((import_module("imre_fiber"), import_name(#name)))
IMPORT(new) int32_t fib_new(int64_t arg, int64_t stack, int64_t size);

/* Every fiber gets its own region (shadow stack, and Asyncify's save area). */
static int32_t spawn_sized(int64_t arg, size_t size) {
  return fib_new(arg, (int64_t)(uintptr_t)malloc(size), (int64_t)size);
}
static int32_t spawn(int64_t arg) { return spawn_sized(arg, 16384); }
IMPORT(resume) int64_t fib_resume(int32_t id, int64_t value);
IMPORT(done) int32_t fib_done(int32_t id);
IMPORT(suspend) int64_t fib_suspend(int64_t value);
IMPORT(drop) void fib_drop(int32_t id);

/* arg selects the body: low byte = kind, rest = parameter. */
static int64_t deep(int depth, int64_t v) {
  return depth == 0 ? fib_suspend(v) : deep(depth - 1, v) + 0;
}

static int64_t counter(int64_t n) { /* yields 0..n-1 then returns -1 */
  for (int64_t i = 0; i < n; i++) fib_suspend(i);
  return -1;
}

static int64_t echo(int64_t first) { /* returns sum of received values */
  int64_t sum = first, v;
  while ((v = fib_suspend(sum)) != 0) sum += v;
  return sum;
}

static int64_t outer(int64_t n) { /* nests an inner counter, re-yields its values * 10 */
  int32_t inner = spawn((n << 8) | 1);
  int64_t total = 0;
  for (;;) {
    int64_t v = fib_resume(inner, 0);
    if (fib_done(inner)) break;
    total += v;
    fib_suspend(v * 10);
  }
  fib_drop(inner);
  return total;
}

/* Keeps an address-taken buffer (on the shadow stack) alive across suspends. */
static int64_t framed(int64_t seed) {
  volatile int64_t buf[64];
  for (int i = 0; i < 64; i++) buf[i] = seed + i;
  int64_t *escape = (int64_t *)buf;
  __asm__ volatile("" : : "r"(escape) : "memory");
  for (int round = 0; round < 4; round++) {
    char scratch[256];
    snprintf(scratch, sizeof scratch, "%lld", (long long)buf[round]);
    fib_suspend(atoll(scratch));
  }
  int64_t sum = 0;
  for (int i = 0; i < 64; i++) sum += buf[i];
  return sum;
}

__attribute__((export_name("imre_fiber_entry"))) int64_t imre_fiber_entry(int64_t arg) {
  int64_t p = arg >> 8;
  switch (arg & 0xff) {
  case 1: return counter(p);
  case 2: return echo(p);
  case 3: return outer(p);
  case 4: return deep((int)p, 7) + 1;
  case 5: return framed(p);
  }
  abort();
}

static int fails;
#define CHECK(c, what) do { if (c) printf("PASS %s\n", what); else { printf("FAIL %s\n", what); fails++; } } while (0)

int main(void) {
  /* simple yield/return */
  int32_t c = spawn((3 << 8) | 1);
  int ok = fib_resume(c, 0) == 0 && !fib_done(c) && fib_resume(c, 0) == 1 &&
           fib_resume(c, 0) == 2 && fib_resume(c, 0) == -1 && fib_done(c);
  fib_drop(c);
  CHECK(ok, "counter yields then returns");

  /* values flow both ways; first resume passes arg */
  int32_t e = spawn((5 << 8) | 2);
  ok = fib_resume(e, 999) == 5 && fib_resume(e, 10) == 15 && fib_resume(e, 1) == 16 &&
       fib_resume(e, 0) == 16 && fib_done(e);
  fib_drop(e);
  CHECK(ok, "resume values reach suspend; first resume gets arg");

  /* nesting: inner suspend returns to outer, not root */
  int32_t o = spawn((4 << 8) | 3);
  int64_t seen = 0, r;
  for (;;) { r = fib_resume(o, 0); if (fib_done(o)) break; seen += r; }
  fib_drop(o);
  CHECK(seen == 60 && r == 6, "nested fibers yield to their own resumer");

  /* suspend 2000 frames deep */
  int32_t d = spawn_sized((2000 << 8) | 4, 4 << 20);
  ok = fib_resume(d, 0) == 7 && fib_resume(d, 41) == 42 && fib_done(d);
  fib_drop(d);
  CHECK(ok, "suspend from 2000 frames deep");

  /* 10,000 live fibers, interleaved, ids reused after drop */
  enum { N = 10000 };
  static int32_t ids[N];
  for (int i = 0; i < N; i++) ids[i] = spawn((3 << 8) | 1);
  ok = 1;
  for (int round = 0; round < 3; round++)
    for (int i = N - 1; i >= 0; i--) ok &= fib_resume(ids[i], 0) == round;
  for (int i = 0; i < N; i++) { ok &= fib_resume(ids[i], 0) == -1 && fib_done(ids[i]); fib_drop(ids[i]); }
  CHECK(ok, "10000 interleaved fibers");

  /* dropping an unfinished fiber */
  int32_t u = spawn((100 << 8) | 1);
  fib_resume(u, 0);
  fib_drop(u);
  CHECK(1, "drop unfinished fiber");

  /* own shadow stacks: interleaved fibers keep address-taken locals */
  int32_t a = spawn((1000 << 8) | 5);
  int32_t b = spawn((5000 << 8) | 5);
  ok = 1;
  for (int round = 0; round < 4; round++) {
    char mine[64];
    snprintf(mine, sizeof mine, "root%d", round);
    ok &= fib_resume(a, 0) == 1000 + round && fib_resume(b, 0) == 5000 + round;
    ok &= mine[4] == '0' + round;
  }
  ok &= fib_resume(b, 0) == 64 * 5000 + 2016 && fib_resume(a, 0) == 64 * 1000 + 2016;
  ok &= fib_done(a) && fib_done(b);
  fib_drop(a);
  fib_drop(b);
  CHECK(ok, "own shadow stacks survive interleaving");

  printf("%s\n", fails ? "FAILED" : "ALL PASS");
  return fails != 0;
}
