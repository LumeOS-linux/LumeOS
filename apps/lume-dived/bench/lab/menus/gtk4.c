// The same menu in GTK 4, whose menus are popovers. `low` puts the bar at the bottom of a tall window. See build.sh.
#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
static gboolean low;
static void note(const char *what) {
  char path[4096]; snprintf(path, sizeof path, "%s/menu.log", getenv("HOME"));
  struct timespec t; clock_gettime(CLOCK_REALTIME, &t);
  FILE *f = fopen(path, "a"); if (f) { fprintf(f, "%.3f %s\n", t.tv_sec + t.tv_nsec / 1e9, what); fclose(f); }
}
static void chosen(GSimpleAction *a, GVariant *v, gpointer d) { (void)a; (void)d; note(g_variant_get_string(v, NULL)); }
static void plain(GtkButton *b, gpointer d) { (void)b; (void)d; note("Simples"); }
// The popover of the bar says when it opens, and when it slides to the menu in it.
// The menu in the menu is a popover of its own there, inside of the other one.
static gboolean inner(GtkWidget *w) { GtkWidget *up = gtk_widget_get_parent(w); return up && gtk_widget_get_ancestor(up, GTK_TYPE_POPOVER_MENU); }
static void mapped(GtkWidget *w, gpointer d) { (void)d; note(inner(w) ? "(submenu aberto)" : "(aberto)"); }
static void unmapped(GtkWidget *w, gpointer d) { (void)d; note(inner(w) ? "(submenu fechado)" : "(fechado)"); }
static void slid(GObject *o, GParamSpec *p, gpointer d) { (void)p; (void)d; char *name = NULL; g_object_get(o, "visible-submenu", &name, NULL); if (name) note(g_strcmp0(name, "main") ? "(submenu aberto)" : "(submenu fechado)"); g_free(name); }
static void listen(GtkWidget *w) {
  if (GTK_IS_POPOVER_MENU(w)) { g_signal_connect(w, "map", G_CALLBACK(mapped), NULL); g_signal_connect(w, "unmap", G_CALLBACK(unmapped), NULL); g_signal_connect(w, "notify::visible-submenu", G_CALLBACK(slid), NULL); }
  for (GtkWidget *c = gtk_widget_get_first_child(w); c; c = gtk_widget_get_next_sibling(c)) listen(c);
}
static void start(GtkApplication *app, gpointer d) {
  (void)d;
  GSimpleAction *act = g_simple_action_new("pick", G_VARIANT_TYPE_STRING); g_signal_connect(act, "activate", G_CALLBACK(chosen), NULL); g_action_map_add_action(G_ACTION_MAP(app), G_ACTION(act));
  GMenu *bar = g_menu_new(), *menu = g_menu_new(), *sub = g_menu_new(); g_menu_append(sub, "Dentro", "app.pick::Dentro");
  static const char *names[] = {"Um", "Dois", "Tres", "Quatro", "Cinco", "Seis", "Sete", "Oito", "Nove", "Dez"};
  for (int i = 0; i < 10; i++) { char a[64]; snprintf(a, sizeof a, "app.pick::%s", names[i]); g_menu_append(menu, names[i], a); if (i == 0) g_menu_append_submenu(menu, "Mais", G_MENU_MODEL(sub)); }
  g_menu_append_submenu(bar, "Lista", G_MENU_MODEL(menu));
  GtkWidget *win = gtk_application_window_new(app), *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0), *b = gtk_button_new_with_label("Simples"), *room = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0), *top = gtk_popover_menu_bar_new_from_model(G_MENU_MODEL(bar));
  gtk_window_set_title(GTK_WINDOW(win), "Menu de prova"); gtk_window_set_default_size(GTK_WINDOW(win), 420, low ? 860 : 200); gtk_widget_set_vexpand(room, TRUE); g_signal_connect(b, "clicked", G_CALLBACK(plain), NULL);
  gtk_box_append(GTK_BOX(box), low ? b : top); gtk_box_append(GTK_BOX(box), room); gtk_box_append(GTK_BOX(box), low ? top : b); gtk_window_set_child(GTK_WINDOW(win), box); gtk_window_present(GTK_WINDOW(win)); listen(top);
}
int main(int argc, char **argv) {
  low = argc > 1; g_set_prgname("bench-menu-gtk4"); GtkApplication *app = gtk_application_new("bench.menu.gtk4", G_APPLICATION_NON_UNIQUE);
  g_signal_connect(app, "activate", G_CALLBACK(start), NULL); return g_application_run(G_APPLICATION(app), 1, argv);
}
