cmake_minimum_required(VERSION 3.15)
project(PiuLinkShareTargetLauncher LANGUAGES CXX RC)

add_executable(PiuLink.ShareTarget WIN32
    ShareTargetLauncher.cpp
    ShareTargetLauncher.rc
)

target_compile_features(PiuLink.ShareTarget PRIVATE cxx_std_17)
target_compile_definitions(PiuLink.ShareTarget PRIVATE UNICODE _UNICODE NOMINMAX WIN32_LEAN_AND_MEAN)
target_compile_options(PiuLink.ShareTarget PRIVATE $<$<CXX_COMPILER_ID:MSVC>:/utf-8 /O1 /Os>)
set_property(TARGET PiuLink.ShareTarget PROPERTY MSVC_RUNTIME_LIBRARY MultiThreaded)
target_link_options(PiuLink.ShareTarget PRIVATE $<$<CXX_COMPILER_ID:MSVC>:/MANIFEST:NO /OPT:REF /OPT:ICF>)
target_link_libraries(PiuLink.ShareTarget PRIVATE user32 shell32)
