# Hotline's call engine: Telegram's tgcalls library plus a small C shim,
# archived together with WebRTC (tg_owt) into one static library that
# build.rs links. Driven by scripts/calls-engine.sh.
cmake_minimum_required(VERSION 3.20)
project(hotline_calls LANGUAGES C CXX OBJC OBJCXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

set(TGCALLS_DIR "" CACHE PATH "Checkout of TelegramMessenger/tgcalls")
set(DEPS_PREFIX "" CACHE PATH "Prefix holding ffmpeg, dav1d and openh264")
set(OPENSSL_PREFIX "" CACHE PATH "OpenSSL prefix, the one the app links")
set(BREW_PREFIX "/opt/homebrew" CACHE PATH "Homebrew prefix")

find_package(tg_owt REQUIRED)
get_filename_component(OWT_BUILD "${tg_owt_DIR}" ABSOLUTE)

set(tg "${TGCALLS_DIR}/tgcalls")
file(GLOB tgcalls_sources
    ${tg}/*.cpp
    ${tg}/v2/*.cpp
    ${tg}/av1/*.cpp
    ${tg}/group/*.cpp
    ${tg}/desktop_capturer/*.cpp
    ${tg}/utils/*.cpp
    ${tg}/third-party/*.cpp
    ${tg}/platform/darwin/*.cpp
    ${tg}/platform/darwin/*.cc
    ${tg}/platform/darwin/*.m
    ${tg}/platform/darwin/*.mm
    ${TGCALLS_DIR}/macos/Sources/BroadcastAudio/BroadcastAudioClock.cpp
    ${TGCALLS_DIR}/macos/Sources/BroadcastAudio/BroadcastAudioCore.cpp
    ${TGCALLS_DIR}/macos/Sources/BroadcastAudio/BroadcastAudioLevels.cpp
    ${TGCALLS_DIR}/macos/Sources/BroadcastMedia/BroadcastListenerAudio.cpp
    ${TGCALLS_DIR}/macos/Sources/BroadcastMedia/BroadcastMediaIO.cpp
    ${TGCALLS_DIR}/macos/Sources/BroadcastMedia/BroadcastVideoDecoder.cpp
    ${TGCALLS_DIR}/macos/Sources/BroadcastMedia/BroadcastPartHeader.cpp
)
# Tests, and the iOS-only or view-based pieces Hotline does not use.
list(FILTER tgcalls_sources EXCLUDE REGEX
    "Test\\.cpp$|/VideoCameraCapturer\\.mm$|/VideoMetalView\\.mm$|/VideoMetalViewMac\\.mm$|/VideoCaptureView\\.mm$|/VideoSampleBufferView\\.mm$|/VideoSampleBufferViewMac\\.mm$|/CustomExternalCapturer\\.mm$|/DesktopCaptureSourceViewMac\\.mm$")

# The pinned tgcalls v2 engines ignore Config::enableNS and always run noise
# suppression in 1:1 calls. Build patched copies of the two registered engines
# in the build tree, leaving the checkout untouched. Only noise suppression is
# changed: echo cancellation and gain control keep their upstream settings.
# Every anchor must occur exactly once, so an incompatible tgcalls fails here.
function(hc_patch_once file anchor replacement)
    string(FIND "${hc_src}" "${anchor}" first)
    string(FIND "${hc_src}" "${anchor}" last REVERSE)
    if(first EQUAL -1 OR NOT first EQUAL last)
        message(FATAL_ERROR "tgcalls ${file}: noise suppression patch does not apply (anchor not found exactly once)")
    endif()
    string(REPLACE "${anchor}" "${replacement}" patched "${hc_src}")
    set(hc_src "${patched}" PARENT_SCOPE)
endfunction()

set(hc_patched_dir "${CMAKE_CURRENT_BINARY_DIR}/tgcalls-patched/v2")
set(hc_patched_sources)
foreach(name InstanceV2Impl InstanceV2ReferenceImpl)
    set(upstream "${tg}/v2/${name}.cpp")
    if(NOT EXISTS "${upstream}")
        message(FATAL_ERROR "tgcalls: ${upstream} is missing")
    endif()
    set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${upstream}")
    file(READ "${upstream}" hc_src)
    string(FIND "${hc_src}" "_enableNoiseSuppression" existing)
    if(NOT existing EQUAL -1)
        message(FATAL_ERROR "tgcalls ${name}.cpp already defines _enableNoiseSuppression; update the patch")
    endif()
    if(name STREQUAL "InstanceV2Impl")
        hc_patch_once(${name}
            "        std::shared_ptr<Threads> threads\n    ) :\n"
            "        std::shared_ptr<Threads> threads,\n        bool enableNoiseSuppression = true\n    ) :\n")
        hc_patch_once(${name}
            "            audioOptions.noise_suppression = true;\n"
            "            audioOptions.noise_suppression = enableNoiseSuppression;\n")
        hc_patch_once(${name}
            "                            outgoingAudioContent.value(),\n                            _threads\n"
            "                            outgoingAudioContent.value(),\n                            _threads,\n                            _enableNoiseSuppression\n")
        hc_patch_once(${name}
            "    _enableStunMarking(descriptor.config.enableStunMarking),\n"
            "    _enableStunMarking(descriptor.config.enableStunMarking),\n    _enableNoiseSuppression(descriptor.config.enableNS),\n")
        hc_patch_once(${name}
            "    bool _enableStunMarking = false;\n"
            "    bool _enableStunMarking = false;\n    bool _enableNoiseSuppression = true;\n")
    else()
        hc_patch_once(${name}
            "    _enableP2P(descriptor.config.enableP2P),\n"
            "    _enableP2P(descriptor.config.enableP2P),\n    _enableNoiseSuppression(descriptor.config.enableNS),\n")
        hc_patch_once(${name}
            "    bool _enableP2P = false;\n"
            "    bool _enableP2P = false;\n    bool _enableNoiseSuppression = true;\n")
        hc_patch_once(${name}
            "            webrtc::AudioOptions audioSourceOptions;\n"
            "            webrtc::AudioOptions audioSourceOptions;\n            audioSourceOptions.noise_suppression = _enableNoiseSuppression;\n")
    endif()
    # Copy only when different so a reconfigure does not force a rebuild.
    file(WRITE "${hc_patched_dir}/${name}.cpp.tmp" "${hc_src}")
    execute_process(
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different
                "${hc_patched_dir}/${name}.cpp.tmp" "${hc_patched_dir}/${name}.cpp"
        RESULT_VARIABLE hc_copy_result)
    file(REMOVE "${hc_patched_dir}/${name}.cpp.tmp")
    if(NOT hc_copy_result EQUAL 0)
        message(FATAL_ERROR "tgcalls: could not write patched ${name}.cpp")
    endif()
    list(APPEND hc_patched_sources "${hc_patched_dir}/${name}.cpp")
endforeach()
list(LENGTH tgcalls_sources hc_before)
list(FILTER tgcalls_sources EXCLUDE REGEX "/v2/(InstanceV2Impl|InstanceV2ReferenceImpl)\\.cpp$")
list(LENGTH tgcalls_sources hc_after)
math(EXPR hc_removed "${hc_before} - ${hc_after}")
if(NOT hc_removed EQUAL 2)
    message(FATAL_ERROR "tgcalls: expected to replace 2 v2 engine sources, replaced ${hc_removed}")
endif()
list(APPEND tgcalls_sources ${hc_patched_sources})
# Same-directory includes ("SignalingEncryption.h") still resolve to upstream v2.
set_source_files_properties(${hc_patched_sources} PROPERTIES COMPILE_OPTIONS "-iquote;${tg}/v2")

add_library(hotline_calls STATIC hotline_calls.mm broadcast_audio.cpp ${tgcalls_sources})
target_include_directories(hotline_calls PRIVATE
    ${CMAKE_CURRENT_SOURCE_DIR}
    ${TGCALLS_DIR}
    ${tg}
    ${TGCALLS_DIR}/macos/Sources/BroadcastAudio
    ${TGCALLS_DIR}/macos/Sources/BroadcastMedia
    ${DEPS_PREFIX}/include
    ${OPENSSL_PREFIX}/include
    ${BREW_PREFIX}/opt/opus/include
    ${BREW_PREFIX}/opt/opus/include/opus
    ${OWT_BUILD}/../../src/third_party/libyuv/include
)
target_link_libraries(hotline_calls PRIVATE tg_owt::tg_owt)
target_compile_definitions(hotline_calls PRIVATE
    TGCALLS_USE_STD_OPTIONAL
    WEBRTC_APP_TDESKTOP
    RTC_ENABLE_H265
    RTC_ENABLE_VP9
    TGCALLS_ENABLE_OPUS_DRED
    TGCALLS_ENABLE_AV1=1
    TGCALLS_AV1_DECODE_ONLY=1
)
target_compile_options(hotline_calls PRIVATE
    -fobjc-arc -fvisibility=hidden -w
)

# One archive holding the shim, tgcalls and WebRTC, so the Rust build links a
# single library.
add_custom_command(TARGET hotline_calls POST_BUILD
    COMMAND libtool -static -no_warning_for_no_symbols -o libhotline_engine.a
            $<TARGET_FILE:hotline_calls> ${OWT_BUILD}/libtg_owt.a
    WORKING_DIRECTORY ${CMAKE_CURRENT_BINARY_DIR}
    VERBATIM
)
