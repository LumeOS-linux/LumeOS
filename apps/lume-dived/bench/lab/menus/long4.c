// long.c in GTK 4. See build.sh.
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
static void up(GtkApplication *app, gpointer d) {
  (void)d; GtkWidget *win = gtk_application_window_new(app), *roll = gtk_scrolled_window_new(), *text = gtk_text_view_new();
  gtk_window_set_title(GTK_WINDOW(win), "Caderno"); gtk_window_set_default_size(GTK_WINDOW(win), 800, 560); gtk_text_view_set_wrap_mode(GTK_TEXT_VIEW(text), GTK_WRAP_WORD); gtk_accessible_update_property(GTK_ACCESSIBLE(text), GTK_ACCESSIBLE_PROPERTY_LABEL, "Anotação", -1);
  g_signal_connect(gtk_text_view_get_buffer(GTK_TEXT_VIEW(text)), "changed", G_CALLBACK(changed), NULL); gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(roll), text); gtk_window_set_child(GTK_WINDOW(win), roll); gtk_window_present(GTK_WINDOW(win));
}
int main(void) { GtkApplication *app = gtk_application_new("bench.menu.long4", G_APPLICATION_NON_UNIQUE); g_signal_connect(app, "activate", G_CALLBACK(up), NULL); return g_application_run(G_APPLICATION(app), 0, NULL); }
