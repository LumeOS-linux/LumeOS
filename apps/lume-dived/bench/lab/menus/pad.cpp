// pad.c in Qt. See build.sh.
#include <QtWidgets>
#include <cstdio>
#include <ctime>
static std::string who;
static void note(const char *field, const char *what, double a, double b) {
  std::string path = std::string(getenv("HOME")) + "/menu.log"; timespec t; clock_gettime(CLOCK_REALTIME, &t);
  if (FILE *f = fopen(path.c_str(), "a")) { fprintf(f, "%.3f %s%s %s %.0f %.0f\n", t.tv_sec + t.tv_nsec / 1e9, who.c_str(), field, what, a, b); fclose(f); }
}
struct Field : QWidget {
  const char *name; Field(const char *n, QWidget *up) : QWidget(up), name(n) {}
  void mousePressEvent(QMouseEvent *e) override { note(name, e->button() == Qt::RightButton ? "direito" : "desce", e->position().x(), e->position().y()); }
  void mouseReleaseEvent(QMouseEvent *e) override { note(name, "sobe", e->position().x(), e->position().y()); }
  void mouseDoubleClickEvent(QMouseEvent *e) override { note(name, "desce", e->position().x(), e->position().y()); note(name, "duplo", e->position().x(), e->position().y()); }
  void wheelEvent(QWheelEvent *e) override { note(name, "rola", -e->angleDelta().x(), -e->angleDelta().y()); }
  void paintEvent(QPaintEvent *) override { QPainter p(this); p.fillRect(rect(), QColor(204, 222, 255)); p.drawText(20, 40, name); }
};
int main(int argc, char **argv) {
  if (argc > 1) who = "pessoa:"; QApplication app(argc, argv); app.setDesktopFileName("bench-menu-padqt"); QWidget win; win.setWindowTitle(argc > 1 ? "Da pessoa" : "Campo de prova"); bool hers = argc > 1; win.resize(hers ? 1100 : 700, hers ? 760 : 420);
  (new Field("esquerda", &win))->setGeometry(20, 20, hers ? 1060 : 350, hers ? 720 : 380); if (!hers) (new Field("direita", &win))->setGeometry(390, 20, 290, 380); win.show(); return app.exec();
}
