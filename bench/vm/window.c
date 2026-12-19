// bench/vm/window.c: solid RGB Wayland test window with optional configure ack delay.
// Usage: window <RRGGBB> <delay_ms> <title> [width height]
#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include "xdg-shell.h"
#include "xdg-decoration.h"

static struct wl_compositor *comp;
static struct wl_shm *shm;
static struct xdg_wm_base *wm;
static struct zxdg_decoration_manager_v1 *deco;
static struct wl_surface *surf;
static struct xdg_surface *xs;
static uint32_t color_rgb;
static int delay_ms;
static int W = 500, H = 360, pw, ph;
static uint32_t serial_pending;
static double due_ms = -1;
static int done;

static double now_ms(void) {
  struct timespec t;
  clock_gettime(CLOCK_MONOTONIC, &t);
  return t.tv_sec * 1e3 + t.tv_nsec / 1e6;
}

static void buf_release(void *d, struct wl_buffer *b) {
  uintptr_t *u = d;
  munmap((void *)u[1], (size_t)u[2]);
  free(u);
  wl_buffer_destroy(b);
}
static const struct wl_buffer_listener bl = {buf_release};

static void paint(void) {
  if (getenv("CHANGE_CONTENT") || getenv("MUDA")) color_rgb ^= 0x00ff00u;
  size_t sz = (size_t)W * H * 4;
  int fd = memfd_create("win", 0);
  if (fd < 0 || ftruncate(fd, (off_t)sz) != 0) exit(1);
  uint32_t *p = mmap(NULL, sz, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
  for (int y = 0; y < H; y++)
    for (int x = 0; x < W; x++)
      p[(size_t)y * W + x] = 0xff000000u | color_rgb;
  // White 2px ruler marks every 40px to reveal scaling distortion.
  for (int y = 20; y < 30 && y < H; y++)
    for (int x = 0; x < W; x++)
      if (x % 40 < 2) p[(size_t)y * W + x] = 0xffffffffu;
  struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, (int32_t)sz);
  struct wl_buffer *b = wl_shm_pool_create_buffer(pool, 0, W, H, W * 4, WL_SHM_FORMAT_XRGB8888);
  wl_shm_pool_destroy(pool);
  close(fd);
  uintptr_t *u = malloc(3 * sizeof(*u));
  u[0] = 0;
  u[1] = (uintptr_t)p;
  u[2] = sz;
  wl_buffer_add_listener(b, &bl, u);
  wl_surface_attach(surf, b, 0, 0);
  wl_surface_damage_buffer(surf, 0, 0, W, H);
  wl_surface_commit(surf);
}

static void xsc(void *d, struct xdg_surface *s, uint32_t serial) {
  serial_pending = serial;
  if (due_ms < 0) due_ms = now_ms() + delay_ms;
}
static const struct xdg_surface_listener xl = {xsc};

static void tc(void *d, struct xdg_toplevel *t, int32_t w, int32_t h, struct wl_array *s) {
  pw = w;
  ph = h;
}
static void tcl(void *d, struct xdg_toplevel *t) { done = 1; }
static void tb(void *d, struct xdg_toplevel *t, int32_t w, int32_t h) {}
static void twc(void *d, struct xdg_toplevel *t, struct wl_array *c) {}
static const struct xdg_toplevel_listener tl = {tc, tcl, tb, twc};

static void ping(void *d, struct xdg_wm_base *b, uint32_t s) { xdg_wm_base_pong(b, s); }
static const struct xdg_wm_base_listener wl_base = {ping};

static void reg_add(void *d, struct wl_registry *r, uint32_t n, const char *i, uint32_t v) {
  if (!strcmp(i, "wl_compositor"))
    comp = wl_registry_bind(r, n, &wl_compositor_interface, 4);
  else if (!strcmp(i, "wl_shm"))
    shm = wl_registry_bind(r, n, &wl_shm_interface, 1);
  else if (!strcmp(i, "xdg_wm_base")) {
    wm = wl_registry_bind(r, n, &xdg_wm_base_interface, v < 5 ? v : 5);
    xdg_wm_base_add_listener(wm, &wl_base, NULL);
  } else if (!strcmp(i, "zxdg_decoration_manager_v1"))
    deco = wl_registry_bind(r, n, &zxdg_decoration_manager_v1_interface, 1);
}
static void reg_rem(void *d, struct wl_registry *r, uint32_t n) {}
static const struct wl_registry_listener rl = {reg_add, reg_rem};

int main(int argc, char **argv) {
  if (argc < 4) return 2;
  color_rgb = (uint32_t)strtoul(argv[1], NULL, 16);
  delay_ms = atoi(argv[2]);
  if (argc > 5) {
    W = atoi(argv[4]);
    H = atoi(argv[5]);
  }
  struct wl_display *d = wl_display_connect(NULL);
  if (!d) return 1;
  struct wl_registry *r = wl_display_get_registry(d);
  wl_registry_add_listener(r, &rl, NULL);
  wl_display_roundtrip(d);

  surf = wl_compositor_create_surface(comp);
  xs = xdg_wm_base_get_xdg_surface(wm, surf);
  xdg_surface_add_listener(xs, &xl, NULL);
  struct xdg_toplevel *t = xdg_surface_get_toplevel(xs);
  xdg_toplevel_add_listener(t, &tl, NULL);
  xdg_toplevel_set_title(t, argv[3]);
  char id[64];
  snprintf(id, sizeof(id), "bench.%s", argv[3]);
  xdg_toplevel_set_app_id(t, id);
  if (deco) {
    zxdg_toplevel_decoration_v1_set_mode(
        zxdg_decoration_manager_v1_get_toplevel_decoration(deco, t),
        ZXDG_TOPLEVEL_DECORATION_V1_MODE_SERVER_SIDE);
  }
  wl_surface_commit(surf);

  int first = 1;
  while (!done) {
    while (wl_display_prepare_read(d)) wl_display_dispatch_pending(d);
    wl_display_flush(d);
    int to = -1;
    if (due_ms >= 0) {
      double rem = due_ms - now_ms();
      to = rem <= 0 ? 0 : (int)(rem + 0.999);
    }
    if (first && due_ms >= 0) to = 0;
    struct pollfd p = {wl_display_get_fd(d), POLLIN, 0};
    if (poll(&p, 1, to) > 0) wl_display_read_events(d);
    else wl_display_cancel_read(d);
    wl_display_dispatch_pending(d);
    if (due_ms >= 0 && (first || now_ms() >= due_ms)) {
      due_ms = -1;
      first = 0;
      if (pw > 0 && ph > 0) {
        W = pw;
        H = ph;
      }
      xdg_surface_ack_configure(xs, serial_pending);
      paint();
    }
  }
  return 0;
}
