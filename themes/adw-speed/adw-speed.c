/*
 * adw-speed — accelerate libadwaita animations via LD_PRELOAD.
 *
 * Intercepts gdk_frame_clock_get_frame_time() only when the caller resides
 * inside libadwaita-1.so, scaling elapsed frame time by ADW_SPEED while
 * returning real timestamps to GTK and applications.
 *
 * Env:
 *   ADW_SPEED       speed multiplier (default: 2; <= 0 or invalid disables)
 *   ADW_SPEED_DEBUG log debug info to stderr when set
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <link.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct _GdkFrameClock GdkFrameClock;
typedef int64_t (*frame_time_fn) (GdkFrameClock *);

static frame_time_fn real_frame_time;
static double speed = 2.0;
static int debug;
static uintptr_t adw_lo, adw_hi;
static unsigned misses;
static int64_t base = -1;
static unsigned long hits;

static int
find_adw (struct dl_phdr_info *info, size_t size, void *data)
{
  (void) size; (void) data;
  if (!info->dlpi_name || !strstr (info->dlpi_name, "libadwaita-1.so"))
    return 0;
  for (int i = 0; i < info->dlpi_phnum; i++) {
    const ElfW(Phdr) *ph = &info->dlpi_phdr[i];
    if (ph->p_type == PT_LOAD && (ph->p_flags & PF_X)) {
      uintptr_t lo = info->dlpi_addr + ph->p_vaddr;
      uintptr_t hi = lo + ph->p_memsz;
      __atomic_store_n (&adw_lo, lo, __ATOMIC_RELAXED);
      __atomic_store_n (&adw_hi, hi, __ATOMIC_RELEASE);
      if (debug)
        fprintf (stderr, "adw-speed: libadwaita at %#lx-%#lx (%s)\n",
                 (unsigned long) lo, (unsigned long) hi, info->dlpi_name);
      return 1;
    }
  }
  return 0;
}

__attribute__((constructor)) static void
init (void)
{
  const char *s = getenv ("ADW_SPEED");
  debug = getenv ("ADW_SPEED_DEBUG") != NULL;
  if (s) {
    char *end;
    double v = strtod (s, &end);
    speed = (end != s && v > 0) ? v : 1.0;
  }
  frame_time_fn fn = (frame_time_fn) dlsym (RTLD_NEXT, "gdk_frame_clock_get_frame_time");
  __atomic_store_n (&real_frame_time, fn, __ATOMIC_RELEASE);
  dl_iterate_phdr (find_adw, NULL);
  if (debug)
    fprintf (stderr, "adw-speed: ADW_SPEED=%g, real=%p\n", speed, (void *) fn);
}

int64_t
gdk_frame_clock_get_frame_time (GdkFrameClock *clock)
{
  frame_time_fn fn = __atomic_load_n (&real_frame_time, __ATOMIC_ACQUIRE);
  if (!fn) {
    fn = (frame_time_fn) dlsym (RTLD_NEXT, "gdk_frame_clock_get_frame_time");
    if (fn)
      __atomic_store_n (&real_frame_time, fn, __ATOMIC_RELEASE);
  }
  if (!fn) {
    if (debug)
      fprintf (stderr, "adw-speed: gdk_frame_clock_get_frame_time unavailable via RTLD_NEXT\n");
    return 0;
  }
  int64_t t = fn (clock);

  if (speed == 1.0)
    return t;

  uintptr_t ra = (uintptr_t) __builtin_return_address (0);
  /* Handle late dlopen() of libadwaita (Python/GJS apps). */
  uintptr_t hi = __atomic_load_n (&adw_hi, __ATOMIC_ACQUIRE);
  if (!hi && (__atomic_fetch_add (&misses, 1, __ATOMIC_RELAXED) % 256) == 0) {
    dl_iterate_phdr (find_adw, NULL);
    hi = __atomic_load_n (&adw_hi, __ATOMIC_ACQUIRE);
  }
  uintptr_t lo = __atomic_load_n (&adw_lo, __ATOMIC_RELAXED);
  if (ra < lo || ra >= hi)
    return t;

  int64_t b = __atomic_load_n (&base, __ATOMIC_RELAXED);
  if (b < 0) {
    int64_t expected = -1;
    if (__atomic_compare_exchange_n (&base, &expected, t, 0, __ATOMIC_RELAXED, __ATOMIC_RELAXED))
      b = t;
    else
      b = expected;
  }
  int64_t scaled = b + (int64_t) ((t - b) * speed);
  if (debug && (__atomic_fetch_add (&hits, 1, __ATOMIC_RELAXED) % 120) == 0)
    fprintf (stderr, "adw-speed: call %lu from libadwaita, real=%ld scaled=%ld\n",
             __atomic_load_n (&hits, __ATOMIC_RELAXED), (long) t, (long) scaled);
  return scaled;
}
