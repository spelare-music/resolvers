if(CMAKE_SOURCE_DIR STREQUAL CMAKE_CURRENT_SOURCE_DIR)
    cmake_minimum_required(VERSION 3.21.1)
    project(SpelareResolvers LANGUAGES NONE)
    set(TOMAHAWK_RESOLVER_INSTALL_DIR "share/tomahawk/resolvers" CACHE STRING "Resolver bundle install directory")
endif()

find_package(Python3 3.10 REQUIRED COMPONENTS Interpreter)

set(TOMAHAWK_PROVIDER_HELPER "" CACHE FILEPATH "Prebuilt Spelare provider helper")
set(TOMAHAWK_BOTGUARD_HELPER "" CACHE FILEPATH "Prebuilt Spelare BotGuard helper")
set(TOMAHAWK_RESOLVER_TARGET "" CACHE STRING "OS and CPU for cross-built resolver bundles")
set(resolver_cargo_target_dir "${CMAKE_CURRENT_BINARY_DIR}/cargo-target")
if(NOT "$ENV{CARGO_TARGET_DIR}" STREQUAL "")
    set(resolver_cargo_target_dir "$ENV{CARGO_TARGET_DIR}")
endif()
set(TOMAHAWK_RESOLVER_CARGO_TARGET_DIR "${resolver_cargo_target_dir}" CACHE PATH "Cargo output for resolver helpers")
get_filename_component(resolver_cargo_target_dir "${TOMAHAWK_RESOLVER_CARGO_TARGET_DIR}" ABSOLUTE
    BASE_DIR "${CMAKE_CURRENT_BINARY_DIR}")
set(resolver_cross_build "${CMAKE_CROSSCOMPILING}")
if(APPLE AND CMAKE_OSX_ARCHITECTURES)
    list(LENGTH CMAKE_OSX_ARCHITECTURES resolver_arch_count)
    if(NOT resolver_arch_count EQUAL 1)
        message(FATAL_ERROR "Resolver bundles require a single macOS architecture. Build one bundle set per architecture.")
    endif()
    if(NOT CMAKE_OSX_ARCHITECTURES STREQUAL CMAKE_HOST_SYSTEM_PROCESSOR)
        set(resolver_cross_build TRUE)
    endif()
    if(TOMAHAWK_RESOLVER_TARGET AND NOT TOMAHAWK_RESOLVER_TARGET STREQUAL "darwin-${CMAKE_OSX_ARCHITECTURES}")
        message(FATAL_ERROR "TOMAHAWK_RESOLVER_TARGET must match CMAKE_OSX_ARCHITECTURES.")
    endif()
endif()
if(resolver_cross_build AND (NOT TOMAHAWK_PROVIDER_HELPER OR NOT TOMAHAWK_BOTGUARD_HELPER OR NOT TOMAHAWK_RESOLVER_TARGET))
    message(FATAL_ERROR "Cross builds require both prebuilt helpers and TOMAHAWK_RESOLVER_TARGET.")
endif()

set(provider_helper "${TOMAHAWK_PROVIDER_HELPER}")
set(botguard_helper "${TOMAHAWK_BOTGUARD_HELPER}")
if(NOT provider_helper OR NOT botguard_helper)
    if(TOMAHAWK_RESOLVER_TARGET)
        string(TOLOWER "${CMAKE_HOST_SYSTEM_NAME}" resolver_host_os)
        string(TOLOWER "${CMAKE_HOST_SYSTEM_PROCESSOR}" resolver_host_cpu)
        if(resolver_host_cpu STREQUAL "amd64")
            set(resolver_host_cpu "x86_64")
        elseif(resolver_host_cpu STREQUAL "aarch64")
            set(resolver_host_cpu "arm64")
        endif()
        if(NOT TOMAHAWK_RESOLVER_TARGET STREQUAL "${resolver_host_os}-${resolver_host_cpu}")
            message(FATAL_ERROR "A resolver target other than the host requires both prebuilt helpers.")
        endif()
    endif()
    find_program(CARGO_EXECUTABLE cargo REQUIRED HINTS "$ENV{HOME}/.cargo/bin" "$ENV{USERPROFILE}/.cargo/bin")
endif()

if(NOT provider_helper)
    set(provider_helper "${resolver_cargo_target_dir}/release/tomahawk-spelare-resolver${CMAKE_EXECUTABLE_SUFFIX}")
    file(GLOB_RECURSE provider_sources CONFIGURE_DEPENDS
        "spelare/bridge/*.rs" "spelare/bridge/Cargo.toml"
        "spelare/spelare-core/*.rs" "spelare/spelare-core/Cargo.toml"
        "spelare/spelare-providers/*.rs" "spelare/spelare-providers/Cargo.toml"
        "spelare/vendor/*.rs" "spelare/vendor/Cargo.toml")
    add_custom_command(OUTPUT "${provider_helper}"
        COMMAND "${CARGO_EXECUTABLE}" build --locked --release
            --manifest-path "${CMAKE_CURRENT_SOURCE_DIR}/spelare/Cargo.toml"
            --package tomahawk-spelare-resolver --target-dir "${resolver_cargo_target_dir}"
        DEPENDS spelare/Cargo.toml spelare/Cargo.lock ${provider_sources}
        USES_TERMINAL
        VERBATIM)
endif()

if(NOT botguard_helper)
    set(botguard_helper "${resolver_cargo_target_dir}/release/spelare-botguard-helper${CMAKE_EXECUTABLE_SUFFIX}")
    file(GLOB_RECURSE botguard_sources CONFIGURE_DEPENDS "spelare/spelare-botguard-helper/src/*.rs")
    add_custom_command(OUTPUT "${botguard_helper}"
        COMMAND "${CARGO_EXECUTABLE}" build --locked --release
            --manifest-path "${CMAKE_CURRENT_SOURCE_DIR}/spelare/spelare-botguard-helper/Cargo.toml"
            --target-dir "${resolver_cargo_target_dir}"
        DEPENDS spelare/spelare-botguard-helper/Cargo.toml spelare/spelare-botguard-helper/Cargo.lock
            ${botguard_sources}
        USES_TERMINAL
        VERBATIM)
endif()
add_custom_target(resolver-botguard-helper DEPENDS "${botguard_helper}")

set(resolver_target_args)
if(TOMAHAWK_RESOLVER_TARGET)
    list(APPEND resolver_target_args --target "${TOMAHAWK_RESOLVER_TARGET}")
endif()

set(resolver_bundles
    "${CMAKE_CURRENT_BINARY_DIR}/tidal.axe"
    "${CMAKE_CURRENT_BINARY_DIR}/spotify.axe"
    "${CMAKE_CURRENT_BINARY_DIR}/soundcloud.axe"
    "${CMAKE_CURRENT_BINARY_DIR}/youtube-music.axe")
set(script_sources)
foreach(resolver IN ITEMS ampache subsonic beets jamendo deezer-metadata lastfm youtube-metadata bandcamp netease deezer)
    list(APPEND resolver_bundles "${CMAKE_CURRENT_BINARY_DIR}/${resolver}.axe")
    file(GLOB_RECURSE resolver_files CONFIGURE_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/catalog/${resolver}/content/*")
    list(APPEND script_sources ${resolver_files})
endforeach()
add_custom_command(OUTPUT ${resolver_bundles}
    COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/package.py" "${CMAKE_CURRENT_BINARY_DIR}"
        --provider-helper "${provider_helper}" --botguard-helper "${botguard_helper}" ${resolver_target_args}
    DEPENDS package.py resolver.js icons/soundcloud.svg icons/spotify.svg icons/tidal.svg icons/youtube-music.svg "${provider_helper}" "${botguard_helper}" ${script_sources}
    VERBATIM)
set(chart_helper_suffix "${CMAKE_EXECUTABLE_SUFFIX}")
if(TOMAHAWK_RESOLVER_TARGET MATCHES "^windows-")
    set(chart_helper_suffix ".exe")
elseif(TOMAHAWK_RESOLVER_TARGET)
    set(chart_helper_suffix "")
endif()
set(chart_helper "${CMAKE_CURRENT_BINARY_DIR}/spelare-charts${chart_helper_suffix}")
add_custom_command(OUTPUT "${chart_helper}"
    COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${provider_helper}" "${chart_helper}"
    DEPENDS "${provider_helper}"
    VERBATIM)
add_custom_target(resolver-bundles ALL DEPENDS ${resolver_bundles} "${chart_helper}")
install(FILES ${resolver_bundles} DESTINATION "${TOMAHAWK_RESOLVER_INSTALL_DIR}")
install(PROGRAMS "${chart_helper}" DESTINATION "${TOMAHAWK_RESOLVER_INSTALL_DIR}")
