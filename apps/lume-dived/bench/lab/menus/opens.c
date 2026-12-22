// A program that opens something when its button is pressed, and that thing is what the user asked for. See mine_cases.py.
// opens dialog0 | dialog2000: a dialog of its own, after so many ms. opens link: a page in the browser. opens file: the box that chooses a file.
#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static const char *what;
static void note(const char *s) {
  char path[4096]; snprintf(path, sizeof path, "%s/menu.log", getenv("HOME"));
  FILE *f = fopen(path, "a"); if (f) { fprintf(f, "0 %s\n", s); fclose(f); }
}
static void pressed(GtkButton *b, gpointer d) { (void)d; note(gtk_button_get_label(b)); }
static gboolean dialog(gpointer win) {
  GtkWidget *d = gtk_dialog_new(), *b = gtk_button_new_with_label("Terceiro carimbo"); gtk_window_set_title(GTK_WINDOW(d), "Opções"); gtk_window_set_transient_for(GTK_WINDOW(d), win); gtk_window_set_default_size(GTK_WINDOW(d), 360, 200);
  g_signal_connect(b, "clicked", G_CALLBACK(pressed), NULL); gtk_box_pack_start(GTK_BOX(gtk_dialog_get_content_area(GTK_DIALOG(d))), b, TRUE, TRUE, 12); note("(aberta)"); gtk_widget_show_all(d); return FALSE;
}
static void chose(GtkDialog *d, int r, gpointer p) { (void)p; note(r == GTK_RESPONSE_CANCEL ? "Desistir" : "(outra resposta)"); gtk_widget_destroy(GTK_WIDGET(d)); }
static void opens(GtkButton *b, gpointer win) {
  pressed(b, NULL);
  if (!strncmp(what, "dialog", 6)) { int ms = atoi(what + 6); if (ms) g_timeout_add(ms, dialog, win); else dialog(win); }
  else if (!strcmp(what, "link")) { char *v[] = {"google-chrome-stable", "http://app.test/opened.html", NULL}; g_spawn_async(NULL, v, NULL, G_SPAWN_SEARCH_PATH, NULL, NULL, NULL, NULL); }
  else { GtkWidget *d = gtk_file_chooser_dialog_new("Escolher arquivo", win, GTK_FILE_CHOOSER_ACTION_OPEN, "Desistir", GTK_RESPONSE_CANCEL, "Escolher", GTK_RESPONSE_ACCEPT, NULL); g_signal_connect(d, "response", G_CALLBACK(chose), NULL); note("(aberta)"); gtk_widget_show_all(d); }
}
int main(int argc, char **argv) {
  gtk_init(&argc, &argv); what = argc > 1 ? argv[1] : "dialog0"; g_set_prgname("bench-menu-opens");
  GtkWidget *win = gtk_window_new(GTK_WINDOW_TOPLEVEL), *b = gtk_button_new_with_label("Abrir o próximo passo"); gtk_window_set_title(GTK_WINDOW(win), "Programa que abre"); gtk_window_set_default_size(GTK_WINDOW(win), 520, 300);
  g_signal_connect(b, "clicked", G_CALLBACK(opens), win); gtk_container_add(GTK_CONTAINER(win), b); g_signal_connect(win, "destroy", G_CALLBACK(gtk_main_quit), NULL); gtk_widget_show_all(win); gtk_main(); return 0;
}
