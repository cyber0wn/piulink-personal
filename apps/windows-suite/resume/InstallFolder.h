#pragma once

#include <aclapi.h>
#include <sddl.h>
#include <algorithm>
#include <cwctype>
#include <string>

inline void NormalizeInstallFolder(std::wstring& path) {
    std::replace(path.begin(), path.end(), L'/', L'\\');
    while (path.size() > 3 && path.back() == L'\\') path.pop_back();
}

inline bool CurrentProcessHasAdminMembership() {
    SID_IDENTIFIER_AUTHORITY ntAuthority = SECURITY_NT_AUTHORITY;
    PSID adminGroup = nullptr;
    if (!AllocateAndInitializeSid(&ntAuthority, 2, SECURITY_BUILTIN_DOMAIN_RID, DOMAIN_ALIAS_RID_ADMINS,
                                  0, 0, 0, 0, 0, 0, &adminGroup)) return false;
    BOOL isAdmin = FALSE;
    bool checked = CheckTokenMembership(nullptr, adminGroup, &isAdmin) && isAdmin;
    if (!checked) {
        // Burn BA UI runs with a filtered (unelevated) UAC split token during Plan.
        // Check the linked elevated token so administrators can pick their own folders before UAC.
        HANDLE token = nullptr;
        if (OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)) {
            TOKEN_ELEVATION_TYPE elevationType = TokenElevationTypeDefault;
            DWORD size = sizeof(elevationType);
            if (GetTokenInformation(token, TokenElevationType, &elevationType, size, &size) &&
                elevationType == TokenElevationTypeLimited) {
                TOKEN_LINKED_TOKEN linked{};
                size = sizeof(linked);
                if (GetTokenInformation(token, TokenLinkedToken, &linked, size, &size) && linked.LinkedToken) {
                    checked = CheckTokenMembership(linked.LinkedToken, adminGroup, &isAdmin) && isAdmin;
                    CloseHandle(linked.LinkedToken);
                }
            }
            CloseHandle(token);
        }
    }
    FreeSid(adminGroup);
    return checked;
}

inline bool CurrentAdminUserSid(PSID sid) {
    if (!CurrentProcessHasAdminMembership()) return false;

    HANDLE token = nullptr;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)) return false;
    DWORD needed = 0;
    GetTokenInformation(token, TokenUser, nullptr, 0, &needed);
    bool match = false;
    if (needed > 0) {
        std::string buffer(needed, '\0');
        if (GetTokenInformation(token, TokenUser, buffer.data(), needed, &needed)) {
            auto* user = reinterpret_cast<TOKEN_USER*>(buffer.data());
            match = user->User.Sid && EqualSid(sid, user->User.Sid);
        }
    }
    CloseHandle(token);
    return match;
}

inline bool TrustedInstallerPrincipal(PSID sid, bool inheritedCreator = false) {
    if (IsWellKnownSid(sid, WinBuiltinAdministratorsSid) || IsWellKnownSid(sid, WinLocalSystemSid) ||
        (inheritedCreator && IsWellKnownSid(sid, WinCreatorOwnerSid)) ||
        CurrentAdminUserSid(sid)) return true;
    PSID installer = nullptr;
    if (!ConvertStringSidToSidW(L"S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464", &installer))
        return false;
    const bool trusted = EqualSid(sid, installer);
    LocalFree(installer);
    return trusted;
}

inline bool ProtectedDirectory(HANDLE directory, bool installParent) {
    PSECURITY_DESCRIPTOR descriptor = nullptr;
    PSID owner = nullptr;
    PACL acl = nullptr;
    if (GetSecurityInfo(directory, SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                        &owner, nullptr, &acl, nullptr, &descriptor) != ERROR_SUCCESS) return false;

    bool protectedDirectory = owner && acl && TrustedInstallerPrincipal(owner);
    constexpr DWORD replace = DELETE | WRITE_DAC | WRITE_OWNER | FILE_DELETE_CHILD |
                              FILE_WRITE_EA | FILE_WRITE_ATTRIBUTES | GENERIC_WRITE | GENERIC_ALL;
    constexpr DWORD write = replace | FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY;
    for (DWORD i = 0; protectedDirectory && i < acl->AceCount; ++i) {
        void* raw = nullptr;
        if (!GetAce(acl, i, &raw)) {
            protectedDirectory = false;
            break;
        }
        const auto& header = *static_cast<ACE_HEADER*>(raw);
        const bool inheritOnly = (header.AceFlags & INHERIT_ONLY_ACE) != 0;
        if (inheritOnly && (!installParent || !(header.AceFlags & (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE)))) continue;
        if (header.AceType == ACCESS_ALLOWED_ACE_TYPE) {
            auto& ace = *static_cast<ACCESS_ALLOWED_ACE*>(raw);
            const DWORD mask = installParent ? write : replace;
            if ((ace.Mask & mask) && !TrustedInstallerPrincipal(&ace.SidStart, inheritOnly))
                protectedDirectory = false;
        } else if (header.AceType != ACCESS_DENIED_ACE_TYPE) {
            protectedDirectory = false;
        }
    }
    LocalFree(descriptor);
    return protectedDirectory;
}

inline bool SafeInstallFolder(std::wstring& path) {
    NormalizeInstallFolder(path);
    if (path.size() < 4 || path[1] != L':' || path[2] != L'\\' ||
        path.find_first_of(L":/\"<>|?*[]", 2) != std::wstring::npos) return false;
    // Leave room for the role directories and the longest bundled Qt and engine paths.
    if (path.size() < 4 || path.size() > MAX_PATH - 120) return false;
    for (size_t start = 3; start < path.size();) {
        auto end = path.find(L'\\', start);
        if (end == std::wstring::npos) end = path.size();
        if (start == end || path[end - 1] == L'.' || path[end - 1] == L' ') return false;
        start = end + 1;
    }
    const auto drive = path.substr(0, 3);
    DWORD flags = 0;
    if (GetDriveTypeW(drive.c_str()) != DRIVE_FIXED ||
        !GetVolumeInformationW(drive.c_str(), nullptr, 0, nullptr, nullptr, &flags, nullptr, 0) ||
        !(flags & FILE_PERSISTENT_ACLS)) return false;

    // Walk from the drive down. Ancestors may allow creating unrelated folders,
    // but no unprivileged user may replace a component of the chosen path.
    size_t end = 3;
    HANDLE parent = INVALID_HANDLE_VALUE;
    bool safe = false;
    while (true) {
        const auto prefix = path.substr(0, end);
        HANDLE directory = CreateFileW(prefix.c_str(), READ_CONTROL | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr, OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
        if (directory == INVALID_HANDLE_VALUE) {
            // The parent must pass the inheritance check for children the installer creates.
            safe = GetLastError() == ERROR_FILE_NOT_FOUND && parent != INVALID_HANDLE_VALUE &&
                   ProtectedDirectory(parent, true);
            break;
        }
        if (parent != INVALID_HANDLE_VALUE) CloseHandle(parent);
        parent = directory;
        BY_HANDLE_FILE_INFORMATION info{};
        if (!GetFileInformationByHandle(directory, &info) ||
            !(info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) ||
            (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT)) break;
        if (!ProtectedDirectory(directory, end == path.size())) break;
        if (end == path.size()) {
            safe = true;
            break;
        }
        const auto start = end == 3 ? end : end + 1;
        end = path.find(L'\\', start);
        if (end == std::wstring::npos) end = path.size();
    }
    if (parent != INVALID_HANDLE_VALUE) CloseHandle(parent);
    return safe;
}
