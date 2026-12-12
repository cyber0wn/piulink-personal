#include "machine.h"
#include <windows.h>
#include <shlobj.h>
#include <setupapi.h>
#include <cfgmgr32.h>
#include <cwchar>

namespace piulink {
std::filesystem::path usbip_helper() {
    PWSTR raw = nullptr;
    if (FAILED(SHGetKnownFolderPath(FOLDERID_ProgramFilesX64, KF_FLAG_DONT_VERIFY, nullptr, &raw))) return {};
    std::filesystem::path root(raw);
    CoTaskMemFree(raw);
    for (const auto *directory : {L"USBip", L"Sunshine\\scripts\\usbip"}) {
        auto file = root / directory / L"usbip.exe";
        std::error_code error;
        if (std::filesystem::is_regular_file(file, error)) return file;
    }
    return {};
}

bool controller_available() {
    if (usbip_helper().empty()) return false;
    HDEVINFO info = SetupDiGetClassDevsW(nullptr, L"ROOT", nullptr, DIGCF_PRESENT | DIGCF_ALLCLASSES);
    if (info == INVALID_HANDLE_VALUE) return false;
    bool present = false;
    SP_DEVINFO_DATA dev{sizeof(dev)};
    for (DWORD index = 0; SetupDiEnumDeviceInfo(info, index, &dev); ++index) {
        wchar_t service[128]{};
        if (!SetupDiGetDeviceRegistryPropertyW(info, &dev, SPDRP_SERVICE, nullptr, reinterpret_cast<BYTE*>(service), sizeof(service), nullptr)) continue;
        ULONG status = 0, problem = 0;
        if (_wcsicmp(service,L"usbip2_ude") == 0 && CM_Get_DevNode_Status(&status, &problem, dev.DevInst, 0) == CR_SUCCESS &&
            (status & DN_STARTED) && !(status & DN_HAS_PROBLEM)) { present = true; break; }
    }
    SetupDiDestroyDeviceInfoList(info);
    return present;
}
}
