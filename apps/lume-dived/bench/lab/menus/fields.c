// fields.cpp in GTK 3.
#include <gtk/gtk.h>
static void put(GtkWidget *box, GtkWidget *w, GtkWidget *named, const char *name) { atk_object_set_name(gtk_widget_get_accessible(named), name); gtk_box_pack_start(GTK_BOX(box), w, FALSE, FALSE, 0); }
int main(int argc, char **argv) {
  g_set_prgname("bench-menu-fields"); gtk_init(&argc, &argv); GtkWidget *win = gtk_window_new(GTK_WINDOW_TOPLEVEL), *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 8), *e = gtk_entry_new();
  gtk_window_set_title(GTK_WINDOW(win), "Campos"); gtk_window_set_default_size(GTK_WINDOW(win), 560, 420); gtk_entry_set_text(GTK_ENTRY(e), "rascunho"); put(box, e, e, "GtkEntry");
  for (int i = 0; i < 2; i++) { GtkWidget *t = gtk_text_view_new(); gtk_text_buffer_set_text(gtk_text_view_get_buffer(GTK_TEXT_VIEW(t)), "rascunho", -1); if (i) gtk_widget_set_size_request(t, -1, 120); put(box, t, t, i ? "GtkTextView" : "GtkTextView one"); }
  gtk_container_add(GTK_CONTAINER(win), box); g_signal_connect(win, "destroy", G_CALLBACK(gtk_main_quit), NULL); gtk_widget_show_all(win); gtk_main(); return 0;
}
