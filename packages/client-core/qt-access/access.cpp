#include "backend/identitymanager.h"
#include <QCoreApplication>
#include <QCryptographicHash>
#include <QDir>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLockFile>
#include <QSettings>
#include <QStandardPaths>
#include <QUuid>
#include <cstdio>

bool signDeviceTranscript(const QString& directory, const QByteArray& text, QByteArray& spki, QByteArray& signature);

static bool fingerprint(const QByteArray& text) {
    return text.size() == 64 && QByteArray::fromHex(text).toHex().toUpper() == text;
}

int piulinkAccessCommand(const QStringList& args) {
    QString path = QStandardPaths::writableLocation(QStandardPaths::GenericConfigLocation) + "/piulink/device-access";
    if (!QDir().mkpath(path)) return 1;
    if (!QFile::setPermissions(path, QFileDevice::ReadOwner | QFileDevice::WriteOwner | QFileDevice::ExeOwner)) return 1;
    QLockFile lock(path + "/enrollment.lock");
    if (!lock.tryLock(3000)) return 1;
    QSettings settings;
    if (settings.contains("certificate") != settings.contains("key")) return 1;
    if (settings.contains("certificate") && (QSslCertificate(settings.value("certificate").toByteArray()).isNull() ||
        QSslKey(settings.value("key").toByteArray(), QSsl::Rsa).isNull())) return 1;
    QSslCertificate client(IdentityManager::get()->getCertificate());
    if (client.isNull()) return 1;
    auto streamPin = client.digest(QCryptographicHash::Sha256).toHex().toUpper();
    if (args.size() == 2 && args[1] == "--piulink-access-init") {
        puts(streamPin.constData());
        return 0;
    }
    if (args.size() == 5 && args[1] == "--piulink-access-sign") {
        const auto host = args[2].toLatin1(), nonce = args[3].toLatin1();
        if (streamPin != args[4].toLatin1() || !fingerprint(host) || !fingerprint(nonce)) return 1;
        QByteArray spki, signature;
        if (!signDeviceTranscript(path, "piulink-device-access-v1\n" + host + "\n" + nonce + "\n" + streamPin, spki, signature)) return 1;
        const auto proof = QJsonDocument(QJsonObject{{"key", QString::fromLatin1(spki.toBase64())},
            {"signature", QString::fromLatin1(signature.toBase64())}}).toJson(QJsonDocument::Compact);
        puts(proof.constData());
        return 0;
    }
    if (args.size() != 7 || args[1] != "--piulink-access-enroll" || args[6].toLatin1() != streamPin) return 1;
    const auto uuid = QUuid(args[2]);
    bool portOk = false;
    const auto port = args[4].toUShort(&portOk);
    QSslCertificate peer(QByteArray::fromBase64(args[5].toLatin1()), QSsl::Der);
    if (uuid.isNull() || peer.isNull() || !portOk || !port || args[3].isEmpty() || settings.contains("hostsbackup/size")) return 1;
    int count = settings.value("hosts/size",0).toInt();
    if (count < 0 || count >= 4096) return 1;
    int slot = count + 1;
    for (int n = 1; n <= count; ++n) {
        QString prefix = QString("hosts/%1/").arg(n);
        if (QUuid(settings.value(prefix + "uuid").toString()) != uuid) continue;
        if (slot <= count) return 1;
        auto old = settings.value(prefix + "srvcert").toByteArray();
        if (!old.isEmpty() && QSslCertificate(old) != peer) return 1;
        slot = n;
    }
    QString prefix = QString("hosts/%1/").arg(slot);
    settings.setValue(prefix + "uuid",args[2]);
    settings.setValue(prefix + "manualaddress",args[3]);
    settings.setValue(prefix + "manualport",port);
    if (!settings.contains(prefix + "hostname")) settings.setValue(prefix + "hostname",args[3]);
    settings.setValue(prefix + "srvcert",peer.toPem());
    if (slot > count) settings.setValue("hosts/size",slot);
    settings.sync();
    return settings.status() == QSettings::NoError ? 0 : 1;
}
