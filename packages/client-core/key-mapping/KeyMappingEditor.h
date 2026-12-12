#pragma once

#include <QObject>
#include <QVariantList>
#include "KeyMapping.h"

class QGuiApplication;

class PLKeyMappingEditor : public QObject
{
    Q_OBJECT
public:
    Q_INVOKABLE QVariantList keys() const;
    Q_INVOKABLE QVariantList mappings() const;
    Q_INVOKABLE bool save(const QVariantList& mappings);
};

PLKeyMapping plLoadKeyMapping();
int plOpenKeyMappingEditor(QGuiApplication& app);
