#pragma once
#include <QProxyStyle>
#include <QStylePlugin>

// Kvantum proxy style for LumeOS: preserves the installed Kvantum look while
// fixing item-view hover continuity and dialog checkbox sizing edge cases.
class KvantumLumeStyle : public QProxyStyle
{
public:
    KvantumLumeStyle();
    void drawPrimitive(PrimitiveElement pe, const QStyleOption *opt, QPainter *p, const QWidget *w) const override;
    using QProxyStyle::polish;
    void polish(QWidget *w) override;
};

class KvantumLumePlugin : public QStylePlugin
{
    Q_OBJECT
    Q_PLUGIN_METADATA(IID QStyleFactoryInterface_iid FILE "kvantumlume.json")
public:
    QStyle *create(const QString &key) override;
};
