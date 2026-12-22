// long.c in Qt. See build.sh.
#include <QtWidgets>
#include <cstdio>
#include <ctime>
static FILE *mine(const char *name, const char *how) { return fopen((std::string(getenv("HOME")) + "/" + name).c_str(), how); }
int main(int argc, char **argv) {
  QApplication app(argc, argv); app.setDesktopFileName("bench-menu-longqt"); QWidget win; win.setWindowTitle("Caderno"); win.resize(800, 560); QVBoxLayout box(&win); QPlainTextEdit text; text.setAccessibleName("Anotação"); box.addWidget(&text);  // inside a window: alone it is the window itself, and no field
  QTimer rest; rest.setSingleShot(true); rest.setInterval(150); int had = 0;
  QObject::connect(&rest, &QTimer::timeout, [&] { if (FILE *f = mine("campo.txt", "w")) { fputs(text.toPlainText().toUtf8().constData(), f); fclose(f); } });
  QObject::connect(&text, &QPlainTextEdit::textChanged, [&] {
    int has = text.toPlainText().size(); if (has < had) { timespec t; clock_gettime(CLOCK_REALTIME, &t); if (FILE *f = mine("menu.log", "a")) { fprintf(f, "%.3f encolheu %d %d\n", t.tv_sec + t.tv_nsec / 1e9, had, has); fclose(f); } }
    had = has; rest.start(); });
  win.show(); return app.exec();
}
