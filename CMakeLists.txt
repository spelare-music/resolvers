if(CMAKE_SOURCE_DIR STREQUAL CMAKE_CURRENT_SOURCE_DIR)
    cmake_minimum_required(VERSION 3.21.1)
    project(SpelareResolvers LANGUAGES NONE)
    set(TOMAHAWK_RESOLVER_INSTALL_DIR "share/tomahawk/resolvers" CACHE STRING "Resolver bundle install directory")
endif()

find_package(Python3 3.10 REQUIRED COMPONENTS Interpreter)

set(TOMAHAWK_PROVIDER_HELPER "" CACHE FILEPATH "Prebuilt Spelare provider helper")
set(TOMAHAWK_BOTGUARD_HELPER "" CACHE FILEPATH "Prebuilt Spelare BotGuard helper")
set(TOMAHAWK_RESOLVER_TARGET "" CACHE STRING "OS and CPU for cross-built resolver bundles")
set(TOMAHAWK_RESOLVER_CARGO_TARGET_DIR "${CMAKE_CURRENT_BINARY_DIR}/cargo-target" CACHE PATH "Cargo output for resolver helpers")
if(CMAKE_CROSSCOMPILING AND (NOT TOMAHAWK_PROVIDER_HELPER OR NOT TOMAHAWK_BOTGUARD_HELPER OR NOT TOMAHAWK_RESOLVER_TARGET))
    message(FATAL_ERROR "Cross builds require both prebuilt helpers and TOMAHAWK_RESOLVER_TARGET.")
endif()

set(provider_helper "${TOMAHAWK_PROVIDER_HELPER}")
set(botguard_helper "${TOMAHAWK_BOTGUARD_HELPER}")
if(NOT provider_helper OR NOT botguard_helper)
    find_program(CARGO_EXECUTABLE cargo REQUIRED HINTS "$ENV{HOME}/.cargo/bin" "$ENV{USERPROFILE}/.cargo/bin")
endif()

if(NOT provider_helper)
    set(provider_helper "${TOMAHAWK_RESOLVER_CARGO_TARGET_DIR}/release/tomahawk-spelare-resolver${CMAKE_EXECUTABLE_SUFFIX}")
    file(GLOB_RECURSE provider_sources CONFIGURE_DEPENDS
        "spelare/bridge/*.rs" "spelare/bridge/Cargo.toml"
        "spelare/spelare-core/*.rs" "spelare/spelare-core/Cargo.toml"
        "spelare/spelare-providers/*.rs" "spelare/spelare-providers/Cargo.toml"
        "spelare/vendor/*.rs" "spelare/vendor/Cargo.toml")
    add_custom_command(OUTPUT "${provider_helper}"
        COMMAND "${CARGO_EXECUTABLE}" build --locked --release
            --manifest-path "${CMAKE_CURRENT_SOURCE_DIR}/spelare/Cargo.toml"
            --package tomahawk-spelare-resolver --target-dir "${TOMAHAWK_RESOLVER_CARGO_TARGET_DIR}"
        DEPENDS spelare/Cargo.toml spelare/Cargo.lock ${provider_sources}
        VERBATIM)
endif()

if(NOT botguard_helper)
    set(botguard_helper "${TOMAHAWK_RESOLVER_CARGO_TARGET_DIR}/release/spelare-botguard-helper${CMAKE_EXECUTABLE_SUFFIX}")
    add_custom_command(OUTPUT "${botguard_helper}"
        COMMAND "${CARGO_EXECUTABLE}" build --locked --release
            --manifest-path "${CMAKE_CURRENT_SOURCE_DIR}/spelare/spelare-botguard-helper/Cargo.toml"
            --target-dir "${TOMAHAWK_RESOLVER_CARGO_TARGET_DIR}"
        DEPENDS spelare/spelare-botguard-helper/Cargo.toml spelare/spelare-botguard-helper/Cargo.lock
            spelare/spelare-botguard-helper/src/main.rs
        VERBATIM)
endif()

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
set(chart_helper "${CMAKE_CURRENT_BINARY_DIR}/spelare-charts${CMAKE_EXECUTABLE_SUFFIX}")
add_custom_command(OUTPUT "${chart_helper}"
    COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${provider_helper}" "${chart_helper}"
    DEPENDS "${provider_helper}"
    VERBATIM)
add_custom_target(resolver-bundles ALL DEPENDS ${resolver_bundles} "${chart_helper}")
install(FILES ${resolver_bundles} DESTINATION "${TOMAHAWK_RESOLVER_INSTALL_DIR}")
install(PROGRAMS "${chart_helper}" DESTINATION "${TOMAHAWK_RESOLVER_INSTALL_DIR}")
