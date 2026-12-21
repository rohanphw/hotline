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
