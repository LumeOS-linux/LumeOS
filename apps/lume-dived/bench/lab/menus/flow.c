// Windows that lead to one another: flow "<app id>~<title>~b:<button>~f:<field>~q:<button that closes its window>~n:<button>|<another spec>~x:<button>|<another spec>".
// n: opens the other as a window of the same program, x: as another program. In the inner spec the parts are divided by "|" and not "~".
// What is done goes to ~/menu.log as in fake.c: "[title] botao Name", "campo Name=text", "(aberta)", "(fechada)". See core_cases.py.
#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
static const char *self;
static void note(gpointer w, const char *what, const char *more) {
  char path[4096]; snprintf(path, sizeof path, "%s/menu.log", getenv("HOME")); struct timespec t; clock_gettime(CLOCK_REALTIME, &t);
  FILE *f = fopen(path, "a"); if (f) { fprintf(f, "%.3f [%s] %s %s\n", t.tv_sec + t.tv_nsec / 1e9, (char *)g_object_get_data(G_OBJECT(w), "title"), what, more); fclose(f); }
}
static void window(char **part);
static void typed(GtkEditable *e, gpointer name) { char *t = gtk_editable_get_chars(e, 0, -1), *s = g_strdup_printf("%s=%s", (char *)name, t); note(e, "campo", s); g_free(s); g_free(t); }
static void pressed(GtkButton *b, gpointer win) {
  note(b, "botao", gtk_button_get_label(b)); const char *kind = g_object_get_data(G_OBJECT(b), "kind"), *spec = g_object_get_data(G_OBJECT(b), "spec");
  if (*kind == 'q') gtk_window_close(GTK_WINDOW(win));
  if (*kind == 'n') window(g_strsplit(spec, "|", -1));
  if (*kind == 'x') { char *s = g_strdelimit(g_strdup(spec), "|", '~'), *v[] = {(char *)self, s, NULL}; g_spawn_async(NULL, v, NULL, G_SPAWN_SEARCH_PATH, NULL, NULL, NULL, NULL); }
}
static int open_windows;
static void over(GtkWidget *w, gpointer d) { (void)d; note(w, "(fechada)", ""); if (!--open_windows) gtk_main_quit(); }
static void window(char **part) {
  char *title = part[1] ? part[1] : "Janela"; GtkWidget *win = gtk_window_new(GTK_WINDOW_TOPLEVEL), *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 8);
  gtk_window_set_title(GTK_WINDOW(win), title); gtk_window_set_default_size(GTK_WINDOW(win), 560, 420); g_object_set_data(G_OBJECT(win), "title", title);
  for (char **p = part + 2; part[1] && *p; p++) {
    char kind = **p, *name = *p + 2, *spec = NULL; GtkWidget *w;
    if (kind == 'n' || kind == 'x') { if ((spec = strchr(name, '|'))) *spec++ = 0; else spec = "x"; }
    if (kind == 'f') { w = gtk_entry_new(); gtk_entry_set_placeholder_text(GTK_ENTRY(w), name); atk_object_set_name(gtk_widget_get_accessible(w), name); g_signal_connect(w, "changed", G_CALLBACK(typed), name); }
    else if (kind == 't') w = gtk_label_new(name);
    else { w = gtk_button_new_with_label(name); g_object_set_data(G_OBJECT(w), "spec", spec); g_signal_connect(w, "clicked", G_CALLBACK(pressed), win); }
    g_object_set_data(G_OBJECT(w), "kind", *p); g_object_set_data(G_OBJECT(w), "title", title); gtk_box_pack_start(GTK_BOX(box), w, FALSE, FALSE, 0);
  }
  gtk_container_add(GTK_CONTAINER(win), box); g_signal_connect(win, "destroy", G_CALLBACK(over), NULL); open_windows++; note(win, "(aberta)", ""); gtk_widget_show_all(win);
}
int main(int argc, char **argv) {
  self = argv[0]; char **part = g_strsplit(argc > 1 ? argv[1] : "programa~Janela", "~", -1); g_set_prgname(part[0]); gtk_init(&argc, &argv); window(part); gtk_main(); return 0;
}
