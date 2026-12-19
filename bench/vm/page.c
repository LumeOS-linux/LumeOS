// bench/vm/page.c: Chromium-like slow-reflow test window.
// After delay1_ms it commits the new size with old layout + #e5e5e5 fill;
// after delay2_ms it commits the reflowed page.
// Usage: page <delay1_ms> <delay2_ms> <title> [width height]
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
static int delay1_ms, delay2_ms;
static int W = 500, H = 360, pw, ph, VW, VH;
static uint32_t serial_pending;
static double due_ms = -1, reflow_ms = -1;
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

static uint32_t page_pixel(int x, int y, int lw, int lh) {
  if (x >= lw || y >= lh) return 0xffe5e5e5u;
  int side = lw / 5;
  if (x < side) return (y % 24 >= 8 && y % 24 < 14 && x > 12 && x < side - 20 && (x / 3) % 4) ? 0xff404040u : 0xfff2f2f4u;
  int col = (lw - side) * 6 / 10, x0 = side + ((lw - side) - col) / 2;
  if (y > lh - 70 && y < lh - 20 && x > x0 && x < x0 + col)
    return (y < lh - 68 || y > lh - 23 || x < x0 + 3 || x > x0 + col - 3) ? 0xff2060c0u : 0xffffffffu;
  if (x >= x0 && x < x0 + col && y > 20 && y < lh - 90 && y % 20 >= 6 && y % 20 < 14) {
    int line = y / 20;
    unsigned k = (unsigned)(x - x0) / 4u + (unsigned)line * 131u;
    if (((k * 2654435761u) >> 28) % 5 < 3 && (x - x0) < col - (line * 37) % 120) return 0xff101010u;
  }
  return 0xffffffffu;
}

static void paint(int lw, int lh) {
  size_t sz = (size_t)W * H * 4;
  int fd = memfd_create("pg", 0);
  if (fd < 0 || ftruncate(fd, (off_t)sz) != 0) exit(1);
  uint32_t *p = mmap(NULL, sz, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
  for (int y = 0; y < H; y++)
    for (int x = 0; x < W; x++)
      p[(size_t)y * W + x] = page_pixel(x, y, lw, lh);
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
  if (due_ms < 0) due_ms = now_ms() + delay1_ms;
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
  delay1_ms = atoi(argv[1]);
  delay2_ms = atoi(argv[2]);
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
    double q = due_ms < 0 ? reflow_ms : (reflow_ms < 0 ? due_ms : (due_ms < reflow_ms ? due_ms : reflow_ms));
    if (q >= 0) {
      double rem = q - now_ms();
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
      if (!VW || !delay2_ms || (VW == W && VH == H)) {
        VW = W;
        VH = H;
        reflow_ms = -1;
      } else {
        reflow_ms = now_ms() + delay2_ms;
      }
      paint(VW, VH);
    }
    if (reflow_ms >= 0 && now_ms() >= reflow_ms) {
      reflow_ms = -1;
      VW = W;
      VH = H;
      paint(W, H);
    }
  }
  return 0;
}
