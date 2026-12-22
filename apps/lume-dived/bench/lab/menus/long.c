// A window with one big field («Anotação»). What it holds goes to ~/campo.txt whenever it rests for 150 ms, and each time it gets
// shorter goes to ~/menu.log, which is how a text wiped and typed again is told from one that went in at once. See build.sh.
#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
static guint rest; static int had;
static FILE *mine(const char *name, const char *how) { char path[4096]; snprintf(path, sizeof path, "%s/%s", getenv("HOME"), name); return fopen(path, how); }
static gboolean keep(gpointer b) { GtkTextIter a, z; gtk_text_buffer_get_bounds(b, &a, &z); char *t = gtk_text_buffer_get_text(b, &a, &z, TRUE); FILE *f = mine("campo.txt", "w"); if (f) { fputs(t, f); fclose(f); } g_free(t); rest = 0; return FALSE; }
static void changed(GtkTextBuffer *b, gpointer d) {
  (void)d; int has = gtk_text_buffer_get_char_count(b);
  if (has < had) { struct timespec t; clock_gettime(CLOCK_REALTIME, &t); FILE *f = mine("menu.log", "a"); if (f) { fprintf(f, "%.3f encolheu %d %d\n", t.tv_sec + t.tv_nsec / 1e9, had, has); fclose(f); } }
  had = has; if (rest) g_source_remove(rest); rest = g_timeout_add(150, keep, b);
}
int main(int argc, char **argv) {
  gtk_init(&argc, &argv); GtkWidget *win = gtk_window_new(GTK_WINDOW_TOPLEVEL), *roll = gtk_scrolled_window_new(NULL, NULL), *text = gtk_text_view_new();
  gtk_window_set_title(GTK_WINDOW(win), "Caderno"); gtk_window_set_default_size(GTK_WINDOW(win), 800, 560); gtk_text_view_set_wrap_mode(GTK_TEXT_VIEW(text), GTK_WRAP_WORD); atk_object_set_name(gtk_widget_get_accessible(text), "Anotação");
  g_signal_connect(gtk_text_view_get_buffer(GTK_TEXT_VIEW(text)), "changed", G_CALLBACK(changed), NULL); gtk_container_add(GTK_CONTAINER(roll), text); gtk_container_add(GTK_CONTAINER(win), roll);
  g_signal_connect(win, "destroy", G_CALLBACK(gtk_main_quit), NULL); gtk_widget_show_all(win); gtk_main(); return 0;
}
