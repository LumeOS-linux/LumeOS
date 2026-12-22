// The window of two.c in GTK 4, with the nested menus. See build.sh.
#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
static void note(const char *what) {
  char path[4096]; snprintf(path, sizeof path, "%s/menu.log", getenv("HOME")); struct timespec t; clock_gettime(CLOCK_REALTIME, &t);
  FILE *f = fopen(path, "a"); if (f) { fprintf(f, "%.3f %s\n", t.tv_sec + t.tv_nsec / 1e9, what); fclose(f); }
}
static void said(gpointer w, gpointer what) { (void)w; note(what); }
static void picked(GSimpleAction *a, GVariant *v, gpointer d) { (void)a; (void)d; note(g_variant_get_string(v, NULL)); }
static void chose(GObject *c, GParamSpec *p, gpointer d) { (void)p; (void)d; GtkStringObject *o = gtk_drop_down_get_selected_item(GTK_DROP_DOWN(c)); if (o) note(gtk_string_object_get_string(o)); }
static void inner(GtkWidget *w, gpointer opens) {  // the menu in the menu, and the list of the drop-down, are popovers of their own
  for (GtkWidget *c = gtk_widget_get_first_child(w); c; c = gtk_widget_get_next_sibling(c)) {
    if (GTK_IS_POPOVER(c)) { g_signal_connect(c, "map", G_CALLBACK(said), opens); g_signal_connect(c, "unmap", G_CALLBACK(said), !strcmp(opens, "(submenu aberto)") ? "(submenu fechado)" : "(suspensa fechada)"); }
    inner(c, opens);
  }
}
static GtkWidget *menu(GMenu *m, const char *opens, const char *closes) {
  GtkWidget *p = gtk_popover_menu_new_from_model_full(G_MENU_MODEL(m), GTK_POPOVER_MENU_NESTED); g_signal_connect(p, "map", G_CALLBACK(said), (gpointer)opens); g_signal_connect(p, "unmap", G_CALLBACK(said), (gpointer)closes); inner(p, "(submenu aberto)"); return p;
}
static void add(GMenu *m, const char *name) { char a[64]; snprintf(a, sizeof a, "app.pick::%s", name); g_menu_append(m, name, a); }
static GtkWidget *button(const char *name) { GtkWidget *b = gtk_button_new_with_label(name); gtk_widget_set_size_request(b, 150, 46); g_signal_connect(b, "clicked", G_CALLBACK(said), (gpointer)name); return b; }
static void right(GtkGestureClick *g, int n, double x, double y, gpointer p) { (void)g; (void)n; GdkRectangle at = {(int)x, (int)y, 1, 1}; gtk_popover_set_pointing_to(GTK_POPOVER(p), &at); gtk_popover_popup(GTK_POPOVER(p)); }
static void start(GtkApplication *app, gpointer d) {
  (void)d; GSimpleAction *act = g_simple_action_new("pick", G_VARIANT_TYPE_STRING); g_signal_connect(act, "activate", G_CALLBACK(picked), NULL); g_action_map_add_action(G_ACTION_MAP(app), G_ACTION(act));
  GMenu *a = g_menu_new(), *b = g_menu_new(), *sub = g_menu_new(), *ctx = g_menu_new(); add(a, "Um"); add(a, "Dois"); add(sub, "Dentro"); add(sub, "Fundo"); g_menu_append_submenu(a, "Mais", G_MENU_MODEL(sub)); add(a, "Tres"); add(b, "Alfa"); add(b, "Beta"); add(ctx, "Colar"); add(ctx, "Copiar");
  GtkWidget *win = gtk_application_window_new(app), *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0), *bar = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0), *room = gtk_fixed_new();
  gtk_window_set_title(GTK_WINDOW(win), "Dois menus"); gtk_window_set_default_size(GTK_WINDOW(win), 760, 440);
  GtkWidget *la = gtk_menu_button_new(), *lb = gtk_menu_button_new(); gtk_menu_button_set_label(GTK_MENU_BUTTON(la), "Lista"); gtk_menu_button_set_label(GTK_MENU_BUTTON(lb), "Outra");
  gtk_menu_button_set_popover(GTK_MENU_BUTTON(la), menu(a, "(aberto)", "(fechado)")); gtk_menu_button_set_popover(GTK_MENU_BUTTON(lb), menu(b, "(outro aberto)", "(outro fechado)")); gtk_box_append(GTK_BOX(bar), la); gtk_box_append(GTK_BOX(bar), lb);
  static const char *cores[] = {"Verde", "Azul", "Roxo", NULL}; GtkWidget *c = gtk_drop_down_new_from_strings(cores); gtk_drop_down_set_selected(GTK_DROP_DOWN(c), GTK_INVALID_LIST_POSITION); gtk_widget_set_size_request(c, 200, 40);
  gtk_accessible_update_property(GTK_ACCESSIBLE(c), GTK_ACCESSIBLE_PROPERTY_LABEL, "Cor", -1); g_signal_connect(c, "notify::selected", G_CALLBACK(chose), NULL); inner(c, "(suspensa aberta)");
  gtk_fixed_put(GTK_FIXED(room), button("Coberto"), 20, 50); gtk_fixed_put(GTK_FIXED(room), c, 420, 40); gtk_fixed_put(GTK_FIXED(room), button("Simples"), 560, 330); gtk_widget_set_vexpand(room, TRUE);
  GtkWidget *p = menu(ctx, "(direito aberto)", "(direito fechado)"); gtk_widget_set_parent(p, room); gtk_popover_set_has_arrow(GTK_POPOVER(p), FALSE);
  GtkGesture *g = gtk_gesture_click_new(); gtk_gesture_single_set_button(GTK_GESTURE_SINGLE(g), 3); g_signal_connect(g, "pressed", G_CALLBACK(right), p); gtk_widget_add_controller(room, GTK_EVENT_CONTROLLER(g));
  gtk_box_append(GTK_BOX(box), bar); gtk_box_append(GTK_BOX(box), room); gtk_window_set_child(GTK_WINDOW(win), box); gtk_window_present(GTK_WINDOW(win));
}
int main(int argc, char **argv) {
  g_set_prgname("bench-menu-two4"); GtkApplication *app = gtk_application_new("bench.menu.two4", G_APPLICATION_NON_UNIQUE);
  g_signal_connect(app, "activate", G_CALLBACK(start), NULL); return g_application_run(G_APPLICATION(app), 1, argv);
}
