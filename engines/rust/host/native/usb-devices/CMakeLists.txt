cmake_minimum_required(VERSION 3.22)
project(PiuLinkUsbDevices LANGUAGES C CXX)
if(NOT WIN32 OR NOT MINGW OR NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
    message(FATAL_ERROR "Build with 64-bit MSYS2 UCRT GCC and Boost 1.92.")
endif()
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
# Stabilize the PE header and source paths across clean staging directories.
add_compile_options("-ffile-prefix-map=${CMAKE_CURRENT_SOURCE_DIR}=." "-ffile-prefix-map=${CMAKE_CURRENT_BINARY_DIR}=.")
add_link_options(-Wl,--no-insert-timestamp)
set(F foundation)
set(CORE ${F}/third-party/alkaidlab-ds5-core)
add_library(usb_models STATIC
    ${CORE}/ds5-core/src/ds5_core.c ${CORE}/usbip-core/src/usbip_core.c
    ${F}/src/virtual_usb/uac1_microphone.cpp ds5.cpp)
target_include_directories(usb_models PUBLIC . ${F} ${CORE}/ds5-core/include ${CORE}/usbip-core/include)
add_library(usb_bus STATIC
    machine.cpp ${F}/src/remote_usb/remote_usb_host_controller.cpp
    ${F}/src/remote_usb/loopback_usbip_bridge.cpp ${F}/src/remote_usb/usbip_stale_port_sweep.cpp
    ${F}/src/platform/windows/usbip_device_transport.cpp ${F}/src/platform/windows/audio_default_guard.cpp)
target_compile_definitions(usb_bus PUBLIC WIN32_LEAN_AND_MEAN NOMINMAX _WIN32_WINNT=0x0A00 BOOST_ALL_NO_LIB)
target_link_libraries(usb_bus PUBLIC usb_models boost_filesystem-mt boost_atomic-mt ws2_32 mswsock bcrypt setupapi cfgmgr32 ole32 uuid propsys shell32 advapi32)
add_library(piulink_usb_devices SHARED api.cpp)
set_target_properties(piulink_usb_devices PROPERTIES PREFIX "")
target_link_libraries(piulink_usb_devices PRIVATE usb_bus)
target_link_options(piulink_usb_devices PRIVATE -static -Wl,--exclude-all-symbols)
include(CTest)
if(BUILD_TESTING)
    add_executable(usb_model_test model_test.cpp)
    target_link_libraries(usb_model_test PRIVATE usb_bus piulink_usb_devices)
    target_link_options(usb_model_test PRIVATE -static)
    add_test(NAME usb_models_and_driver_probe COMMAND usb_model_test)
    set_tests_properties(usb_models_and_driver_probe PROPERTIES TIMEOUT 30)
endif()
