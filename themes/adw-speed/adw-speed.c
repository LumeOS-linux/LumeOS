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
      adw_lo = info->dlpi_addr + ph->p_vaddr;
      adw_hi = adw_lo + ph->p_memsz;
      if (debug)
        fprintf (stderr, "adw-speed: libadwaita at %#lx-%#lx (%s)\n",
                 (unsigned long) adw_lo, (unsigned long) adw_hi, info->dlpi_name);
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
  real_frame_time = (frame_time_fn) dlsym (RTLD_NEXT, "gdk_frame_clock_get_frame_time");
  dl_iterate_phdr (find_adw, NULL);
  if (debug)
    fprintf (stderr, "adw-speed: ADW_SPEED=%g, real=%p\n", speed, (void *) real_frame_time);
}

int64_t
gdk_frame_clock_get_frame_time (GdkFrameClock *clock)
{
  if (!real_frame_time)
    real_frame_time = (frame_time_fn) dlsym (RTLD_NEXT, "gdk_frame_clock_get_frame_time");
  int64_t t = real_frame_time (clock);

  if (speed == 1.0)
    return t;

  uintptr_t ra = (uintptr_t) __builtin_return_address (0);
  /* Handle late dlopen() of libadwaita (Python/GJS apps). */
  if (!adw_hi && (misses++ % 256) == 0)
    dl_iterate_phdr (find_adw, NULL);
  if (ra < adw_lo || ra >= adw_hi)
    return t;

  if (base < 0)
    base = t;
  if (debug && (hits++ % 120) == 0)
    fprintf (stderr, "adw-speed: call %lu from libadwaita, real=%ld scaled=%ld\n",
             hits, (long) t, (long) (base + (int64_t) ((t - base) * speed)));
  return base + (int64_t) ((t - base) * speed);
}
