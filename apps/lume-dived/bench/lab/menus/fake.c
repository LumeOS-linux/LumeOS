// A window that says it is any program: fake "<app id>~<title>~b:<button>~f:<field>~f:<field>=<what it has>~t:<words>". What is done
// in it goes to ~/menu.log, each line with its title before: clicks, keys, wheel, what the fields hold, and its end. See build.sh.
#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
static const char *title = "";
static void note(const char *what, const char *more) {
  char path[4096]; snprintf(path, sizeof path, "%s/menu.log", getenv("HOME")); struct timespec t; clock_gettime(CLOCK_REALTIME, &t);
  FILE *f = fopen(path, "a"); if (f) { fprintf(f, "%.3f [%s] %s %s\n", t.tv_sec + t.tv_nsec / 1e9, title, what, more); fclose(f); }
}
static void pressed(GtkButton *b, gpointer d) { (void)d; note("botao", gtk_button_get_label(b)); }
static void typed(GtkEditable *e, gpointer name) { char line[2048]; char *t = gtk_editable_get_chars(e, 0, -1); snprintf(line, sizeof line, "%s=%s", (char *)name, t); note("campo", line); g_free(t); }
static void entered(GtkEntry *e, gpointer name) { (void)e; note("enter", name); }
static gboolean any(GtkWidget *w, GdkEvent *e, gpointer d) {
  (void)w; (void)d; char line[160];
  if (e->type == GDK_BUTTON_PRESS) { snprintf(line, sizeof line, "%u em %.0f %.0f", e->button.button, e->button.x_root, e->button.y_root); note("clique", line); }
  else if (e->type == GDK_KEY_PRESS) { snprintf(line, sizeof line, "%s%s", e->key.state & GDK_CONTROL_MASK ? "ctrl+" : e->key.state & GDK_MOD1_MASK ? "alt+" : "", gdk_keyval_name(e->key.keyval)); note("tecla", line); }
  else if (e->type == GDK_SCROLL) note("rola", "");
  return FALSE;
}
static gboolean closes(GtkWidget *w, GdkEvent *e, gpointer d) { (void)w; (void)e; (void)d; note("fechou", ""); return FALSE; }
int main(int argc, char **argv) {
  char *spec = g_strdup(argc > 1 ? argv[1] : "programa~Janela"), **part = g_strsplit(spec, "~", -1);
  g_set_prgname(part[0]); gtk_init(&argc, &argv); title = part[1] ? part[1] : "Janela";
  GtkWidget *win = gtk_window_new(GTK_WINDOW_TOPLEVEL), *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 8), *area = gtk_event_box_new(); gtk_window_set_title(GTK_WINDOW(win), title); gtk_window_set_default_size(GTK_WINDOW(win), 560, 420); gtk_container_set_border_width(GTK_CONTAINER(box), 14);
  for (char **p = part[1] ? part + 2 : part + 1; *p; p++) {
    char *name = *p + 2, *has = NULL; GtkWidget *w = NULL;
    if (!strncmp(*p, "b:", 2)) { w = gtk_button_new_with_label(name); g_signal_connect(w, "clicked", G_CALLBACK(pressed), NULL); }
    else if (!strncmp(*p, "f:", 2)) { if ((has = strchr(name, '='))) *has++ = 0; w = gtk_entry_new(); gtk_entry_set_placeholder_text(GTK_ENTRY(w), name); atk_object_set_name(gtk_widget_get_accessible(w), name); if (has) gtk_entry_set_text(GTK_ENTRY(w), has); g_signal_connect(w, "changed", G_CALLBACK(typed), name); g_signal_connect(w, "activate", G_CALLBACK(entered), name); }
    else if (!strncmp(*p, "t:", 2)) w = gtk_label_new(name);
    if (w) gtk_box_pack_start(GTK_BOX(box), w, FALSE, FALSE, 0);
  }
  gtk_widget_add_events(win, GDK_BUTTON_PRESS_MASK | GDK_KEY_PRESS_MASK | GDK_SCROLL_MASK | GDK_SMOOTH_SCROLL_MASK); g_signal_connect(win, "event", G_CALLBACK(any), NULL); g_signal_connect(win, "delete-event", G_CALLBACK(closes), NULL);
  gtk_container_add(GTK_CONTAINER(area), box); gtk_container_add(GTK_CONTAINER(win), area); g_signal_connect(win, "destroy", G_CALLBACK(gtk_main_quit), NULL); gtk_widget_show_all(win); gtk_main(); return 0;
}
