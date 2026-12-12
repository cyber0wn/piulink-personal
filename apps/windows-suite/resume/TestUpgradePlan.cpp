#include <windows.h>
#include <commctrl.h>
#include <msi.h>
#include <cstdio>
#include <cstdlib>
#include "UpgradePlan.h"

static void Check(bool condition, const char* name) {
    if (!condition) {
        std::fprintf(stderr, "FAIL %s\n", name);
        std::exit(1);
    }
    std::printf("PASS %s\n", name);
}

int main() {
    UpgradePlan plan;
    const auto oldSuite = L"{60FA3D79-C721-4CE4-9902-16309E0ED814}";
    BA_ONPLANPACKAGEBEGIN_ARGS client{};
    client.wzPackageId = L"Client";
    client.state = BOOTSTRAPPER_PACKAGE_STATE_OBSOLETE;
    client.installCondition = BOOTSTRAPPER_PACKAGE_CONDITION_DEFAULT;
    BA_ONPLANPACKAGEBEGIN_ARGS host = client;
    host.wzPackageId = L"Host";
    host.installCondition = BOOTSTRAPPER_PACKAGE_CONDITION_TRUE;

    Check(!plan.WouldRemoveNewerComponent(client), "newer standalone MSI without an older suite");
    plan.RelatedType(oldSuite, BOOTSTRAPPER_RELATED_BUNDLE_PLAN_TYPE_UPGRADE);
    plan.RelatedRequest(L"unrelated", BOOTSTRAPPER_REQUEST_STATE_ABSENT);
    Check(!plan.WouldRemoveNewerComponent(client), "removal of another bundle");
    plan.RelatedRequest(oldSuite, BOOTSTRAPPER_REQUEST_STATE_NONE);
    Check(!plan.WouldRemoveNewerComponent(client), "older bundle left installed");
    plan.RelatedRequest(oldSuite, BOOTSTRAPPER_REQUEST_STATE_ABSENT);
    Check(plan.WouldRemoveNewerComponent(client), "0.2.185.76 plan skips obsolete Client and removes 0.2.185.75");
    Check(plan.WouldRemoveNewerComponent(host), "same protection for obsolete selected Host");
    host.installCondition = BOOTSTRAPPER_PACKAGE_CONDITION_FALSE;
    Check(!plan.WouldRemoveNewerComponent(host), "unselected Host on a client-only installation");
    for (auto state : {BOOTSTRAPPER_PACKAGE_STATE_ABSENT, BOOTSTRAPPER_PACKAGE_STATE_PRESENT}) {
        client.state = state;
        Check(!plan.WouldRemoveNewerComponent(client), "regular client upgrade or repair");
    }
    plan.Begin();
    client.state = BOOTSTRAPPER_PACKAGE_STATE_OBSOLETE;
    plan.RelatedRequest(oldSuite, BOOTSTRAPPER_REQUEST_STATE_FORCE_ABSENT);
    Check(!plan.WouldRemoveNewerComponent(client), "a new plan clears all earlier upgrade information");
    plan.RelatedType(oldSuite, BOOTSTRAPPER_RELATED_BUNDLE_PLAN_TYPE_PATCH);
    plan.RelatedRequest(oldSuite, BOOTSTRAPPER_REQUEST_STATE_ABSENT);
    Check(!plan.WouldRemoveNewerComponent(client), "patch removal does not affect suite upgrade checks");
    plan.RelatedType(oldSuite, BOOTSTRAPPER_RELATED_BUNDLE_PLAN_TYPE_UPGRADE);
    plan.RelatedRequest(oldSuite, BOOTSTRAPPER_REQUEST_STATE_FORCE_ABSENT);
    Check(plan.WouldRemoveNewerComponent(client), "explicit removal of an older suite");
    return 0;
}
