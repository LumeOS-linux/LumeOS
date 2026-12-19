// bench/vm/frames.c: capture one record per screen frame via ext_image_copy_capture_v1.
// Usage: frames <duration_sec> <out.log> [--output <name>]
// Outputs one line per captured frame with presentation/receive monotonic timestamps,
// RGB window bounding boxes, frame-to-frame diff bounding box, diff pixel count, and
// fill-color (#e5e5e5) pixel count. Uses a small ring buffer (safe at 4K).
#define _GNU_SOURCE
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include "source.h"
#include "copy.h"

#define MAX_OUTS 8
#define NB 4

typedef struct {
  struct wl_output *out;
  char name[64];
  int w, h;
} OutInfo;

static struct wl_shm *shm;
static struct ext_output_image_capture_source_manager_v1 *sm;
static struct ext_image_copy_capture_manager_v1 *cm;
static struct ext_image_copy_capture_session_v1 *ses;
static OutInfo outs[MAX_OUTS];
static int n_outs;

static int W, H, ready, failed, ok;
static uint32_t fmt = 0xffffffff;
static double pres_ms;
static struct wl_buffer *buf[NB];
static uint32_t *px[NB];

static double now_ms(void) {
  struct timespec t;
  clock_gettime(CLOCK_MONOTONIC, &t);
  return t.tv_sec * 1e3 + t.tv_nsec / 1e6;
}

static void out_geom(void *d, struct wl_output *o, int32_t x, int32_t y, int32_t pw, int32_t ph,
                     int32_t sub, const char *mk, const char *md, int32_t tr) {}
static void out_mode(void *d, struct wl_output *o, uint32_t flags, int32_t w, int32_t h, int32_t r) {
  OutInfo *oi = d;
  if (flags & WL_OUTPUT_MODE_CURRENT) {
    oi->w = w;
    oi->h = h;
  }
}
static void out_done(void *d, struct wl_output *o) {}
static void out_scale(void *d, struct wl_output *o, int32_t f) {}
static void out_name(void *d, struct wl_output *o, const char *name) {
  OutInfo *oi = d;
  snprintf(oi->name, sizeof(oi->name), "%s", name ? name : "");
}
static void out_desc(void *d, struct wl_output *o, const char *desc) {}
static const struct wl_output_listener ol = {out_geom, out_mode, out_done, out_scale, out_name, out_desc};

static void reg_add(void *d, struct wl_registry *r, uint32_t n, const char *i, uint32_t v) {
  if (!strcmp(i, "wl_shm")) {
    shm = wl_registry_bind(r, n, &wl_shm_interface, 1);
  } else if (!strcmp(i, "wl_output") && n_outs < MAX_OUTS) {
    uint32_t ver = v >= 4 ? 4 : v;
    OutInfo *oi = &outs[n_outs++];
    memset(oi, 0, sizeof(*oi));
    oi->out = wl_registry_bind(r, n, &wl_output_interface, ver);
    wl_output_add_listener(oi->out, &ol, oi);
  } else if (!strcmp(i, "ext_output_image_capture_source_manager_v1")) {
    sm = wl_registry_bind(r, n, &ext_output_image_capture_source_manager_v1_interface, 1);
  } else if (!strcmp(i, "ext_image_copy_capture_manager_v1")) {
    cm = wl_registry_bind(r, n, &ext_image_copy_capture_manager_v1_interface, 1);
  }
}
static void reg_rem(void *d, struct wl_registry *r, uint32_t n) {}
static const struct wl_registry_listener rl = {reg_add, reg_rem};

static void s_size(void *d, struct ext_image_copy_capture_session_v1 *s, uint32_t w, uint32_t h) {
  W = (int)w;
  H = (int)h;
}
static void s_fmt(void *d, struct ext_image_copy_capture_session_v1 *s, uint32_t f) {
  if (f == 0 || f == 1) fmt = f == 1 ? 1 : (fmt == 1 ? 1 : 0);
}
static void s_dmabuf_dev(void *d, struct ext_image_copy_capture_session_v1 *s, struct wl_array *a) {}
static void s_dmabuf_fmt(void *d, struct ext_image_copy_capture_session_v1 *s, uint32_t f, struct wl_array *a) {}
static void s_done(void *d, struct ext_image_copy_capture_session_v1 *s) { ready = 1; }
static void s_stopped(void *d, struct ext_image_copy_capture_session_v1 *s) {
  fprintf(stderr, "capture session stopped\n");
  exit(2);
}
static const struct ext_image_copy_capture_session_v1_listener sl = {
  s_size, s_fmt, s_dmabuf_dev, s_dmabuf_fmt, s_done, s_stopped
};

static void f_transform(void *d, struct ext_image_copy_capture_frame_v1 *f, uint32_t t) {}
static void f_damage(void *d, struct ext_image_copy_capture_frame_v1 *f, int32_t x, int32_t y, int32_t w, int32_t h) {}
static void f_pres(void *d, struct ext_image_copy_capture_frame_v1 *f, uint32_t hi, uint32_t lo, uint32_t ns) {
  pres_ms = (double)(((uint64_t)hi << 32) | lo) * 1e3 + (double)ns / 1e6;
}
static void f_ready(void *d, struct ext_image_copy_capture_frame_v1 *f) { ok = 1; }
static void f_failed(void *d, struct ext_image_copy_capture_frame_v1 *f, uint32_t r) { failed = 1; }
static const struct ext_image_copy_capture_frame_v1_listener fl = {
  f_transform, f_damage, f_pres, f_ready, f_failed
};

static inline int classify_rgb(uint32_t p) {
  int r = (p >> 16) & 255, g = (p >> 8) & 255, b = p & 255;
  if (r > 50 && g * 3 < r && b * 3 < r) return 0;
  if (g > 50 && r * 3 < g && b * 3 < g) return 1;
  if (b > 50 && r * 3 < b && g * 3 < b) return 2;
  return -1;
}

static inline int pix_diff(uint32_t a, uint32_t b) {
  if (a == b) return 0;
  int dr = ((int)((a >> 16) & 255)) - ((int)((b >> 16) & 255));
  int dg = ((int)((a >> 8) & 255)) - ((int)((b >> 8) & 255));
  int db = ((int)(a & 255)) - ((int)(b & 255));
  if (dr < 0) dr = -dr;
  if (dg < 0) dg = -dg;
  if (db < 0) db = -db;
  return (dr > 6 || dg > 6 || db > 6);
}

static void analyze_frame(FILE *o, const uint32_t *cur, const uint32_t *prev,
                          int step, double pres, double recv, int n) {
  int x0[3], y0[3], x1[3], y1[3];
  long q[3] = {0, 0, 0}, inten[3] = {0, 0, 0};
  for (int i = 0; i < 3; i++) {
    x0[i] = y0[i] = 1 << 30;
    x1[i] = y1[i] = -1;
  }
  int dx0 = 1 << 30, dy0 = 1 << 30, dx1 = -1, dy1 = -1;
  long diff_px = 0, fill_px = 0;
  long scale = (long)step * step;

  for (int y = 0; y < H; y += step) {
    const uint32_t *row = cur + (size_t)y * W;
    const uint32_t *prow = prev ? (prev + (size_t)y * W) : NULL;
    int in_body = (y >= 64);
    for (int x = 0; x < W; x += step) {
      uint32_t v = row[x];
      int r = (v >> 16) & 255, g = (v >> 8) & 255, b = v & 255;
      if (in_body && r == g && g == b && r >= 228 && r <= 230) fill_px += scale;

      int c = classify_rgb(v);
      if (c >= 0) {
        q[c] += scale;
        inten[c] += (c == 0 ? r : (c == 1 ? g : b));
        if (x < x0[c]) x0[c] = x;
        if (x > x1[c]) x1[c] = x;
        if (y < y0[c]) y0[c] = y;
        if (y > y1[c]) y1[c] = y;
      }

      if (prow && pix_diff(v, prow[x])) {
        diff_px += scale;
        if (x < dx0) dx0 = x;
        if (x > dx1) dx1 = x;
        if (y < dy0) dy0 = y;
        if (y > dy1) dy1 = y;
      }
    }
  }

  fprintf(o, "%d %.3f %.3f", n, pres, recv);
  for (int i = 0; i < 3; i++) {
    if (q[i] < 200) {
      fprintf(o, " -");
    } else {
      long samples = q[i] / scale;
      fprintf(o, " %d,%d,%d,%d,%ld,%ld",
              x0[i], y0[i], x1[i] + step - x0[i], y1[i] + step - y0[i],
              q[i], samples > 0 ? inten[i] / samples : 0);
    }
  }
  if (diff_px >= 64 * scale && dx1 >= dx0) {
    fprintf(o, " %d,%d,%d,%d", dx0, dy0, dx1 + step - dx0, dy1 + step - dy0);
  } else {
    fprintf(o, " -");
  }
  fprintf(o, " d%ld v%ld\n", diff_px, fill_px);
}

static struct ext_image_copy_capture_frame_v1 *submit_capture(int idx) {
  ok = failed = 0;
  pres_ms = 0.0;
  struct ext_image_copy_capture_frame_v1 *f = ext_image_copy_capture_session_v1_create_frame(ses);
  ext_image_copy_capture_frame_v1_add_listener(f, &fl, NULL);
  ext_image_copy_capture_frame_v1_attach_buffer(f, buf[idx]);
  ext_image_copy_capture_frame_v1_damage_buffer(f, 0, 0, W, H);
  ext_image_copy_capture_frame_v1_capture(f);
  return f;
}

int main(int argc, char **argv) {
  if (argc < 3) {
    fprintf(stderr, "usage: %s <duration_sec> <out.log> [--output <name>]\n", argv[0]);
    return 2;
  }
  double dur_ms = atof(argv[1]) * 1e3;
  const char *out_path = argv[2];
  const char *want_output = NULL;
  for (int i = 3; i < argc; i++) {
    if (!strcmp(argv[i], "--output") && i + 1 < argc) {
      want_output = argv[++i];
    }
  }

  FILE *o = fopen(out_path, "w");
  if (!o) {
    perror("fopen");
    return 1;
  }

  struct wl_display *d = wl_display_connect(NULL);
  if (!d) {
    fprintf(stderr, "cannot connect to wayland display\n");
    return 1;
  }
  struct wl_registry *r = wl_display_get_registry(d);
  wl_registry_add_listener(r, &rl, NULL);
  wl_display_roundtrip(d);
  wl_display_roundtrip(d); // wait for wl_output mode/name events

  if (!sm || !cm || !shm || n_outs == 0) {
    fprintf(stderr, "missing capture protocol or outputs\n");
    return 1;
  }

  int chosen = 0;
  if (want_output && want_output[0]) {
    for (int i = 0; i < n_outs; i++) {
      if (!strcmp(outs[i].name, want_output)) {
        chosen = i;
        break;
      }
    }
  } else {
    long best_area = -1;
    for (int i = 0; i < n_outs; i++) {
      long area = (long)outs[i].w * outs[i].h;
      if (area > best_area) {
        best_area = area;
        chosen = i;
      }
    }
  }

  struct ext_image_capture_source_v1 *src =
      ext_output_image_capture_source_manager_v1_create_source(sm, outs[chosen].out);
  ses = ext_image_copy_capture_manager_v1_create_session(cm, src, 0);
  ext_image_copy_capture_session_v1_add_listener(ses, &sl, NULL);
  while (!ready) {
    if (wl_display_dispatch(d) < 0) return 1;
  }

  size_t sz = (size_t)W * H * 4;
  int fd = memfd_create("frames", 0);
  if (fd < 0 || ftruncate(fd, (off_t)(sz * NB)) != 0) {
    perror("memfd/ftruncate");
    return 1;
  }
  char *mem = mmap(NULL, sz * NB, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
  if (mem == MAP_FAILED) {
    perror("mmap");
    return 1;
  }
  struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, (int32_t)(sz * NB));
  for (int i = 0; i < NB; i++) {
    buf[i] = wl_shm_pool_create_buffer(pool, (int32_t)(i * sz), W, H, W * 4, fmt == 1 ? 1 : 0);
    px[i] = (uint32_t *)(mem + i * sz);
  }
  close(fd);

  int step = (W >= 2560) ? 2 : 1;
  fprintf(o, "# %dx%d step %d fmt %u output %s\n", W, H, step, fmt,
          outs[chosen].name[0] ? outs[chosen].name : "unknown");

  double t0 = now_ms();
  int n = 0, b = 0, prev_b = -1;
  struct ext_image_copy_capture_frame_v1 *f = submit_capture(b);
  wl_display_flush(d);

  while (now_ms() - t0 < dur_ms) {
    while (wl_display_prepare_read(d)) wl_display_dispatch_pending(d);
    wl_display_flush(d);
    struct pollfd p = {wl_display_get_fd(d), POLLIN, 0};
    if (poll(&p, 1, 40) > 0) wl_display_read_events(d);
    else wl_display_cancel_read(d);
    wl_display_dispatch_pending(d);

    if (ok || failed) {
      int done_b = b;
      double t_pres = pres_ms;
      double t_recv = now_ms();
      int good = ok;
      ext_image_copy_capture_frame_v1_destroy(f);
      f = NULL;

      if (good) {
        b = (b + 1) % NB;
        if (now_ms() - t0 < dur_ms) {
          f = submit_capture(b);
          wl_display_flush(d);
        }
        analyze_frame(o, px[done_b], prev_b >= 0 ? px[prev_b] : NULL, step,
                      t_pres > 0 ? t_pres : t_recv, t_recv, n);
        prev_b = done_b;
        n++;
      } else {
        fprintf(o, "# failed\n");
        if (now_ms() - t0 < dur_ms) {
          f = submit_capture(b);
          wl_display_flush(d);
        }
      }
    }
  }

  if (f) ext_image_copy_capture_frame_v1_destroy(f);
  wl_display_disconnect(d);
  fclose(o);
  return 0;
}
