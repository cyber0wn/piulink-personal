#include <windows.h>
#include <commctrl.h>
#include <msi.h>
#include <tlhelp32.h>
#include <shlobj.h>
#include <shldisp.h>
#include <exdisp.h>
#include <wrl/client.h>
#include <comdef.h>
#include <string>
#include <vector>
#include <BootstrapperApplicationTypes.h>
#include <BAFunctions.h>
#include "InstallFolder.h"
#include "UpgradePlan.h"

using Microsoft::WRL::ComPtr;

namespace {
struct Role {
    const wchar_t* package;
    const wchar_t* executable;
    const wchar_t* arguments;
    std::wstring path;
    bool resume = false;
};

Role roles[] = {{L"Host", L"PiuLink.Host.exe", L"--silent"}, {L"Client", L"PiuLink.Client.Rust.exe", L""}};
ComPtr<IBootstrapperEngine> engine;
bool removingHost = false;
bool interactive = false;
bool keepInstallFolder = false;
std::wstring defaultInstallFolder;
std::wstring savedInstallFolder;
HWND setupWindow = nullptr;

std::wstring RoleFolder(const std::wstring& root, const Role& role) {
    return root + L"\\PiuLink " + role.package;
}

std::wstring InstalledRoleFolder(const Role& role) {
    const auto key = std::wstring(L"Software\\ATIPiu Labs\\PiuLink ") + role.package;
    wchar_t path[MAX_PATH]{};
    DWORD bytes = sizeof(path);
    if (RegGetValueW(HKEY_LOCAL_MACHINE, key.c_str(), L"InstallLocation", RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
                     nullptr, path, &bytes) == ERROR_SUCCESS) {
        std::wstring folder(path);
        while (!folder.empty() && folder.back() == L'\\') folder.pop_back();
        if (!folder.empty()) return folder;
    }
    return RoleFolder(defaultInstallFolder, role);
}

void CancelInvalidLocation(BOOL& cancel) {
    engine->Log(BOOTSTRAPPER_LOG_LEVEL_ERROR,
        L"The installation directory is not protected or has an unregistered component directory.");
    if (interactive) {
        const auto message = keepInstallFolder
            ? L"当前安装的位置不符合权限要求。请让管理员检查原安装目录及其父目录的权限，再重试升级。现有安装已保留。"
            : L"请选择固定本地磁盘上仅管理员可修改的程序目录，或使用默认安装位置。";
        MessageBoxW(setupWindow, message, L"PiuLink Windows", MB_OK | MB_ICONERROR);
    }
    cancel = TRUE;
}

bool ValidateInstallRoot(std::wstring& root, const Role& role) {
    NormalizeInstallFolder(root);
    const bool isDefault = _wcsicmp(root.c_str(), defaultInstallFolder.c_str()) == 0;
    if (!isDefault && !SafeInstallFolder(root)) return false;
    auto roleFolder = RoleFolder(root, role);
    const auto attributes = GetFileAttributesW(roleFolder.c_str());
    if (attributes == INVALID_FILE_ATTRIBUTES) {
        const auto error = GetLastError();
        return error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND;
    }
    if (!(attributes & FILE_ATTRIBUTE_DIRECTORY) || (attributes & FILE_ATTRIBUTE_REPARSE_POINT)) return false;
    if (isDefault) return true;
    // Reuse only this component's registered folder during upgrade.
    return keepInstallFolder &&
           _wcsicmp(roleFolder.c_str(), InstalledRoleFolder(role).c_str()) == 0 &&
           SafeInstallFolder(roleFolder);
}

bool ConfirmDefaultFolder() {
    const auto explanation = L"所选目录或其上级目录允许普通用户修改，无法安全安装。建议直接在目标盘新建专用目录（如 D:\\PiuLink），或改用默认安装位置：\n\n";
    const auto message = std::wstring(explanation) + defaultInstallFolder;
    return MessageBoxW(setupWindow, message.c_str(), L"PiuLink Windows",
                       MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) == IDYES;
}

void PlanInstallFolder(const Role& role, BOOL& cancel) {
    wchar_t chosen[MAX_PATH]{};
    SIZE_T length = ARRAYSIZE(chosen);
    if (FAILED(engine->FormatString(L"[InstallFolder]", chosen, &length))) {
        CancelInvalidLocation(cancel);
        return;
    }
    std::wstring root = keepInstallFolder ? savedInstallFolder : chosen;
    if (!ValidateInstallRoot(root, role)) {
        auto fallback = defaultInstallFolder;
        if (!interactive || keepInstallFolder || !ValidateInstallRoot(fallback, role)) {
            CancelInvalidLocation(cancel);
            return;
        }
        if (!ConfirmDefaultFolder()) {
            cancel = TRUE;
            return;
        }
        root = std::move(fallback);
        engine->Log(BOOTSTRAPPER_LOG_LEVEL_STANDARD, L"User selected the default installation folder.");
    }
    if (FAILED(engine->SetVariableString(L"InstallFolder", root.c_str(), FALSE))) CancelInvalidLocation(cancel);
}
UpgradePlan upgradePlan;

void RemoveOwnedStartup() {
    HKEY key;
    if (RegOpenKeyExW(HKEY_CURRENT_USER, L"Software\\Microsoft\\Windows\\CurrentVersion\\Run",
                      0, KEY_QUERY_VALUE | KEY_SET_VALUE, &key) != ERROR_SUCCESS) return;
    wchar_t command[32768]{};
    DWORD bytes = sizeof(command);
    if (RegGetValueW(key, nullptr, L"PiuLink Host", RRF_RT_REG_SZ, nullptr, command, &bytes) == ERROR_SUCCESS) {
        const auto quoted = L"\"" + roles[0].path + L"\"";
        if (!_wcsicmp(command, quoted.c_str()) || !_wcsicmp(command, (quoted + L" --silent").c_str()) ||
            !_wcsicmp(command, (quoted + L" --sign-in").c_str()))
            RegDeleteValueW(key, L"PiuLink Host");
    }
    RegCloseKey(key);
}

HRESULT DetectLocalHost() {
    LONGLONG rustHost = 0;
    const HRESULT engineType = engine->GetVariableNumeric(L"PiuLinkSuiteUsesRust", &rustHost);
    if (FAILED(engineType)) return engineType;
    constexpr auto key = L"SYSTEM\\CurrentControlSet\\Services\\SunshineService";
    HKEY service = nullptr;
    auto status = RegOpenKeyExW(HKEY_LOCAL_MACHINE, key, 0, KEY_QUERY_VALUE, &service);
    if (status == ERROR_FILE_NOT_FOUND)
        return engine->SetVariableNumeric(L"PiuLinkInstallHost", 1);
    if (status != ERROR_SUCCESS) return HRESULT_FROM_WIN32(status);
    wchar_t path[32768]{};
    DWORD bytes = sizeof(path);
    status = RegGetValueW(service, nullptr, L"ImagePath", RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ, nullptr, path, &bytes);
    RegCloseKey(service);
    if (status != ERROR_SUCCESS) return HRESULT_FROM_WIN32(status);

    std::wstring image(path);
    if (image.size() >= 2 && image.front() == L'"' && image.back() == L'"')
        image = image.substr(1, image.size() - 2);
    const auto tools = InstalledRoleFolder(roles[0]) + L"\\engine\\tools\\";
    const bool ours = !_wcsicmp(image.c_str(), (tools + L"PiuLink.Engine.Service.exe").c_str()) ||
                      !_wcsicmp(image.c_str(), (tools + L"sunshinesvc.exe").c_str());
    if (!ours) {
        // The legacy MSI removes SunshineService during a major upgrade.
        // Preserve another product's registration if it has taken over that name.
        const bool installedHost = GetFileAttributesW(roles[0].path.c_str()) != INVALID_FILE_ATTRIBUTES;
        const auto rustService = InstalledRoleFolder(roles[0]) + L"\\engine\\piulink-stream-service.exe";
        const bool installedRust = GetFileAttributesW(rustService.c_str()) != INVALID_FILE_ATTRIBUTES;
        if (installedHost && (!rustHost || !installedRust)) {
            engine->Log(BOOTSTRAPPER_LOG_LEVEL_ERROR,
                L"The legacy PiuLink Host and an independent Sunshine installation share a service name. The upgrade cannot safely remove the legacy Host.");
            if (interactive) MessageBoxW(setupWindow,
                L"旧版 PiuLink 被控端和独立 Sunshine 共用服务名。请先核对旧版服务归属，再升级，以免中断现有串流。",
                L"PiuLink Windows", MB_OK | MB_ICONERROR);
            return HRESULT_FROM_WIN32(ERROR_SERVICE_EXISTS);
        }
        if (rustHost) {
            engine->Log(BOOTSTRAPPER_LOG_LEVEL_STANDARD,
                L"Preserving the independent Sunshine registration and installing both PiuLink components.");
        } else {
            engine->Log(BOOTSTRAPPER_LOG_LEVEL_STANDARD,
                L"Preserving the independent Sunshine registration and installing the legacy remote controller.");
        }
    }
    return engine->SetVariableNumeric(L"PiuLinkInstallHost", ours || rustHost ? 1 : 0);
}

std::vector<DWORD> CollectSessionPids(const Role& role) {
    std::vector<DWORD> pids;
    DWORD session = 0;
    if (role.path.empty() || !ProcessIdToSessionId(GetCurrentProcessId(), &session) || !session) return pids;
    HANDLE snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if (snapshot == INVALID_HANDLE_VALUE) return pids;
    PROCESSENTRY32W entry{};
    entry.dwSize = sizeof(entry);
    for (BOOL more = Process32FirstW(snapshot, &entry); more; more = Process32NextW(snapshot, &entry)) {
        DWORD otherSession = 0;
        const bool legacyClient = &role == &roles[1] && _wcsicmp(entry.szExeFile, L"PiuLink.Client.exe") == 0;
        if ((!legacyClient && _wcsicmp(entry.szExeFile, role.executable) != 0) ||
            !ProcessIdToSessionId(entry.th32ProcessID, &otherSession) || otherSession != session) continue;
        HANDLE process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, entry.th32ProcessID);
        if (!process) continue;
        wchar_t path[32768];
        DWORD length = ARRAYSIZE(path);
        const auto installedPath = legacyClient ? InstalledRoleFolder(role) + L"\\PiuLink.Client.exe" : role.path;
        if (QueryFullProcessImageNameW(process, 0, path, &length) && !_wcsicmp(installedPath.c_str(), path))
            pids.push_back(entry.th32ProcessID);
        CloseHandle(process);
    }
    CloseHandle(snapshot);
    return pids;
}

DWORD RunningInThisSession(const Role& role) {
    const auto pids = CollectSessionPids(role);
    return pids.empty() ? 0 : pids.front();
}

BOOL CALLBACK PostCloseMatchingWindow(HWND hwnd, LPARAM param) {
    const auto* pids = reinterpret_cast<const std::vector<DWORD>*>(param);
    DWORD windowPid = 0;
    GetWindowThreadProcessId(hwnd, &windowPid);
    for (DWORD pid : *pids) {
        if (pid == windowPid) {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
            break;
        }
    }
    return TRUE;
}

void WaitForPidsToExit(const std::vector<DWORD>& pids, DWORD timeoutMs) {
    std::vector<HANDLE> handles;
    for (DWORD pid : pids) {
        if (HANDLE h = OpenProcess(SYNCHRONIZE, FALSE, pid)) handles.push_back(h);
    }
    if (!handles.empty()) {
        const DWORD count = static_cast<DWORD>(handles.size() > MAXIMUM_WAIT_OBJECTS ? MAXIMUM_WAIT_OBJECTS : handles.size());
        WaitForMultipleObjects(count, handles.data(), TRUE, timeoutMs);
        for (HANDLE h : handles) CloseHandle(h);
    }
}

void CloseRunningRole(const Role& role) {
    auto pids = CollectSessionPids(role);
    if (pids.empty()) return;

    if (&role == &roles[0] && GetFileAttributesW(role.path.c_str()) != INVALID_FILE_ATTRIBUTES) {
        std::wstring cmd = L"\"" + role.path + L"\" --exit";
        STARTUPINFOW si{sizeof(si)};
        PROCESS_INFORMATION pi{};
        if (CreateProcessW(role.path.c_str(), cmd.data(), nullptr, nullptr, FALSE,
                           CREATE_NO_WINDOW, nullptr, nullptr, &si, &pi)) {
            WaitForSingleObject(pi.hProcess, 2500);
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
        }
        WaitForPidsToExit(pids, 2500);
        pids = CollectSessionPids(role);
    }

    if (!pids.empty()) {
        EnumWindows(PostCloseMatchingWindow, reinterpret_cast<LPARAM>(&pids));
        WaitForPidsToExit(pids, 1500);
        pids = CollectSessionPids(role);
    }

    for (DWORD pid : pids) {
        if (HANDLE h = OpenProcess(PROCESS_TERMINATE | SYNCHRONIZE, FALSE, pid)) {
            TerminateProcess(h, 0);
            WaitForSingleObject(h, 2000);
            CloseHandle(h);
        }
    }
}

// Ask the interactive desktop shell to launch the installed program. This also keeps
// the tray application in the desktop user's context if Setup was started elevated.
HRESULT LaunchFromDesktop(const Role& role) {
    ComPtr<IShellWindows> windows;
    HRESULT hr = CoCreateInstance(CLSID_ShellWindows, nullptr, CLSCTX_LOCAL_SERVER, IID_PPV_ARGS(&windows));
    if (FAILED(hr)) return hr;
    _variant_t empty, desktop(static_cast<long>(CSIDL_DESKTOP));
    long window = 0;
    ComPtr<IDispatch> dispatch;
    hr = windows->FindWindowSW(&desktop, &empty, SWC_DESKTOP, &window, SWFO_NEEDDISPATCH, &dispatch);
    if (FAILED(hr) || !dispatch) return FAILED(hr) ? hr : E_FAIL;
    ComPtr<IServiceProvider> provider;
    if (FAILED(hr = dispatch.As(&provider))) return hr;
    ComPtr<IShellBrowser> browser;
    if (FAILED(hr = provider->QueryService(SID_STopLevelBrowser, IID_PPV_ARGS(&browser)))) return hr;
    ComPtr<IShellView> view;
    if (FAILED(hr = browser->QueryActiveShellView(&view))) return hr;
    ComPtr<IDispatch> background;
    if (FAILED(hr = view->GetItemObject(SVGIO_BACKGROUND, IID_PPV_ARGS(&background)))) return hr;
    ComPtr<IShellFolderViewDual> folder;
    if (FAILED(hr = background.As(&folder))) return hr;
    ComPtr<IDispatch> application;
    if (FAILED(hr = folder->get_Application(&application))) return hr;
    ComPtr<IShellDispatch2> shell;
    if (FAILED(hr = application.As(&shell))) return hr;
    return shell->ShellExecute(_bstr_t(role.path.c_str()), _variant_t(role.arguments), empty,
                               _variant_t(L"open"), _variant_t(static_cast<long>(SW_SHOWNORMAL)));
}

HRESULT LaunchAsSetupUser(const Role& role) {
    HANDLE token;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)) return HRESULT_FROM_WIN32(GetLastError());
    TOKEN_ELEVATION elevation{};
    DWORD size = 0;
    BOOL known = GetTokenInformation(token, TokenElevation, &elevation, sizeof(elevation), &size);
    CloseHandle(token);
    if (!known || elevation.TokenIsElevated) return E_ACCESSDENIED;
    SHELLEXECUTEINFOW launch{sizeof(launch)};
    launch.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    launch.lpFile = role.path.c_str();
    launch.lpParameters = role.arguments;
    launch.nShow = SW_SHOWNORMAL;
    return ShellExecuteExW(&launch) ? S_OK : HRESULT_FROM_WIN32(GetLastError());
}

void Log(const Role& role, const wchar_t* action, unsigned long value) {
    wchar_t message[160];
    swprintf_s(message, L"PiuLink suite resume: %s %s (0x%lx)", role.package, action, value);
    engine->Log(BOOTSTRAPPER_LOG_LEVEL_STANDARD, message);
}

HRESULT WINAPI OnMessage(BA_FUNCTIONS_MESSAGE message, const LPVOID args, LPVOID results, LPVOID) {
    if (message == BA_FUNCTIONS_MESSAGE_ONTHEMELOADED) {
        setupWindow = static_cast<const BA_FUNCTIONS_ONTHEMELOADED_ARGS*>(args)->hWnd;
    } else if (message == BA_FUNCTIONS_MESSAGE_ONDETECTCOMPLETE) {
        if (keepInstallFolder) {
            engine->SetVariableString(L"InstallFolder", savedInstallFolder.c_str(), FALSE);
            engine->SetVariableNumeric(L"WixStdBASuppressOptionsUI", 1);
        }
    } else if (message == BA_FUNCTIONS_MESSAGE_ONPLANBEGIN) {
        upgradePlan.Begin();
    } else if (message == BA_FUNCTIONS_MESSAGE_ONPLANRELATEDBUNDLETYPE) {
        const auto& bundle = *static_cast<const BA_ONPLANRELATEDBUNDLETYPE_ARGS*>(args);
        auto& result = *static_cast<BA_ONPLANRELATEDBUNDLETYPE_RESULTS*>(results);
        try { upgradePlan.RelatedType(bundle.wzBundleCode, result.requestedType); }
        catch (const std::bad_alloc&) { result.fCancel = TRUE; }
    } else if (message == BA_FUNCTIONS_MESSAGE_ONPLANRELATEDBUNDLE) {
        const auto& bundle = *static_cast<const BA_ONPLANRELATEDBUNDLE_ARGS*>(args);
        const auto& result = *static_cast<const BA_ONPLANRELATEDBUNDLE_RESULTS*>(results);
        upgradePlan.RelatedRequest(bundle.wzBundleCode, result.requestedState);
    } else if (message == BA_FUNCTIONS_MESSAGE_ONPLANPACKAGEBEGIN) {
        const auto& pkg = *static_cast<const BA_ONPLANPACKAGEBEGIN_ARGS*>(args);
        auto& plan = *static_cast<BA_ONPLANPACKAGEBEGIN_RESULTS*>(results);
        if (upgradePlan.WouldRemoveNewerComponent(pkg)) {
            static_cast<BA_ONPLANPACKAGEBEGIN_RESULTS*>(results)->fCancel = TRUE;
            wchar_t reason[256];
            swprintf_s(reason, L"PiuLink suite upgrade stopped before applying changes: installed %s is newer than the bundled MSI and the previous suite is scheduled for removal. Use a suite with an equal or newer %s.", pkg.wzPackageId, pkg.wzPackageId);
            engine->Log(BOOTSTRAPPER_LOG_LEVEL_ERROR, reason);
        }
        if (!plan.fCancel && plan.requestedState == BOOTSTRAPPER_REQUEST_STATE_PRESENT) {
            try {
                for (const auto& role : roles) {
                    if (!wcscmp(pkg.wzPackageId, role.package)) PlanInstallFolder(role, plan.fCancel);
                }
            } catch (const std::bad_alloc&) { plan.fCancel = TRUE; }
        }
    } else if (message == BA_FUNCTIONS_MESSAGE_ONEXECUTEPACKAGEBEGIN) {
        const auto& pkg = *static_cast<const BA_ONEXECUTEPACKAGEBEGIN_ARGS*>(args);
        if (pkg.fExecute && !wcscmp(pkg.wzPackageId, L"Host"))
            removingHost = pkg.action == BOOTSTRAPPER_ACTION_STATE_UNINSTALL;
        if (!pkg.fExecute || (pkg.action != BOOTSTRAPPER_ACTION_STATE_INSTALL &&
            pkg.action != BOOTSTRAPPER_ACTION_STATE_REPAIR && pkg.action != BOOTSTRAPPER_ACTION_STATE_MINOR_UPGRADE))
            return S_OK;
        for (auto& role : roles) {
            if (wcscmp(pkg.wzPackageId, role.package) != 0) continue;
            const DWORD pid = RunningInThisSession(role);
            role.resume = pid != 0;
            if (pid) {
                Log(role, L"was running", pid);
                CloseRunningRole(role);
                Log(role, L"closed before upgrade", RunningInThisSession(role));
            }
        }
    } else if (message == BA_FUNCTIONS_MESSAGE_ONAPPLYCOMPLETE) {
        const auto& apply = *static_cast<const BA_ONAPPLYCOMPLETE_ARGS*>(args);
        if (FAILED(apply.hrStatus)) return S_OK;
        if (removingHost && GetFileAttributesW(roles[0].path.c_str()) == INVALID_FILE_ATTRIBUTES) {
            const auto error = GetLastError();
            if (error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND) RemoveOwnedStartup();
        }
        const HRESULT com = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
        for (auto& role : roles) {
            if (!role.resume) continue;
            role.resume = false;
            if (apply.restart != BOOTSTRAPPER_APPLY_RESTART_NONE || RunningInThisSession(role) ||
                GetFileAttributesW(role.path.c_str()) == INVALID_FILE_ATTRIBUTES) continue;
            HRESULT hr = E_FAIL;
            try { hr = LaunchFromDesktop(role); } catch (const _com_error& error) { hr = error.Error(); }
            if (FAILED(hr) && !RunningInThisSession(role)) hr = LaunchAsSetupUser(role);
            Log(role, L"desktop launch", hr);
        }
        if (SUCCEEDED(com)) CoUninitialize();
    } else {
        return E_NOTIMPL;
    }
    return S_OK;
}
} // namespace

extern "C" __declspec(dllexport) HRESULT WINAPI BAFunctionsCreate(const BA_FUNCTIONS_CREATE_ARGS* args,
                                                                  BA_FUNCTIONS_CREATE_RESULTS* result) {
    engine = args->pEngine;
    interactive = args->pCommand->display == BOOTSTRAPPER_DISPLAY_FULL;
    PWSTR folder = nullptr;
    HRESULT hr = SHGetKnownFolderPath(FOLDERID_ProgramFilesX64, 0, nullptr, &folder);
    if (FAILED(hr)) return hr;
    try {
        defaultInstallFolder = std::wstring(folder) + L"\\ATIPiu Labs";
        for (auto& role : roles) {
            const auto installed = InstalledRoleFolder(role);
            role.path = installed + L"\\" + role.executable;
            if (GetFileAttributesW(role.path.c_str()) == INVALID_FILE_ATTRIBUTES &&
                installed == RoleFolder(defaultInstallFolder, role)) continue;
            savedInstallFolder = installed.substr(0, installed.find_last_of(L'\\'));
            keepInstallFolder = true;
        }
        hr = DetectLocalHost();
    } catch (const std::bad_alloc&) { hr = E_OUTOFMEMORY; }
    CoTaskMemFree(folder);
    result->pfnBAFunctionsProc = OnMessage;
    result->pvBAFunctionsProcContext = nullptr;
    return hr;
}

extern "C" __declspec(dllexport) void WINAPI BAFunctionsDestroy(const BA_FUNCTIONS_DESTROY_ARGS*, BA_FUNCTIONS_DESTROY_RESULTS*) {
    engine.Reset();
}
