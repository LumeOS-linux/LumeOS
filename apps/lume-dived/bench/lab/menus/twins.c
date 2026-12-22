// Another program with buttons of the same names as the page the user asked about. What is pressed goes to ~/menu.log.
// twins <id>: under the name of that program. twins close: a draft instead, that takes 1.5 s to be saved and closes.
#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static void pressed(GtkButton *b, gpointer d) {
  (void)d; char path[4096]; snprintf(path, sizeof path, "%s/menu.log", getenv("HOME"));
  FILE *f = fopen(path, "a"); if (f) { fprintf(f, "0 %s\n", gtk_button_get_label(b)); fclose(f); }
}
static gboolean gone(gpointer win) { gtk_widget_destroy(win); return FALSE; }
static void saves(GtkButton *b, gpointer win) { pressed(b, NULL); gtk_button_set_label(b, "Gravando…"); g_timeout_add(1500, gone, win); }
int main(int argc, char **argv) {
  gtk_init(&argc, &argv); gboolean draft = argc > 1 && !strcmp(argv[1], "close"); g_set_prgname(argc > 1 && !draft ? argv[1] : "bench-menu-twins");
  GtkWidget *win = gtk_window_new(GTK_WINDOW_TOPLEVEL), *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 12); gtk_window_set_title(GTK_WINDOW(win), draft ? "Rascunho" : "Quadro de outro programa"); gtk_window_set_default_size(GTK_WINDOW(win), 520, 300);
  static const char *names[] = {"Segundo carimbo", "Terceiro carimbo"};
  for (int i = 0; i < 2 - draft; i++) { GtkWidget *b = gtk_button_new_with_label(draft ? "Gravar e fechar" : names[i]); g_signal_connect(b, "clicked", draft ? G_CALLBACK(saves) : G_CALLBACK(pressed), win); gtk_box_pack_start(GTK_BOX(box), b, TRUE, TRUE, 0); }
  gtk_container_add(GTK_CONTAINER(win), box); g_signal_connect(win, "destroy", G_CALLBACK(gtk_main_quit), NULL); gtk_widget_show_all(win); gtk_main(); return 0;
}
