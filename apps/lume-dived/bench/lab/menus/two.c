// GTK 3: two menus side by side, one with a menu in it, a drop-down list, a menu of the right button, a button under the first
// menu («Coberto») and one far from all («Simples»). All that is pressed and all that opens or closes goes to ~/menu.log. See build.sh.
#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
static void note(const char *what) {
  char path[4096]; snprintf(path, sizeof path, "%s/menu.log", getenv("HOME")); struct timespec t; clock_gettime(CLOCK_REALTIME, &t);
  FILE *f = fopen(path, "a"); if (f) { fprintf(f, "%.3f %s\n", t.tv_sec + t.tv_nsec / 1e9, what); fclose(f); }
}
static void said(GtkWidget *w, gpointer what) { (void)w; note(what); }
static GtkWidget *entry(GtkWidget *menu, const char *name) { GtkWidget *it = gtk_menu_item_new_with_label(name); gtk_widget_set_size_request(it, 180, 36); if (menu) gtk_menu_shell_append(GTK_MENU_SHELL(menu), it); return it; }
static void picks(GtkWidget *menu, const char *name) { g_signal_connect(entry(menu, name), "activate", G_CALLBACK(said), (gpointer)name); }
static GtkWidget *menu(const char *opens, const char *closes) { GtkWidget *m = gtk_menu_new(); g_signal_connect(m, "map", G_CALLBACK(said), (gpointer)opens); g_signal_connect(m, "unmap", G_CALLBACK(said), (gpointer)closes); return m; }
static void chose(GtkComboBoxText *c, gpointer d) { (void)d; char *t = gtk_combo_box_text_get_active_text(c); if (t) note(t); g_free(t); }
static void popped(GObject *c, GParamSpec *p, gpointer d) { (void)p; (void)d; gboolean on; g_object_get(c, "popup-shown", &on, NULL); note(on ? "(suspensa aberta)" : "(suspensa fechada)"); }
static gboolean right(GtkWidget *w, GdkEventButton *e, gpointer m) { (void)w; if (e->button != 3) return FALSE; gtk_menu_popup_at_pointer(GTK_MENU(m), (GdkEvent *)e); return TRUE; }
static GtkWidget *button(const char *name) { GtkWidget *b = gtk_button_new_with_label(name); gtk_widget_set_size_request(b, 150, 46); g_signal_connect(b, "clicked", G_CALLBACK(said), (gpointer)name); return b; }
int main(int argc, char **argv) {
  gtk_init(&argc, &argv); g_set_prgname("bench-menu-two");
  GtkWidget *win = gtk_window_new(GTK_WINDOW_TOPLEVEL), *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0), *bar = gtk_menu_bar_new(), *room = gtk_fixed_new();
  gtk_window_set_title(GTK_WINDOW(win), "Dois menus"); gtk_window_set_default_size(GTK_WINDOW(win), 760, 440);
  GtkWidget *a = menu("(aberto)", "(fechado)"), *b = menu("(outro aberto)", "(outro fechado)"), *sub = menu("(submenu aberto)", "(submenu fechado)"), *ctx = menu("(direito aberto)", "(direito fechado)");
  picks(a, "Um"); picks(a, "Dois"); GtkWidget *more = entry(a, "Mais"); picks(sub, "Dentro"); picks(sub, "Fundo"); gtk_menu_item_set_submenu(GTK_MENU_ITEM(more), sub); picks(a, "Tres");
  picks(b, "Alfa"); picks(b, "Beta"); picks(ctx, "Colar"); picks(ctx, "Copiar"); gtk_widget_show_all(ctx);
  GtkWidget *la = gtk_menu_item_new_with_label("Lista"), *lb = gtk_menu_item_new_with_label("Outra"); gtk_menu_item_set_submenu(GTK_MENU_ITEM(la), a); gtk_menu_item_set_submenu(GTK_MENU_ITEM(lb), b);
  gtk_menu_shell_append(GTK_MENU_SHELL(bar), la); gtk_menu_shell_append(GTK_MENU_SHELL(bar), lb);
  GtkWidget *c = gtk_combo_box_text_new(); static const char *cores[] = {"Verde", "Azul", "Roxo"}; for (int i = 0; i < 3; i++) gtk_combo_box_text_append_text(GTK_COMBO_BOX_TEXT(c), cores[i]);
  atk_object_set_name(gtk_widget_get_accessible(c), "Cor"); gtk_widget_set_size_request(c, 200, 40); g_signal_connect(c, "changed", G_CALLBACK(chose), NULL); g_signal_connect(c, "notify::popup-shown", G_CALLBACK(popped), NULL);
  gtk_fixed_put(GTK_FIXED(room), button("Coberto"), 20, 50); gtk_fixed_put(GTK_FIXED(room), c, 420, 40); gtk_fixed_put(GTK_FIXED(room), button("Simples"), 560, 330);
  GtkWidget *area = gtk_event_box_new(); gtk_container_add(GTK_CONTAINER(area), room); g_signal_connect(area, "button-press-event", G_CALLBACK(right), ctx);
  gtk_box_pack_start(GTK_BOX(box), bar, FALSE, FALSE, 0); gtk_box_pack_start(GTK_BOX(box), area, TRUE, TRUE, 0); gtk_container_add(GTK_CONTAINER(win), box);
  g_signal_connect(win, "destroy", G_CALLBACK(gtk_main_quit), NULL); gtk_widget_show_all(win); gtk_main(); return 0;
}
