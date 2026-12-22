// GTK 3: two fields that tell all they get, in ~/menu.log. The left one is for the Dive, the right one for the pointer of the user.
// pad <anything>: the window of the user, larger, of one field; its lines begin with «pessoa:». See build.sh.
#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
static const char *who = "";
static void note(const char *field, const char *what, double a, double b) {
  char path[4096]; snprintf(path, sizeof path, "%s/menu.log", getenv("HOME")); struct timespec t; clock_gettime(CLOCK_REALTIME, &t);
  FILE *f = fopen(path, "a"); if (f) { fprintf(f, "%.3f %s%s %s %.0f %.0f\n", t.tv_sec + t.tv_nsec / 1e9, who, field, what, a, b); fclose(f); }
}
static gboolean got(GtkWidget *w, GdkEvent *e, gpointer field) {
  (void)w;
  if (e->type == GDK_BUTTON_PRESS) note(field, e->button.button == 3 ? "direito" : "desce", e->button.x, e->button.y);
  else if (e->type == GDK_2BUTTON_PRESS) note(field, "duplo", e->button.x, e->button.y);
  else if (e->type == GDK_BUTTON_RELEASE) note(field, "sobe", e->button.x, e->button.y);
  else if (e->type == GDK_SCROLL) { double x = 0, y = 0; if (!gdk_event_get_scroll_deltas(e, &x, &y)) y = e->scroll.direction == GDK_SCROLL_DOWN ? 1 : e->scroll.direction == GDK_SCROLL_UP ? -1 : 0; note(field, "rola", x * 100, y * 100); }
  return FALSE;
}
static gboolean paints(GtkWidget *w, cairo_t *c, gpointer field) { cairo_set_source_rgb(c, .8, .87, 1); cairo_paint(c); cairo_set_source_rgb(c, 0, 0, 0); cairo_set_font_size(c, 22); cairo_move_to(c, 20, 40); cairo_show_text(c, field); (void)w; return TRUE; }
int main(int argc, char **argv) {
  gtk_init(&argc, &argv); g_set_prgname(argc > 1 ? "bench-pad-dela" : "bench-menu-pad"); if (argc > 1) who = "pessoa:";
  GtkWidget *win = gtk_window_new(GTK_WINDOW_TOPLEVEL), *room = gtk_fixed_new(); gtk_window_set_title(GTK_WINDOW(win), argc > 1 ? "Da pessoa" : "Campo de prova"); gtk_window_set_default_size(GTK_WINDOW(win), argc > 1 ? 1100 : 700, argc > 1 ? 760 : 420);
  for (int i = 0; i < (argc > 1 ? 1 : 2); i++) {
    const char *name = i ? "direita" : "esquerda"; GtkWidget *a = gtk_drawing_area_new(); gtk_widget_set_size_request(a, argc > 1 ? 1060 : i ? 290 : 350, argc > 1 ? 720 : 380);
    gtk_widget_add_events(a, GDK_BUTTON_PRESS_MASK | GDK_BUTTON_RELEASE_MASK | GDK_SCROLL_MASK | GDK_SMOOTH_SCROLL_MASK); g_signal_connect(a, "event", G_CALLBACK(got), (gpointer)name); g_signal_connect(a, "draw", G_CALLBACK(paints), (gpointer)name); gtk_fixed_put(GTK_FIXED(room), a, i ? 390 : 20, 20);
  }
  gtk_container_add(GTK_CONTAINER(win), room); g_signal_connect(win, "destroy", G_CALLBACK(gtk_main_quit), NULL); gtk_widget_show_all(win); gtk_main(); return 0;
}
