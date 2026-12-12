#pragma once

#include <set>
#include <string>
#include <BootstrapperApplicationTypes.h>

// Burn plans the related bundles before planning the two chained MSI packages.
struct UpgradePlan {
    std::set<std::wstring, std::less<>> olderBundles;
    bool removesOlderBundle = false;

    void Begin() {
        olderBundles.clear();
        removesOlderBundle = false;
    }

    void RelatedType(LPCWSTR code, BOOTSTRAPPER_RELATED_BUNDLE_PLAN_TYPE type) {
        if (type == BOOTSTRAPPER_RELATED_BUNDLE_PLAN_TYPE_UPGRADE)
            olderBundles.emplace(code);
    }

    void RelatedRequest(LPCWSTR code, BOOTSTRAPPER_REQUEST_STATE state) {
        if ((state == BOOTSTRAPPER_REQUEST_STATE_ABSENT || state == BOOTSTRAPPER_REQUEST_STATE_FORCE_ABSENT)
            && olderBundles.count(code))
            removesOlderBundle = true;
    }

    bool WouldRemoveNewerComponent(const BA_ONPLANPACKAGEBEGIN_ARGS& package) const {
        return removesOlderBundle && package.state == BOOTSTRAPPER_PACKAGE_STATE_OBSOLETE
            && package.installCondition != BOOTSTRAPPER_PACKAGE_CONDITION_FALSE
            && (!wcscmp(package.wzPackageId, L"Host") || !wcscmp(package.wzPackageId, L"Client"));
    }
};
