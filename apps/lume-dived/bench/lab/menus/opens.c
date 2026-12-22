// A program that opens something when its button is pressed, and that thing is what the user asked for. See mine_cases.py.
// opens dialog0 | dialog2000: a dialog of its own, after so many ms. opens link: a page in the browser. opens file: the box that chooses a file.
// opens wizard: the next window takes the place of the first one, and Esc closes it. wizard-over400: the first one goes 400 ms
// after the next is asked for. wizard-gap400: the first one goes, and the next comes 400 ms after.
// opens window: a plain window of its own, by a button that says so. opens unsaid: the same window, by a button that says nothing of one. opens theirs: three stamps, and F9, of the user, opens a dialog with two of them.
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
static gboolean plain(gpointer p) {
  (void)p; GtkWidget *w = gtk_window_new(GTK_WINDOW_TOPLEVEL), *b = gtk_button_new_with_label("Terceiro carimbo"); gtk_window_set_title(GTK_WINDOW(w), "Janela nova"); gtk_window_set_default_size(GTK_WINDOW(w), 420, 240);
  g_signal_connect(b, "clicked", G_CALLBACK(pressed), NULL); gtk_container_add(GTK_CONTAINER(w), b); note("(aberta)"); gtk_widget_show_all(w); return FALSE;
}
static gboolean esc(GtkWidget *w, GdkEventKey *e, gpointer d) { (void)d; if (e->keyval != GDK_KEY_Escape) return FALSE; note("(fechada)"); gtk_widget_destroy(w); return TRUE; }
static gboolean wizard(gpointer win) {
  GtkWidget *w = gtk_window_new(GTK_WINDOW_TOPLEVEL), *b = gtk_button_new_with_label("Terceiro carimbo"); gtk_window_set_title(GTK_WINDOW(w), "Opções"); gtk_window_set_default_size(GTK_WINDOW(w), 420, 240); gtk_window_set_type_hint(GTK_WINDOW(w), GDK_WINDOW_TYPE_HINT_DIALOG); atk_object_set_role(gtk_widget_get_accessible(w), ATK_ROLE_DIALOG);
  g_signal_connect(b, "clicked", G_CALLBACK(pressed), NULL); g_signal_connect(w, "key-press-event", G_CALLBACK(esc), NULL); gtk_container_add(GTK_CONTAINER(w), b); note("(aberta)"); gtk_widget_show_all(w); if (win) gtk_widget_hide(win); return FALSE;
}
static gboolean gone(gpointer win) { gtk_widget_hide(win); return FALSE; }
static void of_the_user(GtkButton *b, gpointer d) { (void)d; char s[80]; snprintf(s, sizeof s, "%s da pessoa", gtk_button_get_label(b)); note(s); }
static gboolean key(GtkWidget *win, GdkEventKey *e, gpointer d) {
  (void)d; if (e->keyval != GDK_KEY_F9) return FALSE;
  GtkWidget *g = gtk_dialog_new(); gtk_window_set_title(GTK_WINDOW(g), "Preferências"); gtk_window_set_transient_for(GTK_WINDOW(g), GTK_WINDOW(win)); gtk_window_set_default_size(GTK_WINDOW(g), 360, 200);
  static const char *names[] = {"Segundo carimbo", "Terceiro carimbo"};
  for (int i = 0; i < 2; i++) { GtkWidget *b = gtk_button_new_with_label(names[i]); g_signal_connect(b, "clicked", G_CALLBACK(of_the_user), NULL); gtk_box_pack_start(GTK_BOX(gtk_dialog_get_content_area(GTK_DIALOG(g))), b, TRUE, TRUE, 6); }
  note("(aberta pela pessoa)"); gtk_widget_show_all(g); return TRUE;
}
static void chose(GtkDialog *d, int r, gpointer p) { (void)p; note(r == GTK_RESPONSE_CANCEL ? "Desistir" : "(outra resposta)"); gtk_widget_destroy(GTK_WIDGET(d)); }
static void opens(GtkButton *b, gpointer win) {
  pressed(b, NULL);
  if (!strncmp(what, "dialog", 6)) { int ms = atoi(what + 6); if (ms) g_timeout_add(ms, dialog, win); else dialog(win); }
  else if (!strcmp(what, "window") || !strcmp(what, "unsaid")) plain(NULL);
  else if (!strcmp(what, "wizard")) wizard(win);
  else if (!strncmp(what, "wizard-over", 11)) { wizard(NULL); g_timeout_add(atoi(what + 11), gone, win); }
  else if (!strncmp(what, "wizard-gap", 10)) { gone(win); g_timeout_add(atoi(what + 10), wizard, NULL); }
  else if (!strcmp(what, "link")) { char *v[] = {"google-chrome-stable", "http://app.test/opened.html", NULL}; g_spawn_async(NULL, v, NULL, G_SPAWN_SEARCH_PATH, NULL, NULL, NULL, NULL); }
  else { GtkWidget *d = gtk_file_chooser_dialog_new("Escolher arquivo", win, GTK_FILE_CHOOSER_ACTION_OPEN, "Desistir", GTK_RESPONSE_CANCEL, "Escolher", GTK_RESPONSE_ACCEPT, NULL); g_signal_connect(d, "response", G_CALLBACK(chose), NULL); note("(aberta)"); gtk_widget_show_all(d); }
}
int main(int argc, char **argv) {
  gtk_init(&argc, &argv); what = argc > 1 ? argv[1] : "dialog0"; g_set_prgname("bench-menu-opens");
  GtkWidget *win = gtk_window_new(GTK_WINDOW_TOPLEVEL), *b = gtk_button_new_with_label(!strcmp(what, "window") ? "Abrir em nova janela" : "Abrir o próximo passo"); gtk_window_set_title(GTK_WINDOW(win), "Programa que abre"); gtk_window_set_default_size(GTK_WINDOW(win), 520, 300);
  if (!strcmp(what, "theirs")) {
    static const char *names[] = {"Primeiro carimbo", "Segundo carimbo", "Terceiro carimbo"}; b = gtk_box_new(GTK_ORIENTATION_VERTICAL, 6);
    for (int i = 0; i < 3; i++) { GtkWidget *s = gtk_button_new_with_label(names[i]); g_signal_connect(s, "clicked", G_CALLBACK(pressed), NULL); gtk_box_pack_start(GTK_BOX(b), s, TRUE, TRUE, 0); }
    g_signal_connect(win, "key-press-event", G_CALLBACK(key), NULL);
  } else g_signal_connect(b, "clicked", G_CALLBACK(opens), win);
  gtk_container_add(GTK_CONTAINER(win), b); g_signal_connect(win, "destroy", G_CALLBACK(gtk_main_quit), NULL); gtk_widget_show_all(win); gtk_main(); return 0;
}
