#pragma once
#include <filesystem>
namespace piulink {
std::filesystem::path usbip_helper();
bool controller_available();
}
