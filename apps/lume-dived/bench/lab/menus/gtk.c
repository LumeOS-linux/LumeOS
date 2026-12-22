// A window with a menu that is taller than it: what was chosen goes to ~/menu.log. See build.sh.
#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
static void note(const char *what) {
  char path[4096]; snprintf(path, sizeof path, "%s/menu.log", getenv("HOME"));
  struct timespec t; clock_gettime(CLOCK_REALTIME, &t);
  FILE *f = fopen(path, "a"); if (f) { fprintf(f, "%.3f %s\n", t.tv_sec + t.tv_nsec / 1e9, what); fclose(f); }
}
static void chosen(GtkWidget *w, gpointer name) { (void)w; note(name); }
static void shown(GtkWidget *w, gpointer name) { (void)w; note(name); }
// Whose surface each key came to: the menu's or the window's.
static void every(GdkEvent *e, gpointer d) {
  (void)d;
  if (e->type == GDK_KEY_PRESS) {
    char line[80]; GdkWindow *w = gdk_window_get_toplevel(e->key.window);
    snprintf(line, sizeof line, "(tecla %s: %s)", gdk_keyval_name(e->key.keyval), gdk_window_get_window_type(w) == GDK_WINDOW_TEMP ? "menu" : "janela"); note(line);
  }
  gtk_main_do_event(e);
}
static gboolean right(GtkWidget *w, GdkEventButton *e, gpointer menu) { (void)w; if (e->button != 3) return FALSE; gtk_menu_popup_at_pointer(GTK_MENU(menu), (GdkEvent *)e); return TRUE; }
static gboolean pink(GtkWidget *w, cairo_t *c, gpointer d) { (void)w; (void)d; cairo_set_source_rgb(c, 1, 0, 1); cairo_paint(c); return TRUE; }
int main(int argc, char **argv) {
  gtk_init(&argc, &argv);
  gdk_event_handler_set(every, NULL, NULL);
  g_set_prgname("bench-menu-gtk");
  GtkWidget *win = gtk_window_new(GTK_WINDOW_TOPLEVEL), *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0), *bar = gtk_menu_bar_new();
  gtk_window_set_title(GTK_WINDOW(win), "Menu de prova"); gboolean low = argc > 1; gtk_window_set_default_size(GTK_WINDOW(win), 420, low ? 860 : 200);  // `low`: the bar at the bottom of a tall window
  GtkWidget *top = gtk_menu_item_new_with_label("Lista"), *menu = gtk_menu_new();
  static const char *names[] = {"Um", "Dois", "Tres", "Quatro", "Cinco", "Seis", "Sete", "Oito", "Nove", "Dez"};
  for (int i = 0; i < 10; i++) {
    GtkWidget *it = gtk_menu_item_new_with_label(names[i]); gtk_widget_set_size_request(it, 180, 36);
    g_signal_connect(it, "activate", G_CALLBACK(chosen), (gpointer)names[i]); gtk_menu_shell_append(GTK_MENU_SHELL(menu), it);
    if (i == 0) {  // the painted one, for who aims by a description
      GtkWidget *p = gtk_menu_item_new(), *area = gtk_drawing_area_new(); gtk_widget_set_size_request(area, 120, 28);
      g_signal_connect(area, "draw", G_CALLBACK(pink), NULL); gtk_container_add(GTK_CONTAINER(p), area);
      g_signal_connect(p, "activate", G_CALLBACK(chosen), "Rosa"); gtk_menu_shell_append(GTK_MENU_SHELL(menu), p);
      GtkWidget *more = gtk_menu_item_new_with_label("Mais"), *sub = gtk_menu_new(), *in = gtk_menu_item_new_with_label("Dentro"); gtk_widget_set_size_request(more, 180, 36); gtk_widget_set_size_request(in, 140, 36);
      g_signal_connect(in, "activate", G_CALLBACK(chosen), "Dentro"); gtk_menu_shell_append(GTK_MENU_SHELL(sub), in);
      gtk_menu_item_set_submenu(GTK_MENU_ITEM(more), sub); gtk_menu_shell_append(GTK_MENU_SHELL(menu), more);
    }
  }
  GtkWidget *nested = gtk_menu_item_get_submenu(GTK_MENU_ITEM(g_list_nth_data(gtk_container_get_children(GTK_CONTAINER(menu)), 2)));
  g_signal_connect(nested, "show", G_CALLBACK(shown), "(submenu aberto)"); g_signal_connect(nested, "hide", G_CALLBACK(shown), "(submenu fechado)");
  g_signal_connect(menu, "show", G_CALLBACK(shown), "(aberto)"); g_signal_connect(menu, "hide", G_CALLBACK(shown), "(fechado)");
  gtk_menu_item_set_submenu(GTK_MENU_ITEM(top), menu); gtk_menu_shell_append(GTK_MENU_SHELL(bar), top);
  GtkWidget *b = gtk_button_new_with_label("Simples"); gtk_widget_set_valign(b, GTK_ALIGN_END); g_signal_connect(b, "clicked", G_CALLBACK(chosen), "Simples");
  gtk_box_pack_start(GTK_BOX(box), low ? b : bar, FALSE, FALSE, 0); gtk_box_pack_end(GTK_BOX(box), low ? bar : b, FALSE, FALSE, 0);
  gtk_container_add(GTK_CONTAINER(win), box); g_signal_connect(win, "destroy", G_CALLBACK(gtk_main_quit), NULL);
  GtkWidget *ctx = gtk_menu_new(), *only = gtk_menu_item_new_with_label("Colar"); g_signal_connect(only, "activate", G_CALLBACK(chosen), "Colar"); gtk_menu_shell_append(GTK_MENU_SHELL(ctx), only); gtk_widget_show_all(ctx);
  gtk_menu_attach_to_widget(GTK_MENU(ctx), win, NULL); g_signal_connect(ctx, "show", G_CALLBACK(shown), "(direito aberto)");
  gtk_widget_add_events(win, GDK_BUTTON_PRESS_MASK); g_signal_connect(win, "button-press-event", G_CALLBACK(right), ctx);
  gtk_widget_show_all(win); gtk_main(); return 0;
}
