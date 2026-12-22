// The window of two.c in Qt. See build.sh.
#include <QtWidgets>
#include <cstdio>
#include <ctime>
static void note(const char *what) {
  std::string path = std::string(getenv("HOME")) + "/menu.log"; timespec t; clock_gettime(CLOCK_REALTIME, &t);
  if (FILE *f = fopen(path.c_str(), "a")) { fprintf(f, "%.3f %s\n", t.tv_sec + t.tv_nsec / 1e9, what); fclose(f); }
}
struct Colour : QComboBox {  // Escape hides the list without a word to hidePopup(), so its own window is asked
  bool listens = false;
  void showPopup() override { note("(suspensa aberta)"); QComboBox::showPopup(); if (!listens) { listens = true; view()->window()->installEventFilter(this); } }
  bool eventFilter(QObject *o, QEvent *e) override { if (o == view()->window() && e->type() == QEvent::Hide) note("(suspensa fechada)"); return QComboBox::eventFilter(o, e); }
};
static void picks(QMenu *m, const char *name) { QObject::connect(m->addAction(name), &QAction::triggered, [name] { note(name); }); }
static void tells(QMenu *m, const char *opens, const char *closes) { QObject::connect(m, &QMenu::aboutToShow, [opens] { note(opens); }); QObject::connect(m, &QMenu::aboutToHide, [closes] { note(closes); }); }
int main(int argc, char **argv) {
  QApplication app(argc, argv); app.setDesktopFileName("bench-menu-twoqt"); app.setStyle("Fusion"); app.setStyleSheet("QMenu::item{height:36px;width:180px;padding-left:12px}");
  QMainWindow win; win.setWindowTitle("Dois menus"); win.resize(760, 440); auto *body = new QWidget;
  QMenu *a = win.menuBar()->addMenu("Lista"), *b = win.menuBar()->addMenu("Outra"), *ctx = new QMenu(&win); tells(a, "(aberto)", "(fechado)"); tells(b, "(outro aberto)", "(outro fechado)"); tells(ctx, "(direito aberto)", "(direito fechado)");
  picks(a, "Um"); picks(a, "Dois"); QMenu *sub = a->addMenu("Mais"); tells(sub, "(submenu aberto)", "(submenu fechado)"); picks(sub, "Dentro"); picks(sub, "Fundo"); picks(a, "Tres"); picks(b, "Alfa"); picks(b, "Beta"); picks(ctx, "Colar"); picks(ctx, "Copiar");
  auto button = [&](const char *name, int x, int y) { auto *p = new QPushButton(name, body); p->setGeometry(x, y, 150, 46); QObject::connect(p, &QPushButton::clicked, [name] { note(name); }); };
  button("Coberto", 20, 50); button("Simples", 560, 330);
  auto *c = new Colour; c->setParent(body); c->addItems({"Verde", "Azul", "Roxo"}); c->setCurrentIndex(-1); c->setAccessibleName("Cor"); c->setGeometry(420, 40, 200, 40); QObject::connect(c, &QComboBox::activated, [c](int i) { note(c->itemText(i).toUtf8().constData()); });
  body->setContextMenuPolicy(Qt::CustomContextMenu); QObject::connect(body, &QWidget::customContextMenuRequested, [=](const QPoint &p) { ctx->popup(body->mapToGlobal(p)); });
  win.setCentralWidget(body); win.show(); return app.exec();
}
