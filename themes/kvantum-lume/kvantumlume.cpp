#include "kvantumlume.h"
#include <QAbstractButton>
#include <QAbstractItemView>
#include <QCheckBox>
#include <QRadioButton>
#include <QWidget>
#include <QStyleFactory>
#include <QStyleOption>

KvantumLumeStyle::KvantumLumeStyle()
    : QProxyStyle(QStyleFactory::create(QStringLiteral("kvantum")))
{
}

void KvantumLumeStyle::drawPrimitive(PrimitiveElement pe, const QStyleOption *opt, QPainter *p, const QWidget *w) const
{
    // Restore continuous row hover/selection highlight when custom delegates omit QModelIndex.
    if (pe == PE_PanelItemViewItem) {
        const auto *vopt = qstyleoption_cast<const QStyleOptionViewItem *>(opt);
        const auto *view = qobject_cast<const QAbstractItemView *>(w);
        if (vopt && view && !vopt->index.isValid()) {
            const QModelIndex idx = view->indexAt(vopt->rect.center());
            if (idx.isValid()) {
                QStyleOptionViewItem fixed(*vopt);
                fixed.index = idx;
                if (view->isEnabled() && (idx.flags() & Qt::ItemIsEnabled))
                    fixed.state |= State_Enabled;
                QProxyStyle::drawPrimitive(pe, &fixed, p, w);
                return;
            }
        }
    }
    // Inset hover highlight on KIO URL navigator path buttons.
    if (pe == PE_PanelButtonCommand && w && w->inherits("KDEPrivate::KUrlNavigatorButtonBase")) {
        QStyleOption smaller(*opt);
        smaller.rect.adjust(2, 4, -2, -4);
        if (const auto *b = qstyleoption_cast<const QStyleOptionButton *>(opt)) {
            QStyleOptionButton bs(*b);
            bs.rect = smaller.rect;
            QProxyStyle::drawPrimitive(pe, &bs, p, w);
        } else {
            QProxyStyle::drawPrimitive(pe, &smaller, p, w);
        }
        return;
    }
    QProxyStyle::drawPrimitive(pe, opt, p, w);
}

void KvantumLumeStyle::polish(QWidget *w)
{
    QProxyStyle::polish(w);
    if (w && w->inherits("KDEPrivate::KUrlNavigatorDropDownButton"))
        w->setMinimumWidth(qMax(w->minimumWidth(), 21));
    // Avoid overly wide checkboxes/radios triggering tooltips over empty dialog whitespace.
    if (w && (qobject_cast<QCheckBox *>(w) || qobject_cast<QRadioButton *>(w)) && w->window()
        && w->window()->objectName() == QLatin1String("OptionsDialog")) {
        QSizePolicy sp = w->sizePolicy();
        if (sp.horizontalPolicy() != QSizePolicy::Maximum) {
            sp.setHorizontalPolicy(QSizePolicy::Maximum);
            w->setSizePolicy(sp);
        }
    }
}

QStyle *KvantumLumePlugin::create(const QString &key)
{
    if (key.compare(QLatin1String("kvantum-lume"), Qt::CaseInsensitive) == 0)
        return new KvantumLumeStyle;
    return nullptr;
}
