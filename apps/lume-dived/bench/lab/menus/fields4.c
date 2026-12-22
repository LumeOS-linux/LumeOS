// fields.cpp in GTK 4.
#include <gtk/gtk.h>
static void put(GtkWidget *box, GtkWidget *w, const char *name) { gtk_accessible_update_property(GTK_ACCESSIBLE(w), GTK_ACCESSIBLE_PROPERTY_LABEL, name, -1); gtk_box_append(GTK_BOX(box), w); }
int main(void) {
  g_set_prgname("bench-menu-fields4"); gtk_init(); GtkWidget *win = gtk_window_new(), *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 8), *e = gtk_entry_new();
  gtk_window_set_title(GTK_WINDOW(win), "Campos"); gtk_window_set_default_size(GTK_WINDOW(win), 560, 420); gtk_editable_set_text(GTK_EDITABLE(e), "rascunho"); put(box, e, "GtkEntry");
  for (int i = 0; i < 2; i++) { GtkWidget *t = gtk_text_view_new(); gtk_text_buffer_set_text(gtk_text_view_get_buffer(GTK_TEXT_VIEW(t)), "rascunho", -1); if (i) gtk_widget_set_size_request(t, -1, 120); put(box, t, i ? "GtkTextView" : "GtkTextView one"); }
  gtk_window_set_child(GTK_WINDOW(win), box); gtk_window_present(GTK_WINDOW(win)); for (;;) g_main_context_iteration(NULL, TRUE);
}
