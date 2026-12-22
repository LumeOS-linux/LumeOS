// pad.c in GTK 4. See build.sh.
#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
static const char *who = "";
static void note(const char *field, const char *what, double a, double b) {
  char path[4096]; snprintf(path, sizeof path, "%s/menu.log", getenv("HOME")); struct timespec t; clock_gettime(CLOCK_REALTIME, &t);
  FILE *f = fopen(path, "a"); if (f) { fprintf(f, "%.3f %s%s %s %.0f %.0f\n", t.tv_sec + t.tv_nsec / 1e9, who, field, what, a, b); fclose(f); }
}
static gboolean got(GtkEventControllerLegacy *l, GdkEvent *e, gpointer field) {
  (void)l; double x = 0, y = 0; GdkEventType t = gdk_event_get_event_type(e);
  if (t == GDK_BUTTON_PRESS || t == GDK_BUTTON_RELEASE) { gdk_event_get_position(e, &x, &y); note(field, t != GDK_BUTTON_PRESS ? "sobe" : gdk_button_event_get_button(e) == 3 ? "direito" : "desce", x, y); }
  else if (t == GDK_SCROLL) { gdk_scroll_event_get_deltas(e, &x, &y); GdkScrollDirection d = gdk_scroll_event_get_direction(e); if (d == GDK_SCROLL_DOWN) y = 1; if (d == GDK_SCROLL_UP) y = -1; note(field, "rola", x * 100, y * 100); }
  return FALSE;
}
static void pressed(GtkGestureClick *g, int n, double x, double y, gpointer field) { (void)g; if (n == 2) note(field, "duplo", x, y); }
static void paints(GtkDrawingArea *a, cairo_t *c, int w, int h, gpointer field) { (void)a; (void)w; (void)h; cairo_set_source_rgb(c, .8, .87, 1); cairo_paint(c); cairo_set_source_rgb(c, 0, 0, 0); cairo_set_font_size(c, 22); cairo_move_to(c, 20, 40); cairo_show_text(c, field); }
static void start(GtkApplication *app, gpointer d) {
  (void)d; GtkWidget *win = gtk_application_window_new(app), *room = gtk_fixed_new(); gtk_window_set_title(GTK_WINDOW(win), *who ? "Da pessoa" : "Campo de prova"); gtk_window_set_default_size(GTK_WINDOW(win), *who ? 1100 : 700, *who ? 760 : 420);
  for (int i = 0; i < (*who ? 1 : 2); i++) {
    const char *name = i ? "direita" : "esquerda"; GtkWidget *a = gtk_drawing_area_new(); gtk_widget_set_size_request(a, *who ? 1060 : i ? 290 : 350, *who ? 720 : 380); gtk_drawing_area_set_draw_func(GTK_DRAWING_AREA(a), paints, (gpointer)name, NULL);
    GtkEventController *l = gtk_event_controller_legacy_new(); g_signal_connect(l, "event", G_CALLBACK(got), (gpointer)name); gtk_widget_add_controller(a, l);
    GtkGesture *g = gtk_gesture_click_new(); g_signal_connect(g, "pressed", G_CALLBACK(pressed), (gpointer)name); gtk_widget_add_controller(a, GTK_EVENT_CONTROLLER(g)); gtk_fixed_put(GTK_FIXED(room), a, i ? 390 : 20, 20);
  }
  gtk_window_set_child(GTK_WINDOW(win), room); gtk_window_present(GTK_WINDOW(win));
}
int main(int argc, char **argv) {
  if (argc > 1) who = "pessoa:"; g_set_prgname("bench-menu-pad4"); GtkApplication *app = gtk_application_new("bench.menu.pad4", G_APPLICATION_NON_UNIQUE); g_signal_connect(app, "activate", G_CALLBACK(start), NULL); return g_application_run(G_APPLICATION(app), 1, argv);
}
