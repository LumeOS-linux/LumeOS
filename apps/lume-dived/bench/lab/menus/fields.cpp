// The fields of Qt with a short text in each, for what they say of themselves in the tree. "one" is one line high. See field_cases.py.
#include <QtWidgets>
int main(int argc, char **argv) {
  QApplication app(argc, argv); app.setDesktopFileName("bench-menu-fields"); QWidget win; win.setWindowTitle("Campos"); win.resize(560, 460); QVBoxLayout box(&win);
  auto put = [&](QWidget *w, const char *name) { w->setAccessibleName(name); box.addWidget(w); }; int one = QFontMetrics(app.font()).height() + 14;
  put(new QLineEdit("rascunho"), "QLineEdit");
  auto *a = new QTextEdit("rascunho"); a->setFixedHeight(one); put(a, "QTextEdit one");
  auto *b = new QPlainTextEdit("rascunho"); b->setFixedHeight(one); put(b, "QPlainTextEdit one");
  put(new QTextEdit("rascunho"), "QTextEdit"); put(new QPlainTextEdit("rascunho"), "QPlainTextEdit");
  auto *c = new QComboBox; c->setEditable(true); c->setEditText("rascunho"); c->lineEdit()->setAccessibleName("QComboBox line"); put(c, "QComboBox");
  win.show(); return app.exec();
}
