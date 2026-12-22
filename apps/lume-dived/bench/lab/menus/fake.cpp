// fake.c in Qt: "<app id>~<title>~b:<button>~f:<field>~f:<field>=<what it has>~m:<field of many lines>=<what it has>~t:<words>". Presses and what the fields hold go to ~/menu.log. See build.sh.
#include <QtWidgets>
#include <cstdio>
#include <ctime>
static QString title;
static void note(const QString &what) {
  timespec t; clock_gettime(CLOCK_REALTIME, &t);
  if (FILE *f = fopen((std::string(getenv("HOME")) + "/menu.log").c_str(), "a")) { fprintf(f, "%.3f [%s] %s\n", t.tv_sec + t.tv_nsec / 1e9, title.toUtf8().constData(), what.toUtf8().constData()); fclose(f); }
}
int main(int argc, char **argv) {
  QApplication app(argc, argv); QStringList part = QString::fromUtf8(argc > 1 ? argv[1] : "programa~Janela").split('~'); app.setDesktopFileName(part.value(0)); title = part.value(1, "Janela");
  QWidget win; win.setWindowTitle(title); win.resize(560, 420); QVBoxLayout box(&win);
  for (const QString &p : part.mid(2)) {
    QString name = p.mid(2);
    if (p.startsWith("b:")) { auto *b = new QPushButton(name); QObject::connect(b, &QPushButton::clicked, [name] { note("botao " + name); }); box.addWidget(b); }
    else if (p.startsWith("f:")) { QString has = name.section('=', 1), called = name.section('=', 0, 0); auto *e = new QLineEdit(has); e->setAccessibleName(called); e->setPlaceholderText(called); QObject::connect(e, &QLineEdit::textChanged, [called](const QString &t) { note("campo " + called + "=" + t); }); QObject::connect(e, &QLineEdit::returnPressed, [called] { note("enter " + called); }); box.addWidget(e); }
    else if (p.startsWith("m:")) { QString has = name.section('=', 1), called = name.section('=', 0, 0); auto *e = new QPlainTextEdit(has); e->setAccessibleName(called); QObject::connect(e, &QPlainTextEdit::textChanged, [called, e] { note("campo " + called + "=" + e->toPlainText().replace("\n", "|")); }); box.addWidget(e); }
    else if (p.startsWith("t:")) box.addWidget(new QLabel(name));
  }
  box.addStretch(); win.show(); return app.exec();
}
