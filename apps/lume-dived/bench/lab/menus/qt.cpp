// The same window as gtk.c, in Qt. See build.sh.
#include <QtWidgets>
#include <cstdio>
#include <ctime>
static void note(const char *what) {
  std::string path = std::string(getenv("HOME")) + "/menu.log"; timespec t; clock_gettime(CLOCK_REALTIME, &t);
  if (FILE *f = fopen(path.c_str(), "a")) { fprintf(f, "%.3f %s\n", t.tv_sec + t.tv_nsec / 1e9, what); fclose(f); }
}
struct Keys : QObject {  // whose surface each key came to
  bool eventFilter(QObject *o, QEvent *e) override {
    if (e->type() == QEvent::KeyPress && o->isWindowType())
      note(("(tecla " + QKeySequence(static_cast<QKeyEvent *>(e)->key()).toString().toStdString() + ": " + (static_cast<QWindow *>(o)->type() == Qt::Popup ? "menu" : "janela") + ")").c_str());
    return false;
  }
};
int main(int argc, char **argv) {
  QApplication app(argc, argv); app.setDesktopFileName("bench-menu-qt"); app.setStyle("Fusion"); app.installEventFilter(new Keys);
  app.setStyleSheet("QMenu::item{height:36px;width:180px;padding-left:12px}");
  QMainWindow win; win.setWindowTitle("Menu de prova"); bool low = argc > 1; win.resize(420, low ? 860 : 200);  // `low`: the bar at the bottom of a tall window
  auto *bar = low ? new QMenuBar : win.menuBar(); QMenu *menu = bar->addMenu("Lista");
  static const char *names[] = {"Um", "Dois", "Tres", "Quatro", "Cinco", "Seis", "Sete", "Oito", "Nove", "Dez"};
  for (int i = 0; i < 10; i++) {
    QObject::connect(menu->addAction(names[i]), &QAction::triggered, [i] { note(names[i]); });
    if (i == 0) {
      auto *p = new QWidgetAction(menu); auto *b = new QPushButton; b->setFixedSize(150, 32); b->setStyleSheet("background:#ff00ff;border:0");
      p->setDefaultWidget(b); menu->addAction(p); QObject::connect(b, &QPushButton::clicked, [menu] { note("Rosa"); menu->close(); });
      QMenu *more = menu->addMenu("Mais"); QObject::connect(more, &QMenu::aboutToShow, [] { note("(submenu aberto)"); }); QObject::connect(more, &QMenu::aboutToHide, [] { note("(submenu fechado)"); });
      QObject::connect(more->addAction("Dentro"), &QAction::triggered, [] { note("Dentro"); });
    }
  }
  QObject::connect(menu, &QMenu::aboutToShow, [] { note("(aberto)"); }); QObject::connect(menu, &QMenu::aboutToHide, [] { note("(fechado)"); });
  auto *body = new QWidget; auto *lay = new QVBoxLayout(body); auto *b = new QPushButton("Simples"); lay->addStretch(); lay->addWidget(b); if (low) lay->addWidget(bar);
  QObject::connect(b, &QPushButton::clicked, [] { note("Simples"); });
  auto *ctx = new QMenu(&win); QObject::connect(ctx->addAction("Colar"), &QAction::triggered, [] { note("Colar"); }); QObject::connect(ctx, &QMenu::aboutToShow, [] { note("(direito aberto)"); });
  body->setContextMenuPolicy(Qt::CustomContextMenu); QObject::connect(body, &QWidget::customContextMenuRequested, [=](const QPoint &p) { ctx->popup(body->mapToGlobal(p)); });
  win.setCentralWidget(body); win.show(); return app.exec();
}
