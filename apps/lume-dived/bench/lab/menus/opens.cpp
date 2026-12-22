// opens.c in Qt, for its dialog: opensqt dialog0 | dialog2000.
#include <QApplication>
#include <QDialog>
#include <QMainWindow>
#include <QPushButton>
#include <QTimer>
#include <QVBoxLayout>
#include <cstdio>
#include <cstdlib>
static void note(const char *s) { char p[4096]; snprintf(p, sizeof p, "%s/menu.log", getenv("HOME")); if (FILE *f = fopen(p, "a")) { fprintf(f, "0 %s\n", s); fclose(f); } }
int main(int argc, char **argv) {
  QApplication app(argc, argv); app.setDesktopFileName("bench-menu-opensqt"); app.setStyle("Fusion"); int ms = argc > 1 ? atoi(argv[1] + 6) : 0;
  QMainWindow win; win.setWindowTitle("Programa que abre"); win.resize(520, 300); auto *b = new QPushButton("Abrir o próximo passo"); win.setCentralWidget(b);
  QObject::connect(b, &QPushButton::clicked, [&] { note("Abrir o próximo passo"); QTimer::singleShot(ms, [&] {
    auto *d = new QDialog(&win); d->setWindowTitle("Opções"); d->resize(360, 200); auto *l = new QVBoxLayout(d); auto *t = new QPushButton("Terceiro carimbo"); l->addWidget(t);
    QObject::connect(t, &QPushButton::clicked, [] { note("Terceiro carimbo"); }); note("(aberta)"); d->open(); }); });
  win.show(); return app.exec();
}
