#include <QByteArray>
#include <QDir>
#include <QFile>
#include <QSaveFile>
// NSS uses "slots" as a struct member.
#undef slots
#include <nss.h>
#include <pk11pub.h>
#include <keyhi.h>
#include <cryptohi.h>
#include <secitem.h>
#include <memory>

bool signDeviceTranscript(const QString& directory, const QByteArray& text, QByteArray& spki, QByteArray& signature) {
    if (NSS_InitReadWrite(("sql:" + directory).toUtf8().constData()) != SECSuccess) return false;
    // This helper process handles one signature, and NSS owns only this database.
    auto slot = std::unique_ptr<PK11SlotInfo, decltype(&PK11_FreeSlot)>(PK11_GetInternalKeySlot(), PK11_FreeSlot);
    if (!slot || (PK11_NeedUserInit(slot.get()) && PK11_InitPin(slot.get(), nullptr, "") != SECSuccess) ||
        PK11_Authenticate(slot.get(), PR_TRUE, nullptr) != SECSuccess) return false;
    QFile idFile(directory + "/key.id");
    SECKEYPrivateKey* handle = nullptr;
    if (idFile.exists()) {
        if (!idFile.open(QIODevice::ReadOnly) || idFile.size() > 128) return false;
        QByteArray id = idFile.readAll();
        SECItem item{siBuffer, reinterpret_cast<unsigned char*>(id.data()), static_cast<unsigned>(id.size())};
        handle = PK11_FindKeyByKeyID(slot.get(), &item, nullptr);
    } else {
        unsigned char p256[] = {0x06,0x08,0x2A,0x86,0x48,0xCE,0x3D,0x03,0x01,0x07};
        SECItem curve{siBuffer,p256,sizeof(p256)};
        SECKEYPublicKey* pub = nullptr;
        handle = PK11_GenerateKeyPairWithFlags(slot.get(), CKM_EC_KEY_PAIR_GEN, &curve, &pub,
            PK11_ATTR_TOKEN | PK11_ATTR_PRIVATE | PK11_ATTR_SENSITIVE | PK11_ATTR_UNEXTRACTABLE, nullptr);
        if (pub) SECKEY_DestroyPublicKey(pub);
        if (!handle) return false;
        SECItem* id = PK11_GetLowLevelKeyIDForPrivateKey(handle);
        QSaveFile destination(idFile.fileName());
        bool saved = id && destination.open(QIODevice::WriteOnly) &&
            destination.write(reinterpret_cast<const char*>(id->data),id->len) == id->len && destination.commit();
        if (id) SECITEM_FreeItem(id,PR_TRUE);
        if (!saved) { PK11_DeleteTokenPrivateKey(handle,PR_FALSE); return false; }
    }
    auto key = std::unique_ptr<SECKEYPrivateKey, decltype(&SECKEY_DestroyPrivateKey)>(handle, SECKEY_DestroyPrivateKey);
    if (!key) return false;
    SECItem flag{};
    if (PK11_ReadRawAttribute(PK11_TypePrivKey, key.get(), CKA_EXTRACTABLE, &flag) != SECSuccess) return false;
    const bool protectedKey = flag.len == 1 && flag.data[0] == CK_FALSE;
    SECITEM_FreeItem(&flag,PR_FALSE);
    if (!protectedKey) return false;
    auto pub = std::unique_ptr<SECKEYPublicKey, decltype(&SECKEY_DestroyPublicKey)>(SECKEY_ConvertToPublicKey(key.get()),SECKEY_DestroyPublicKey);
    if (!pub) return false;
    SECItem* der = SECKEY_EncodeDERSubjectPublicKeyInfo(pub.get());
    if (!der) return false;
    spki = QByteArray(reinterpret_cast<const char*>(der->data),der->len);
    SECITEM_FreeItem(der,PR_TRUE);
    SECItem sig{};
    if (SEC_SignData(&sig,reinterpret_cast<const unsigned char*>(text.constData()),text.size(),key.get(),
        SEC_OID_ANSIX962_ECDSA_SHA256_SIGNATURE) != SECSuccess) return false;
    signature = QByteArray(reinterpret_cast<const char*>(sig.data),sig.len);
    SECITEM_FreeItem(&sig,PR_FALSE);
    return true;
}
