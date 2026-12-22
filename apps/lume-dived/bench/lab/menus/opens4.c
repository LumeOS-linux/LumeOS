// The dialog of opens.c in GTK 4: opens4 dialog0 | dialog2000. A window that is transient and modal, as dialogs are there now, and an alert.
#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>
static int ms; static gboolean alert;
static void note(const char *s) { char p[4096]; snprintf(p, sizeof p, "%s/menu.log", getenv("HOME")); FILE *f = fopen(p, "a"); if (f) { fprintf(f, "0 %s\n", s); fclose(f); } }
static void pressed(GtkButton *b, gpointer d) { (void)d; note(gtk_button_get_label(b)); }
static void chosen(GObject *o, GAsyncResult *r, gpointer d) { (void)d; if (gtk_alert_dialog_choose_finish(GTK_ALERT_DIALOG(o), r, NULL) == 0) note("Terceiro carimbo"); }
static gboolean dialog(gpointer win) {
  note("(aberta)");
  if (alert) { GtkAlertDialog *a = gtk_alert_dialog_new("Opções"); const char *b[] = {"Terceiro carimbo", "Outro", NULL}; gtk_alert_dialog_set_buttons(a, b); gtk_alert_dialog_choose(a, GTK_WINDOW(win), NULL, chosen, NULL); return FALSE; }
  GtkWidget *d = gtk_window_new(), *b = gtk_button_new_with_label("Terceiro carimbo"); gtk_window_set_title(GTK_WINDOW(d), "Opções"); gtk_window_set_transient_for(GTK_WINDOW(d), GTK_WINDOW(win)); gtk_window_set_modal(GTK_WINDOW(d), TRUE); gtk_window_set_default_size(GTK_WINDOW(d), 360, 200);
  g_signal_connect(b, "clicked", G_CALLBACK(pressed), NULL); gtk_window_set_child(GTK_WINDOW(d), b); gtk_window_present(GTK_WINDOW(d)); return FALSE;
}
static void opens(GtkButton *b, gpointer win) { pressed(b, NULL); g_timeout_add(ms, dialog, win); }
static void start(GtkApplication *app, gpointer d) {
  (void)d; GtkWidget *win = gtk_application_window_new(app), *b = gtk_button_new_with_label("Abrir o próximo passo"); gtk_window_set_title(GTK_WINDOW(win), "Programa que abre"); gtk_window_set_default_size(GTK_WINDOW(win), 520, 300);
  g_signal_connect(b, "clicked", G_CALLBACK(opens), win); gtk_window_set_child(GTK_WINDOW(win), b); gtk_window_present(GTK_WINDOW(win));
}
int main(int argc, char **argv) {
  alert = argc > 1 && argv[1][0] == 'a'; ms = argc > 1 && !alert ? atoi(argv[1] + 6) : 0; g_set_prgname("bench-menu-opens4"); GtkApplication *app = gtk_application_new("bench.menu.opens4", G_APPLICATION_NON_UNIQUE);
  g_signal_connect(app, "activate", G_CALLBACK(start), NULL); return g_application_run(G_APPLICATION(app), 1, argv);
}
