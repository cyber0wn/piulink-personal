cmake_minimum_required(VERSION 3.15)
project(PiuLinkSuiteResume LANGUAGES CXX)
add_library(PiuLinkSuiteResume SHARED SuiteResume.cpp)
target_compile_features(PiuLinkSuiteResume PRIVATE cxx_std_17)
target_compile_definitions(PiuLinkSuiteResume PRIVATE UNICODE _UNICODE NOMINMAX)
target_compile_options(PiuLinkSuiteResume PRIVATE $<$<CXX_COMPILER_ID:MSVC>:/utf-8>)
set_property(TARGET PiuLinkSuiteResume PROPERTY MSVC_RUNTIME_LIBRARY MultiThreaded)
target_include_directories(PiuLinkSuiteResume PRIVATE
    "${WIX_PACKAGES}/wixtoolset.bootstrapperapplicationapi/6.0.0/build/native/include"
    "${WIX_PACKAGES}/wixtoolset.wixstandardbootstrapperapplicationfunctionapi/6.0.0/lib/native/include")
target_link_libraries(PiuLinkSuiteResume PRIVATE advapi32 shell32 ole32 oleaut32 uuid comsuppw)

add_executable(TestUpgradePlan EXCLUDE_FROM_ALL TestUpgradePlan.cpp)
target_compile_features(TestUpgradePlan PRIVATE cxx_std_17)
target_include_directories(TestUpgradePlan PRIVATE
    "${WIX_PACKAGES}/wixtoolset.bootstrapperapplicationapi/6.0.0/build/native/include")
