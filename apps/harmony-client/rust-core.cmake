# OHOS_ARCH is selected by the SDK toolchain separately for each HAP ABI.
if(OHOS_ARCH STREQUAL "arm64-v8a")
    set(PIULINK_TARGET aarch64-unknown-linux-ohos)
    set(PIULINK_CLANG_TARGET aarch64-linux-ohos)
elseif(OHOS_ARCH STREQUAL "x86_64")
    set(PIULINK_TARGET x86_64-unknown-linux-ohos)
    set(PIULINK_CLANG_TARGET x86_64-linux-ohos)
elseif(OHOS_ARCH STREQUAL "armeabi-v7a")
    set(PIULINK_TARGET armv7-unknown-linux-ohos)
    set(PIULINK_CLANG_TARGET arm-linux-ohos)
else()
    message(FATAL_ERROR "Unsupported PiuLink OS architecture: ${OHOS_ARCH}")
endif()
string(REPLACE "-" "_" PIULINK_TARGET_ENV "${PIULINK_TARGET}")
find_program(PIULINK_CARGO cargo HINTS "$ENV{HOME}/.cargo/bin" "$ENV{USERPROFILE}/.cargo/bin" REQUIRED)
set(PIULINK_MANIFEST "${CMAKE_CURRENT_LIST_DIR}/rust/integration/portable/Cargo.toml")
set(PIULINK_ARCHIVE "${CMAKE_CURRENT_BINARY_DIR}/rust/${PIULINK_TARGET}/release/libpiulink_stream_core.a")
set(PIULINK_OHOS_CFLAGS "--target=${PIULINK_CLANG_TARGET}")
if(CMAKE_SYSROOT)
    set(PIULINK_OHOS_CFLAGS "${PIULINK_OHOS_CFLAGS} --sysroot=${CMAKE_SYSROOT}")
endif()
# Cargo checks the complete transitive dependency graph on each incremental build.
add_custom_target(piulink_rust_archive
    BYPRODUCTS "${PIULINK_ARCHIVE}"
    COMMAND "${CMAKE_COMMAND}" -E env
            "CC_${PIULINK_TARGET_ENV}=${CMAKE_C_COMPILER}"
            "AR_${PIULINK_TARGET_ENV}=${CMAKE_AR}"
            "CFLAGS_${PIULINK_TARGET_ENV}=${PIULINK_OHOS_CFLAGS}"
            "${PIULINK_CARGO}" build --locked --release --target "${PIULINK_TARGET}"
            --manifest-path "${PIULINK_MANIFEST}" --target-dir "${CMAKE_CURRENT_BINARY_DIR}/rust"
    VERBATIM)
add_dependencies(moonlight_nativelib piulink_rust_archive)
target_link_libraries(moonlight_nativelib PRIVATE "${PIULINK_ARCHIVE}")
target_compile_options(moonlight_nativelib PRIVATE $<$<CONFIG:Release>:-ffunction-sections -fdata-sections>)
target_link_options(moonlight_nativelib PRIVATE $<$<CONFIG:Release>:-Wl,--gc-sections -Wl,--strip-debug>)
