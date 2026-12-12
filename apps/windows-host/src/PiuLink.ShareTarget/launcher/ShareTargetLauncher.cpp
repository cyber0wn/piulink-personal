#include <windows.h>
#include <shellapi.h>
#include <cstdint>
#include <string>
#include <vector>

namespace {

using hostfxr_handle = void*;

struct hostfxr_initialize_parameters {
    size_t size;
    const wchar_t* host_path;
    const wchar_t* dotnet_root;
};

using hostfxr_initialize_for_dotnet_command_line_fn = int32_t(__cdecl*)(
    int argc,
    const wchar_t** argv,
    const hostfxr_initialize_parameters* parameters,
    hostfxr_handle* host_context_handle);
using hostfxr_run_app_fn = int32_t(__cdecl*)(hostfxr_handle host_context_handle);
using hostfxr_close_fn = int32_t(__cdecl*)(hostfxr_handle host_context_handle);

std::wstring GetModulePath() {
    std::wstring buffer(MAX_PATH, L'\0');
    for (;;) {
        const DWORD length = GetModuleFileNameW(nullptr, buffer.data(), static_cast<DWORD>(buffer.size()));
        if (length == 0) {
            return {};
        }
        if (length < buffer.size() - 1) {
            buffer.resize(length);
            return buffer;
        }
        if (buffer.size() >= 32768) {
            return {};
        }
        buffer.resize(buffer.size() * 2);
    }
}

std::wstring ParentDirectory(const std::wstring& path) {
    const size_t pos = path.find_last_of(L"\\/");
    if (pos == std::wstring::npos) {
        return {};
    }
    return path.substr(0, pos);
}

int FailStartup(const wchar_t* message, int code) {
    MessageBoxW(nullptr, message, L"PiuLink 文件分享", MB_OK | MB_ICONERROR);
    return code != 0 ? code : 1;
}

}  // namespace

int WINAPI wWinMain(HINSTANCE, HINSTANCE, PWSTR, int) {
    const std::wstring exePath = GetModulePath();
    const std::wstring launcherDir = ParentDirectory(exePath);
    const std::wstring rootDir = ParentDirectory(launcherDir);
    if (exePath.empty() || rootDir.empty()) {
        return FailStartup(L"无法确定 PiuLink Host 安装目录。", 1);
    }

    const std::wstring hostfxrPath = rootDir + L"\\hostfxr.dll";
    const std::wstring managedAssembly = rootDir + L"\\PiuLink.ShareTarget.dll";

    HMODULE hostfxr = LoadLibraryExW(hostfxrPath.c_str(), nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
    if (!hostfxr) {
        return FailStartup(L"无法加载 PiuLink 共享 .NET 运行时 (hostfxr.dll)。", 1);
    }

    const auto initFn = reinterpret_cast<hostfxr_initialize_for_dotnet_command_line_fn>(
        GetProcAddress(hostfxr, "hostfxr_initialize_for_dotnet_command_line"));
    const auto runFn = reinterpret_cast<hostfxr_run_app_fn>(
        GetProcAddress(hostfxr, "hostfxr_run_app"));
    const auto closeFn = reinterpret_cast<hostfxr_close_fn>(
        GetProcAddress(hostfxr, "hostfxr_close"));

    if (!initFn || !runFn || !closeFn) {
        FreeLibrary(hostfxr);
        return FailStartup(L"hostfxr.dll 缺少必需的启动入口。", 1);
    }

    int argc = 0;
    LPWSTR* rawArgv = CommandLineToArgvW(GetCommandLineW(), &argc);
    std::vector<const wchar_t*> managedArgv;
    managedArgv.push_back(managedAssembly.c_str());
    if (rawArgv) {
        for (int i = 1; i < argc; ++i) {
            managedArgv.push_back(rawArgv[i]);
        }
    }

    hostfxr_initialize_parameters params{};
    params.size = sizeof(hostfxr_initialize_parameters);
    params.host_path = exePath.c_str();
    params.dotnet_root = rootDir.c_str();

    hostfxr_handle handle = nullptr;
    const int32_t initRc = initFn(static_cast<int>(managedArgv.size()), managedArgv.data(), &params, &handle);
    if (rawArgv) {
        LocalFree(rawArgv);
    }
    if (initRc != 0 && initRc != 1 && initRc != 2) {
        if (handle) {
            closeFn(handle);
        }
        FreeLibrary(hostfxr);
        return FailStartup(L"无法初始化 PiuLink 文件分享组件。", initRc);
    }
    if (!handle) {
        FreeLibrary(hostfxr);
        return FailStartup(L"无法获取 PiuLink 文件分享运行时上下文。", initRc);
    }

    const int32_t exitCode = runFn(handle);
    closeFn(handle);
    FreeLibrary(hostfxr);
    return exitCode;
}
