#include "KeyMappingEditor.h"

#if defined(PIULINK_HEADLESS_ENGINE)
#include <QLocale>
#include <QVector>
#else
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QGuiApplication>
#endif
#include <QSettings>
#include <QSet>

namespace {
const auto setting = QStringLiteral("piulink/keyboardMappings");

QVariantList catalog()
{
    QVariantList result;
#define PL_KEY(code, label) result.append(QVariantMap{{"code", code}, {"label", QStringLiteral(label)}});
#include "KeyCatalog.inc"
#undef PL_KEY
    return result;
}
}

QVariantList PLKeyMappingEditor::keys() const { return catalog(); }
QVariantList PLKeyMappingEditor::mappings() const { return QSettings().value(setting).toList(); }

bool PLKeyMappingEditor::save(const QVariantList& mappings)
{
    QSet<int> codes;
    for (const auto& key : catalog()) codes.insert(key.toMap().value("code").toInt());
    QSet<int> sources;
    for (const auto& value : mappings) {
        const auto row = value.toMap();
        const int from = row.value("from").toInt();
        const int to = row.value("to").toInt();
        if (from == to || sources.contains(from) || !codes.contains(from) || !codes.contains(to)) return false;
        sources.insert(from);
    }
    QSettings settings;
    settings.setValue(setting, mappings);
    settings.sync();
    return settings.status() == QSettings::NoError;
}

PLKeyMapping plLoadKeyMapping()
{
    PLKeyMapping result{};
    PLKeyMappingEditor settings;
    for (const auto& value : settings.mappings()) {
        const auto row = value.toMap();
        const int from = row.value("from").toInt();
        const int to = row.value("to").toInt();
        if (from > 0 && from < 256 && to > 0 && to < 256) pl_key_mapping_set(&result, from, to);
    }
    return result;
}

#if defined(PIULINK_HEADLESS_ENGINE)
namespace {
struct NativeCatalogKey {
    uint16_t code;
    const uint16_t* label;
    size_t length;
};

struct NativeMapping {
    uint16_t source;
    uint16_t target;
};

bool saveNativeMappings(void* context, const NativeMapping* mappings, size_t count)
{
    QVariantList rows;
    for (size_t i = 0; i < count; ++i) {
        rows.append(QVariantMap{{"from", int(mappings[i].source)}, {"to", int(mappings[i].target)}});
    }
    return static_cast<PLKeyMappingEditor*>(context)->save(rows);
}
}

extern "C" int pl_client_key_mapping_edit(
    const NativeCatalogKey* catalog, size_t keyCount, const NativeMapping* mappings, size_t count,
    bool (*save)(void*, const NativeMapping*, size_t), void* context, bool chinese);

int plOpenKeyMappingEditor(QGuiApplication&)
{
    PLKeyMappingEditor settings;
    const auto keys = settings.keys();
    QVector<QString> labels;
    for (const auto& key : keys) {
        labels.append(key.toMap().value("label").toString());
    }
    QVector<NativeCatalogKey> nativeKeys;
    for (qsizetype i = 0; i < keys.size(); ++i) {
        nativeKeys.append({
            uint16_t(keys[i].toMap().value("code").toUInt()),
            labels[i].utf16(),
            size_t(labels[i].size()),
        });
    }

    QVector<NativeMapping> nativeMappings;
    for (const auto& mapping : settings.mappings()) {
        const auto row = mapping.toMap();
        nativeMappings.append({uint16_t(row.value("from").toUInt()), uint16_t(row.value("to").toUInt())});
    }
    return pl_client_key_mapping_edit(nativeKeys.constData(), size_t(nativeKeys.size()),
        nativeMappings.constData(), size_t(nativeMappings.size()), saveNativeMappings, &settings,
        QLocale::system().language() == QLocale::Chinese);
}
#else
int plOpenKeyMappingEditor(QGuiApplication& app)
{
    PLKeyMappingEditor settings;
    QQmlApplicationEngine engine;
    engine.rootContext()->setContextProperty("mappingStore", &settings);
    engine.load(QUrl(QStringLiteral("qrc:/piulink/key-mapping/KeyMappingEditor.qml")));
    return engine.rootObjects().isEmpty() ? 1 : app.exec();
}
#endif
