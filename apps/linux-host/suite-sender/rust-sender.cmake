# Passed as CMAKE_PROJECT_INCLUDE by the Linux sender build.
if(NOT CMAKE_CURRENT_SOURCE_DIR STREQUAL CMAKE_SOURCE_DIR)
    return()
endif()

function(piulink_link_linux_sender)
    set(integration "${CMAKE_CURRENT_FUNCTION_LIST_DIR}/../../../engines/rust/integration")
    set(staged "${CMAKE_BINARY_DIR}/piulink")
    set(original "${CMAKE_SOURCE_DIR}/src/stream.cpp")
    set(adapter "${CMAKE_CURRENT_FUNCTION_LIST_DIR}/video_block_adapter.py")
    set(crate "${CMAKE_CURRENT_FUNCTION_LIST_DIR}")
    find_package(Python3 REQUIRED COMPONENTS Interpreter)
    find_program(PIULINK_CARGO cargo REQUIRED)
    file(MAKE_DIRECTORY "${staged}")
    add_custom_command(OUTPUT "${staged}/stream.cpp"
        COMMAND "${Python3_EXECUTABLE}" "${adapter}" "${original}" "${staged}/stream.cpp"
        DEPENDS "${original}" "${adapter}" VERBATIM)
    set(archive "${staged}/target/release/libpiulink_linux_sender.a")
    add_custom_command(OUTPUT "${archive}"
        COMMAND "${PIULINK_CARGO}" build --locked --release --manifest-path "${crate}/Cargo.toml"
                --target-dir "${staged}/target"
        DEPENDS "${crate}/Cargo.toml" "${crate}/Cargo.lock" "${crate}/lib.rs"
                "${integration}/wire/recovery.rs" "${integration}/wire/gf256.rs"
                "${integration}/wire/video_block.rs" VERBATIM)
    add_custom_target(piulink_sender_archive DEPENDS "${archive}")
    add_dependencies(sunshine piulink_sender_archive)
    set_source_files_properties("${original}" PROPERTIES HEADER_FILE_ONLY TRUE)
    target_sources(sunshine PRIVATE "${staged}/stream.cpp")
    set_source_files_properties("${staged}/stream.cpp" PROPERTIES
        COMPILE_OPTIONS "-iquote${CMAKE_SOURCE_DIR}/src;-iquote${crate}")
    if(TARGET vulkan_shaders)
        set_property(SOURCE "${CMAKE_SOURCE_DIR}/src/platform/linux/vulkan_encode.cpp"
            APPEND PROPERTY INCLUDE_DIRECTORIES "${CMAKE_BINARY_DIR}/generated-src")
    endif()
    target_link_libraries(sunshine "${archive}" ${CMAKE_DL_LIBS} pthread m)
    target_link_options(sunshine PRIVATE
        "LINKER:--export-dynamic-symbol=pl_video_block_plan"
        "LINKER:--export-dynamic-symbol=pl_video_block_fill")
endfunction()

cmake_language(DEFER CALL piulink_link_linux_sender)
