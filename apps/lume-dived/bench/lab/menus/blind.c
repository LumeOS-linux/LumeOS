// A chat that says nothing of itself: no accessibility at all. It takes one letter at a time, <delay> ms each, and with
// <every> it loses one in that many. On Enter it writes what it holds to ~/blind.log, with the time of the last letter
// and of the Enter, once it got to them. bench-blind [delay] [every]
#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
static GString *held; static int delay, every, letters; static double last; static GtkWidget *area;
static double now(void) { struct timespec t; clock_gettime(CLOCK_REALTIME, &t); return t.tv_sec + t.tv_nsec / 1e9; }
static void line(const char *kind) {
  char path[4096]; snprintf(path, sizeof path, "%s/blind.log", getenv("HOME"));
  char *safe = g_strescape(held->str, NULL);  // octal for what is not plain, undone by the bench
  FILE *f = fopen(path, "a"); if (f) { fprintf(f, "%s\t%.3f\t%.3f\t%s\n", kind, last, now(), safe); fclose(f); } g_free(safe);
}
static gboolean key(GtkWidget *w, GdkEventKey *e, gpointer d) {
  (void)w; (void)d;
  if (e->keyval == GDK_KEY_Return || e->keyval == GDK_KEY_KP_Enter) {
    if (e->state & GDK_SHIFT_MASK) { g_string_append_c(held, '\n'); return TRUE; }
    line("sent"); g_string_truncate(held, 0); gtk_widget_queue_draw(area); return TRUE;
  }
  if (e->keyval == GDK_KEY_BackSpace) { if (held->len) g_string_truncate(held, g_utf8_find_prev_char(held->str, held->str + held->len) - held->str); return TRUE; }
  gunichar c = gdk_keyval_to_unicode(e->keyval); if (c < 32 || (e->state & (GDK_CONTROL_MASK | GDK_MOD1_MASK))) return TRUE;
  if (delay) g_usleep(delay * 1000);
  letters++; if (!every || letters % every) g_string_append_unichar(held, c);
  last = now(); if (letters == 1) line("first");
  gtk_widget_queue_draw(area); return TRUE;
}
static gboolean paint(GtkWidget *w, cairo_t *c, gpointer d) {
  (void)d; cairo_set_source_rgb(c, 1, 1, 1); cairo_paint(c); cairo_set_source_rgb(c, .1, .1, .1);
  PangoLayout *l = gtk_widget_create_pango_layout(w, held->str); pango_layout_set_width(l, (gtk_widget_get_allocated_width(w) - 32) * PANGO_SCALE); pango_layout_set_wrap(l, PANGO_WRAP_WORD_CHAR);
  cairo_move_to(c, 16, 16); pango_cairo_show_layout(c, l); g_object_unref(l); return TRUE;
}
int main(int argc, char **argv) {
  g_setenv("NO_AT_BRIDGE", "1", TRUE); gtk_init(&argc, &argv); g_set_prgname("bench-blind");
  delay = argc > 1 ? atoi(argv[1]) : 0; every = argc > 2 ? atoi(argv[2]) : 0; held = g_string_new("");
  GtkWidget *win = gtk_window_new(GTK_WINDOW_TOPLEVEL); gtk_window_set_title(GTK_WINDOW(win), "Conversa cega"); gtk_window_set_default_size(GTK_WINDOW(win), 640, 420);
  area = gtk_drawing_area_new(); g_signal_connect(area, "draw", G_CALLBACK(paint), NULL); gtk_container_add(GTK_CONTAINER(win), area);
  g_signal_connect(win, "key-press-event", G_CALLBACK(key), NULL); g_signal_connect(win, "destroy", G_CALLBACK(gtk_main_quit), NULL);
  gtk_widget_show_all(win); gtk_main(); return 0;
}
