// The call engine shim: wraps tgcalls behind the C interface in hotline_calls.h.

#include "hotline_calls.h"

#import <AVFoundation/AVFoundation.h>
#import <CoreAudio/CoreAudio.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreVideo/CoreVideo.h>

#include <array>
#include <set>
#include <thread>
#include "BroadcastAudioCore.h"
#include "BroadcastVideoDecoder.h"
#include <map>
#include <atomic>
#include <memory>
#include <mutex>
#include <string>
#include <vector>

#include "FakeAudioDeviceModule.h"
#include "Instance.h"
#include "StaticThreads.h"
#include "VideoCaptureInterface.h"
#include "desktop_capturer/DesktopCaptureSourceManager.h"
#include "group/GroupInstanceCustomImpl.h"
#include "v2/InstanceV2Impl.h"
#include "v2/InstanceV2ReferenceImpl.h"

#include "api/audio/audio_device.h"
#include "api/audio/create_audio_device_module.h"
#include "api/environment/environment_factory.h"
#include "api/video/i420_buffer.h"
#include "api/video/video_frame.h"
#include "api/video/video_sink_interface.h"
#include "libyuv/convert_from.h"

namespace {

void registerEngines() {
    static std::once_flag once;
    std::call_once(once, [] {
        tgcalls::Register<tgcalls::InstanceV2Impl>();
        tgcalls::Register<tgcalls::InstanceV2ReferenceImpl>();
    });
}

// Every call into the app goes through a gate: under one lock, and only
// while the session is open. Closing takes the same lock, so once `close`
// returns no callback is running or will start, and the app may free what
// its context points at. Recursive, in case the app calls back in from a
// callback.
struct Gate {
    std::recursive_mutex mutex;
    std::atomic<bool> open{true};

    template <typename F> bool run(F &&f) {
        std::lock_guard<std::recursive_mutex> lock(mutex);
        if (!open.load()) {
            return false;
        }
        f();
        return true;
    }

    void close() {
        std::lock_guard<std::recursive_mutex> lock(mutex);
        open.store(false);
    }
};

// Events shared by the call and everything the engine may still call back
// into while it shuts down.
struct Events {
    hc_events table;
    Gate gate;
    // The capture currently sends a screen or window rather than the camera.
    std::atomic<bool> sharing{false};
};

// Converts frames to NV12 pixel buffers and hands them over.
class FrameSink final : public webrtc::VideoSinkInterface<webrtc::VideoFrame> {
public:
    FrameSink(std::shared_ptr<Events> events, int source) : _events(std::move(events)), _source(source) {
    }

    ~FrameSink() override {
        if (_pool) {
            CVPixelBufferPoolRelease(_pool);
        }
    }

    void OnFrame(const webrtc::VideoFrame &frame) override {
        if (!_events->gate.open.load()) {
            return;
        }
        webrtc::scoped_refptr<webrtc::I420BufferInterface> buffer = frame.video_frame_buffer()->ToI420();
        if (!buffer) {
            return;
        }
        if (frame.rotation() != webrtc::kVideoRotation_0) {
            buffer = webrtc::I420Buffer::Rotate(*buffer, frame.rotation());
        }
        const int width = buffer->width();
        const int height = buffer->height();
        if (width <= 0 || height <= 0) {
            return;
        }
        if (!_pool || width != _width || height != _height) {
            if (_pool) {
                CVPixelBufferPoolRelease(_pool);
                _pool = nullptr;
            }
            NSDictionary *attributes = @{
                (id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange),
                (id)kCVPixelBufferWidthKey : @(width),
                (id)kCVPixelBufferHeightKey : @(height),
                (id)kCVPixelBufferIOSurfacePropertiesKey : @{},
                (id)kCVPixelBufferMetalCompatibilityKey : @YES,
            };
            if (CVPixelBufferPoolCreate(kCFAllocatorDefault, nullptr, (__bridge CFDictionaryRef)attributes, &_pool) != kCVReturnSuccess) {
                _pool = nullptr;
                return;
            }
            _width = width;
            _height = height;
        }
        CVPixelBufferRef pixels = nullptr;
        if (CVPixelBufferPoolCreatePixelBuffer(kCFAllocatorDefault, _pool, &pixels) != kCVReturnSuccess || !pixels) {
            return;
        }
        CVPixelBufferLockBaseAddress(pixels, 0);
        libyuv::I420ToNV12(
            buffer->DataY(), buffer->StrideY(), buffer->DataU(), buffer->StrideU(), buffer->DataV(), buffer->StrideV(),
            static_cast<uint8_t *>(CVPixelBufferGetBaseAddressOfPlane(pixels, 0)),
            static_cast<int>(CVPixelBufferGetBytesPerRowOfPlane(pixels, 0)),
            static_cast<uint8_t *>(CVPixelBufferGetBaseAddressOfPlane(pixels, 1)),
            static_cast<int>(CVPixelBufferGetBytesPerRowOfPlane(pixels, 1)), width, height);
        CVPixelBufferUnlockBaseAddress(pixels, 0);
        // Ownership of the buffer passes to the receiver; if it has gone
        // meanwhile, the buffer is let go here.
        const bool delivered = _events->gate.run([&] { _events->table.frame(_events->table.ctx, _source, pixels); });
        if (!delivered) {
            CVPixelBufferRelease(pixels);
        }
    }

private:
    std::shared_ptr<Events> _events;
    int _source = 0;
    CVPixelBufferPoolRef _pool = nullptr;
    int _width = 0;
    int _height = 0;
};

webrtc::scoped_refptr<webrtc::AudioDeviceModule> createAudioDevice(webrtc::TaskQueueFactory *factory) {
    return webrtc::CreateAudioDeviceModule(webrtc::CreateEnvironment(factory), webrtc::AudioDeviceModule::kPlatformDefaultAudio);
}

// -- devices chosen in Settings ----------------------------------------------

struct MediaSettings {
    std::string input;
    std::string output;
    std::string camera;
    bool noiseSuppression = true;
};

// Guards the settings and the registries of running calls below. Taken
// before a call's or group's own mutex, never after.
std::mutex &mediaMutex() {
    static std::mutex mutex;
    return mutex;
}

MediaSettings &mediaSettings() {
    static MediaSettings settings;
    return settings;
}

std::set<hc_call *> &liveCalls() {
    static std::set<hc_call *> calls;
    return calls;
}

MediaSettings currentMedia() {
    std::lock_guard<std::mutex> lock(mediaMutex());
    return mediaSettings();
}

struct DeviceEntry {
    std::string id;
    std::string name;
    bool isDefault = false;
};

template <typename T>
bool audioProperty(AudioObjectID object, AudioObjectPropertySelector selector, AudioObjectPropertyScope scope, T &out) {
    AudioObjectPropertyAddress address = {selector, scope, 0};
    UInt32 size = sizeof(T);
    return AudioObjectGetPropertyData(object, &address, 0, nullptr, &size, &out) == noErr && size == sizeof(T);
}

std::string audioString(AudioObjectID object, AudioObjectPropertySelector selector) {
    CFStringRef text = nullptr;
    if (!audioProperty(object, selector, kAudioObjectPropertyScopeGlobal, text) || !text) {
        return {};
    }
    const char *utf8 = [(__bridge NSString *)text UTF8String];
    std::string result = utf8 ? utf8 : "";
    CFRelease(text);
    return result;
}

bool hasChannels(AudioObjectID device, bool input) {
    AudioObjectPropertyAddress address = {
        kAudioDevicePropertyStreamConfiguration, input ? kAudioObjectPropertyScopeInput : kAudioObjectPropertyScopeOutput, 0};
    UInt32 size = 0;
    if (AudioObjectGetPropertyDataSize(device, &address, 0, nullptr, &size) != noErr || size < sizeof(AudioBufferList)) {
        return false;
    }
    std::vector<uint8_t> storage(size);
    auto list = reinterpret_cast<AudioBufferList *>(storage.data());
    if (AudioObjectGetPropertyData(device, &address, 0, nullptr, &size, list) != noErr) {
        return false;
    }
    for (UInt32 i = 0; i < list->mNumberBuffers; ++i) {
        if (list->mBuffers[i].mNumberChannels > 0) {
            return true;
        }
    }
    return false;
}

// Visible CoreAudio devices that can record (`input`) or play, by UID: the
// same ids tgcalls matches when switching WebRTC's devices.
std::vector<DeviceEntry> audioDevices(bool input) {
    std::vector<DeviceEntry> result;
    AudioObjectPropertyAddress address = {kAudioHardwarePropertyDevices, kAudioObjectPropertyScopeGlobal, 0};
    UInt32 size = 0;
    if (AudioObjectGetPropertyDataSize(kAudioObjectSystemObject, &address, 0, nullptr, &size) != noErr) {
        return result;
    }
    std::vector<AudioObjectID> ids(size / sizeof(AudioObjectID));
    if (ids.empty() || AudioObjectGetPropertyData(kAudioObjectSystemObject, &address, 0, nullptr, &size, ids.data()) != noErr) {
        return result;
    }
    ids.resize(size / sizeof(AudioObjectID));
    AudioObjectID fallback = kAudioObjectUnknown;
    audioProperty(kAudioObjectSystemObject,
        input ? kAudioHardwarePropertyDefaultInputDevice : kAudioHardwarePropertyDefaultOutputDevice,
        kAudioObjectPropertyScopeGlobal, fallback);
    for (const auto device : ids) {
        UInt32 hidden = 0;
        if (audioProperty(device, kAudioDevicePropertyIsHidden, kAudioObjectPropertyScopeGlobal, hidden) && hidden) {
            continue;
        }
        if (!hasChannels(device, input)) {
            continue;
        }
        DeviceEntry entry;
        entry.id = audioString(device, kAudioDevicePropertyDeviceUID);
        if (entry.id.empty()) {
            continue;
        }
        entry.name = audioString(device, kAudioObjectPropertyName);
        if (entry.name.empty()) {
            entry.name = entry.id;
        }
        entry.isDefault = device == fallback;
        result.push_back(std::move(entry));
    }
    return result;
}

std::vector<DeviceEntry> cameras() {
    std::vector<DeviceEntry> result;
    @autoreleasepool {
        AVCaptureDevice *fallback = [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeVideo];
        for (AVCaptureDevice *device in [AVCaptureDevice devicesWithMediaType:AVMediaTypeVideo]) {
            const char *uid = device.uniqueID.UTF8String;
            const char *name = device.localizedName.UTF8String;
            if (!uid || !*uid) {
                continue;
            }
            DeviceEntry entry;
            entry.id = uid;
            entry.name = name && *name ? name : uid;
            entry.isDefault = fallback && [fallback.uniqueID isEqualToString:device.uniqueID];
            result.push_back(std::move(entry));
        }
    }
    return result;
}

// The chosen audio device if it is present, else "".
std::string chosenAudio(const std::string &wanted, bool input) {
    if (wanted.empty()) {
        return {};
    }
    for (const auto &device : audioDevices(input)) {
        if (device.id == wanted) {
            return wanted;
        }
    }
    return {};
}

// What to switch a running call to: the chosen device, or else the current
// system default by its id (WebRTC on macOS has no "default" to go back to).
std::string switchAudioTarget(const std::string &wanted, bool input) {
    std::string fallback;
    for (const auto &device : audioDevices(input)) {
        if (!wanted.empty() && device.id == wanted) {
            return wanted;
        }
        if (device.isDefault) {
            fallback = device.id;
        }
    }
    return fallback;
}

// The chosen camera if it is connected, else "" (the default camera).
std::string chosenCamera(const std::string &wanted) {
    if (wanted.empty()) {
        return {};
    }
    @autoreleasepool {
        NSString *uid = [NSString stringWithUTF8String:wanted.c_str()];
        return uid && [AVCaptureDevice deviceWithUniqueID:uid] ? wanted : std::string();
    }
}

} // namespace

struct hc_call {
    std::shared_ptr<Events> events;
    std::unique_ptr<tgcalls::Instance> instance;
    std::shared_ptr<tgcalls::VideoCaptureInterface> capture;
    std::shared_ptr<FrameSink> remoteSink;
    std::shared_ptr<FrameSink> localSink;
    std::mutex mutex;
    // The capture is set to a screen or window (sharing, or stopped sharing
    // with the camera off), not the camera.
    bool onScreen = false;
    // The camera chosen in Settings, "" for the default one. Under `mutex`.
    std::string cameraId;

    // Create the capture for the camera, or for a screen when `screen` is given.
    void ensureCapture(const char *screen = nullptr) {
        if (capture) {
            return;
        }
        onScreen = screen != nullptr;
        capture = tgcalls::VideoCaptureInterface::Create(
            tgcalls::StaticThreads::getThreads(), screen ? std::string(screen) : cameraId, screen != nullptr);
        capture->setOutput(localSink);
        auto shared = events;
        capture->setOnFatalError([shared] {
            shared->gate.run([&] {
                if (shared->sharing.exchange(false) && shared->table.screen_ended) {
                    shared->table.screen_ended(shared->table.ctx);
                }
            });
        });
    }

    // A different camera was chosen: switch now unless a screen is being sent.
    void switchCamera(const std::string &id) {
        std::lock_guard<std::mutex> lock(mutex);
        cameraId = id;
        if (capture && !onScreen) {
            capture->switchToDevice(cameraId, false);
            instance->sendVideoDeviceUpdated();
        }
    }
};

int hc_screen_access(int request) {
    if (@available(macOS 10.15, *)) {
        if (CGPreflightScreenCaptureAccess()) {
            return 1;
        }
        return request && CGRequestScreenCaptureAccess() ? 1 : 0;
    }
    return 1;
}

size_t hc_capture_sources(hc_capture_source *out, size_t capacity) {
    size_t count = 0;
    for (const auto type : {tgcalls::DesktopCaptureType::Screen, tgcalls::DesktopCaptureType::Window}) {
        tgcalls::DesktopCaptureSourceManager manager(type);
        for (const auto &source : manager.sources()) {
            if (count >= capacity) {
                return count;
            }
            const bool window = source.isWindow();
            const std::string title = window ? source.title() : std::string();
            if (window && title.empty()) {
                continue;
            }
            hc_capture_source &entry = out[count++];
            memset(&entry, 0, sizeof(entry));
            strlcpy(entry.key, source.deviceIdKey().c_str(), sizeof(entry.key));
            strlcpy(entry.title, title.c_str(), sizeof(entry.title));
            entry.is_window = window ? 1 : 0;
            entry.id = source.uniqueId();
        }
    }
    return count;
}

const char *hc_versions(void) {
    registerEngines();
    static std::string joined = [] {
        std::string result;
        auto versions = tgcalls::Meta::Versions();
        for (auto it = versions.rbegin(); it != versions.rend(); ++it) {
            if (!result.empty()) {
                result += ",";
            }
            result += *it;
        }
        return result;
    }();
    return joined.c_str();
}

int hc_max_layer(void) {
    registerEngines();
    return tgcalls::Meta::MaxLayer();
}

void hc_request_access(int video) {
    for (AVMediaType type in video ? @[AVMediaTypeAudio, AVMediaTypeVideo] : @[AVMediaTypeAudio]) {
        if ([AVCaptureDevice authorizationStatusForMediaType:type] == AVAuthorizationStatusNotDetermined) {
            [AVCaptureDevice requestAccessForMediaType:type completionHandler:^(BOOL granted) {
            }];
        }
    }
}

hc_call *hc_call_start(const hc_config *config, const hc_events *table) {
    registerEngines();
    auto events = std::make_shared<Events>();
    events->table = *table;

    const MediaSettings media = currentMedia();
    auto call = new hc_call();
    call->events = events;
    if (!config->silent) {
        call->cameraId = chosenCamera(media.camera);
    }
    call->remoteSink = std::make_shared<FrameSink>(events, HC_SOURCE_REMOTE);
    call->localSink = std::make_shared<FrameSink>(events, HC_SOURCE_LOCAL);

    auto key = std::make_shared<std::array<uint8_t, tgcalls::EncryptionKey::kSize>>();
    memcpy(key->data(), config->key, tgcalls::EncryptionKey::kSize);

    tgcalls::Config settings;
    settings.initializationTimeout = 30.;
    settings.receiveTimeout = 10.;
    settings.dataSaving = tgcalls::DataSaving::Never;
    settings.enableP2P = config->allow_p2p != 0;
    settings.enableAEC = true;
    settings.enableNS = media.noiseSuppression;
    settings.enableAGC = true;
    settings.enableVolumeControl = true;
    settings.maxApiLayer = config->max_layer;
    settings.customParameters = config->custom_parameters ? config->custom_parameters : "";
    if (config->log_path && *config->log_path) {
        settings.logPath.data = config->log_path;
    }

    std::vector<tgcalls::RtcServer> servers;
    for (size_t i = 0; i < config->server_count; ++i) {
        const hc_server &from = config->servers[i];
        tgcalls::RtcServer server;
        server.id = from.id;
        server.host = from.host ? from.host : "";
        server.port = from.port;
        server.login = from.login ? from.login : "";
        server.password = from.password ? from.password : "";
        server.isTurn = from.is_turn != 0;
        server.isTcp = from.is_tcp != 0;
        servers.push_back(std::move(server));
    }

    if (config->video) {
        call->ensureCapture();
        call->capture->setState(tgcalls::VideoState::Active);
    }

    tgcalls::Descriptor descriptor = {
        .version = config->version ? config->version : "",
        .config = settings,
        .rtcServers = std::move(servers),
        .initialNetworkType = tgcalls::NetworkType::WiFi,
        .encryptionKey = tgcalls::EncryptionKey(std::move(key), config->is_outgoing != 0),
        .mediaDevicesConfig = tgcalls::MediaDevicesConfig{.inputVolume = 1.f, .outputVolume = 1.f},
        .videoCapture = call->capture,
        .stateUpdated =
            [events](tgcalls::State state) {
                int value = HC_STATE_CONNECTING;
                switch (state) {
                case tgcalls::State::Established: value = HC_STATE_ESTABLISHED; break;
                case tgcalls::State::Failed: value = HC_STATE_FAILED; break;
                case tgcalls::State::Reconnecting: value = HC_STATE_RECONNECTING; break;
                default: break;
                }
                events->gate.run([&] { events->table.state(events->table.ctx, value); });
            },
        .signalBarsUpdated =
            [events](int bars) {
                events->gate.run([&] { events->table.signal_bars(events->table.ctx, bars); });
            },
        .remoteMediaStateUpdated =
            [events](tgcalls::AudioState audio, tgcalls::VideoState video) {
                events->gate.run([&] {
                    events->table.remote_media(
                        events->table.ctx, audio == tgcalls::AudioState::Active, video == tgcalls::VideoState::Active);
                });
            },
        .signalingDataEmitted =
            [events](const std::vector<uint8_t> &data) {
                events->gate.run([&] { events->table.signaling(events->table.ctx, data.data(), data.size()); });
            },
        .createAudioDeviceModule = createAudioDevice,
    };
    if (config->silent) {
        descriptor.createAudioDeviceModule = tgcalls::FakeAudioDeviceModule::Creator(nullptr, nullptr, {});
    }

    call->instance = tgcalls::Meta::Create(descriptor.version, std::move(descriptor));
    if (!call->instance) {
        delete call;
        return nullptr;
    }
    call->instance->setIncomingVideoOutput(call->remoteSink);
    call->instance->setMuteMicrophone(false);
    if (!config->silent) {
        const std::string input = chosenAudio(media.input, true);
        const std::string output = chosenAudio(media.output, false);
        if (!input.empty()) {
            call->instance->setAudioInputDevice(input);
        }
        if (!output.empty()) {
            call->instance->setAudioOutputDevice(output);
        }
        std::lock_guard<std::mutex> lock(mediaMutex());
        liveCalls().insert(call);
    }
    return call;
}

void hc_call_receive_signaling(hc_call *call, const uint8_t *data, size_t len) {
    call->instance->receiveSignalingData(std::vector<uint8_t>(data, data + len));
}

void hc_call_set_muted(hc_call *call, int muted) {
    call->instance->setMuteMicrophone(muted != 0);
}

void hc_call_set_video(hc_call *call, int enabled) {
    std::lock_guard<std::mutex> lock(call->mutex);
    if (enabled) {
        const bool fresh = !call->capture;
        call->ensureCapture();
        if (call->onScreen) {
            // Left on a screen after sharing stopped: back to the camera.
            call->onScreen = false;
            call->capture->switchToDevice(call->cameraId, false);
            call->instance->sendVideoDeviceUpdated();
        }
        call->capture->setState(tgcalls::VideoState::Active);
        if (fresh) {
            call->instance->setVideoCapture(call->capture);
        }
    } else if (call->capture) {
        call->capture->setState(tgcalls::VideoState::Inactive);
    }
}

void hc_call_set_screen(hc_call *call, const char *source_key, int camera) {
    std::lock_guard<std::mutex> lock(call->mutex);
    const bool share = source_key && *source_key;
    if (share) {
        const bool fresh = !call->capture;
        call->events->sharing.store(true);
        if (fresh) {
            call->ensureCapture(source_key);
        } else {
            call->onScreen = true;
            call->capture->switchToDevice(source_key, true);
        }
        call->capture->setState(tgcalls::VideoState::Active);
        if (fresh) {
            call->instance->setVideoCapture(call->capture);
        } else {
            call->instance->sendVideoDeviceUpdated();
        }
    } else if (call->capture) {
        call->events->sharing.store(false);
        if (camera) {
            call->onScreen = false;
            call->capture->switchToDevice(call->cameraId, false);
            call->capture->setState(tgcalls::VideoState::Active);
        } else {
            // Stay on the (now idle) screen rather than waking the camera;
            // hc_call_set_video switches back when the camera is wanted.
            call->capture->setState(tgcalls::VideoState::Inactive);
        }
        call->instance->sendVideoDeviceUpdated();
    }
}

int64_t hc_call_relay_id(hc_call *call) {
    return call->instance->getPreferredRelayId();
}

void hc_call_stop(hc_call *call) {
    {
        std::lock_guard<std::mutex> lock(mediaMutex());
        liveCalls().erase(call);
    }
    auto events = call->events;
    if (call->capture) {
        call->capture->setState(tgcalls::VideoState::Inactive);
        call->capture->setOutput(nullptr);
    }
    // The instance must outlive its own shutdown; release it once that is done.
    auto instance = std::shared_ptr<tgcalls::Instance>(call->instance.release());
    auto capture = call->capture;
    auto remoteSink = call->remoteSink;
    auto localSink = call->localSink;
    delete call;
    instance->stop([events, instance, capture, remoteSink, localSink](tgcalls::FinalState) mutable {
        // After this no frame or event reaches the app, so it may let go.
        events->gate.close();
        events->table.stopped(events->table.ctx);
    });
}

// ---------------------------------------------------------------------------
// Group calls
// ---------------------------------------------------------------------------

namespace {

struct GroupEvents {
    hc_group_events table;
    Gate gate;
};

// A request from the engine to name the participants behind audio sources.
class DescriptionTask final : public tgcalls::RequestMediaChannelDescriptionTask {
public:
    DescriptionTask(std::vector<uint32_t> ssrcs, std::function<void(std::vector<tgcalls::MediaChannelDescription> &&)> done)
    : ssrcs(std::move(ssrcs)), done(std::move(done)) {
    }

    void cancel() override {
        cancelled.store(true);
    }

    std::vector<uint32_t> ssrcs;
    std::function<void(std::vector<tgcalls::MediaChannelDescription> &&)> done;
    std::atomic<bool> cancelled{false};
};

// Shared between the handle and engine callbacks, so late callbacks stay safe.
struct GroupState {
    std::shared_ptr<GroupEvents> events;
    std::mutex mutex;
    std::vector<std::shared_ptr<DescriptionTask>> waiting;

    // Answer the task if every source is known; otherwise keep it for later.
    bool tryResolve(const std::shared_ptr<DescriptionTask> &task) {
        if (task->cancelled.load() || !events->gate.open.load()) {
            return true;
        }
        std::vector<tgcalls::MediaChannelDescription> result;
        for (const auto ssrc : task->ssrcs) {
            int64_t participant = 0;
            if (!events->gate.run([&] { participant = events->table.resolve(events->table.ctx, ssrc); })) {
                return true;
            }
            if (!participant) {
                return false;
            }
            tgcalls::MediaChannelDescription description;
            description.type = tgcalls::MediaChannelDescription::Type::Audio;
            description.audioSsrc = ssrc;
            description.userId = participant;
            result.push_back(std::move(description));
        }
        task->done(std::move(result));
        return true;
    }
};

class EndpointSink final : public webrtc::VideoSinkInterface<webrtc::VideoFrame> {
public:
    EndpointSink(std::shared_ptr<GroupEvents> events, std::string endpoint)
    : _events(std::move(events)), _endpoint(std::move(endpoint)) {
        auto relay = std::make_shared<Events>();
        relay->table.ctx = this;
        relay->table.frame = [](void *ctx, int, void *pixels) {
            auto self = static_cast<EndpointSink *>(ctx);
            // Under the group's gate: a frame of the screen share may still
            // be on its way when the group stops and the app lets go.
            const bool delivered = self->_events->gate.run(
                [&] { self->_events->table.frame(self->_events->table.ctx, self->_endpoint.c_str(), pixels); });
            if (!delivered) {
                CVPixelBufferRelease(static_cast<CVPixelBufferRef>(pixels));
            }
        };
        _converter = std::make_unique<FrameSink>(relay, 0);
    }

    void OnFrame(const webrtc::VideoFrame &frame) override {
        _converter->OnFrame(frame);
    }

private:
    std::shared_ptr<GroupEvents> _events;
    std::string _endpoint;
    std::unique_ptr<FrameSink> _converter;
};

} // namespace

bool enqueueAudio(broadcast_audio::Core &core, int64_t timestamp, const std::vector<uint8_t> &bytes);

struct Broadcast {
    dispatch_queue_t queue = dispatch_queue_create("hotline.broadcast", DISPATCH_QUEUE_SERIAL);
    std::shared_ptr<broadcast_audio::Core> audio = std::make_shared<broadcast_audio::Core>();
    std::shared_ptr<broadcast_media::VideoDecoder> decoder = std::make_shared<broadcast_media::VideoDecoder>(false);
    std::shared_ptr<EndpointSink> sink;
    std::atomic<int> generation = 0;
    std::atomic<int> pending = 0;
    int64_t nextUs = 0;

    void play(int attempt, int64_t timestamp, int duration, const std::vector<uint8_t> &sound, const std::vector<uint8_t> &video) {
        if (attempt != generation) return;
        bool audible = enqueueAudio(*audio, timestamp, sound.empty() ? video : sound);
        auto part = video.empty() ? nullptr : broadcast_media::VideoPart::open(decoder, video.data(), video.size());
        int64_t start = std::max(nextUs, audio->nowUs() + 20000);
        nextUs = start + duration * 1000;
        if (audible) audio->play(timestamp, start, 0);
        int last = -1;
        while (part && attempt == generation) {
            auto now = audio->nowUs();
            // Leave the serial decoder time to open the next segment.
            if (now >= nextUs - 60000) break;
            if (now < start) {
                std::this_thread::sleep_for(std::chrono::milliseconds(5));
                continue;
            }
            auto frame = part->frameAt((now - start) / 1e6);
            if (frame && frame->index != last) {
                last = frame->index;
                auto buffer = webrtc::I420Buffer::Copy(frame->width, frame->height, frame->y.data(), frame->strideY,
                    frame->u.data(), frame->strideU, frame->v.data(), frame->strideV);
                auto rotation = frame->rotation;
                if (rotation != 90 && rotation != 180 && rotation != 270) rotation = 0;
                sink->OnFrame(webrtc::VideoFrame::Builder().set_video_frame_buffer(buffer)
                    .set_rotation(static_cast<webrtc::VideoRotation>(rotation)).build());
            }
            std::this_thread::sleep_for(std::chrono::milliseconds(15));
        }
    }
};

struct hc_group {
    std::shared_ptr<Broadcast> stream = std::make_shared<Broadcast>();
    std::shared_ptr<GroupState> state;
    std::unique_ptr<tgcalls::GroupInstanceCustomImpl> instance;
    std::shared_ptr<tgcalls::VideoCaptureInterface> capture;
    // Guards `capture` and `cameraId` against Settings switching the camera.
    std::mutex mutex;
    // The camera chosen in Settings, "" for the default one.
    std::string cameraId;
    std::shared_ptr<EndpointSink> localSink;
    std::map<std::string, std::shared_ptr<EndpointSink>> sinks;
    // Screen sharing: its own connection, capture and preview.
    std::unique_ptr<tgcalls::GroupInstanceCustomImpl> screen;
    std::shared_ptr<tgcalls::VideoCaptureInterface> screenCapture;
    std::shared_ptr<EndpointSink> screenSink;
    // Bumped on every start and stop, so a late failure of an old share is ignored.
    std::shared_ptr<std::atomic<int>> screenGeneration = std::make_shared<std::atomic<int>>(0);
};

namespace {

std::set<hc_group *> &liveGroups() {
    static std::set<hc_group *> groups;
    return groups;
}

// Shut a screen-sharing connection down without waiting for it.
void stopScreen(hc_group *group) {
    group->screenGeneration->fetch_add(1);
    if (group->screenCapture) {
        group->screenCapture->setState(tgcalls::VideoState::Inactive);
        group->screenCapture->setOutput(nullptr);
    }
    if (group->screen) {
        auto instance = std::shared_ptr<tgcalls::GroupInstanceCustomImpl>(group->screen.release());
        auto capture = group->screenCapture;
        auto sink = group->screenSink;
        instance->stop([instance, capture, sink]() mutable {});
    }
    group->screenCapture = nullptr;
    group->screenSink = nullptr;
}

} // namespace

hc_group *hc_group_start(const hc_group_events *table, const char *log_path, int silent) {
    auto events = std::make_shared<GroupEvents>();
    events->table = *table;
    auto state = std::make_shared<GroupState>();
    state->events = events;

    const MediaSettings media = currentMedia();
    auto group = new hc_group();
    group->state = state;
    group->localSink = std::make_shared<EndpointSink>(events, "");
    if (!silent) {
        group->cameraId = chosenCamera(media.camera);
    }

    tgcalls::GroupInstanceDescriptor descriptor;
    descriptor.threads = tgcalls::StaticThreads::getThreads();
    descriptor.config.need_log = log_path && *log_path;
    if (descriptor.config.need_log) {
        descriptor.config.logPath.data = log_path;
    }
    descriptor.onPlayoutFrame = [audio = group->stream->audio](int16_t *samples, size_t frames, size_t channels, uint32_t rate) {
        audio->render(samples, frames, channels, rate);
    };
    descriptor.networkStateUpdated = [events](tgcalls::GroupNetworkState network) {
        events->gate.run([&] { events->table.connected(events->table.ctx, network.isConnected); });
    };
    descriptor.audioLevelsUpdated = [events](tgcalls::GroupLevelsUpdate const &update) {
        if (update.updates.empty()) {
            return;
        }
        std::vector<hc_level> levels;
        levels.reserve(update.updates.size());
        for (const auto &entry : update.updates) {
            levels.push_back(hc_level{entry.ssrc, entry.value.level, entry.value.voice ? 1 : 0});
        }
        events->gate.run([&] { events->table.levels(events->table.ctx, levels.data(), levels.size()); });
    };
    descriptor.requestMediaChannelDescriptions =
        [state](std::vector<uint32_t> const &ssrcs, std::function<void(std::vector<tgcalls::MediaChannelDescription> &&)> done)
        -> std::shared_ptr<tgcalls::RequestMediaChannelDescriptionTask> {
        auto task = std::make_shared<DescriptionTask>(ssrcs, std::move(done));
        if (!state->tryResolve(task)) {
            std::lock_guard<std::mutex> lock(state->mutex);
            state->waiting.push_back(task);
        }
        return task;
    };
    descriptor.videoContentType = tgcalls::VideoContentType::Generic;
    descriptor.initialEnableNoiseSuppression = media.noiseSuppression;
    if (silent) {
        descriptor.createAudioDeviceModule = tgcalls::FakeAudioDeviceModule::Creator(nullptr, nullptr, {});
    } else {
        descriptor.createAudioDeviceModule = createAudioDevice;
    }

    group->instance = std::make_unique<tgcalls::GroupInstanceCustomImpl>(std::move(descriptor));
    group->instance->setIsMuted(true);
    if (!silent) {
        const std::string input = chosenAudio(media.input, true);
        const std::string output = chosenAudio(media.output, false);
        if (!input.empty()) {
            group->instance->setAudioInputDevice(input);
        }
        if (!output.empty()) {
            group->instance->setAudioOutputDevice(output);
        }
        std::lock_guard<std::mutex> lock(mediaMutex());
        liveGroups().insert(group);
    }
    return group;
}

void hc_group_emit_join_payload(hc_group *group) {
    auto stream = group->stream;
    if (stream->sink) {
        ++stream->generation;
        stream->audio->setActive(false);
        dispatch_async(stream->queue, ^{
            stream->audio->reset();
            stream->nextUs = 0;
        });
    }
    auto events = group->state->events;
    group->instance->emitJoinPayload([events](tgcalls::GroupJoinPayload const &payload) {
        events->gate.run([&] { events->table.join_payload(events->table.ctx, payload.audioSsrc, payload.json.c_str()); });
    });
}

void hc_group_stream_part(hc_group *group, int64_t timestamp, int duration, const uint8_t *audio, size_t audio_size,
                          const uint8_t *video, size_t video_size) {
    auto stream = group->stream;
    if (!stream->sink) {
        stream->sink = std::make_shared<EndpointSink>(group->state->events, "hotline-live");
    }
    if (stream->pending >= 3) return;
    ++stream->pending;
    int attempt = stream->generation;
    stream->audio->setActive(true);
    auto sound = std::make_shared<std::vector<uint8_t>>(audio, audio + audio_size);
    auto picture = std::make_shared<std::vector<uint8_t>>(video, video + video_size);
    dispatch_async(stream->queue, ^{
        stream->play(attempt, timestamp, duration, *sound, *picture);
        --stream->pending;
    });
}

void hc_group_set_join_response(hc_group *group, const char *json) {
    group->instance->setConnectionMode(tgcalls::GroupConnectionMode::GroupConnectionModeRtc);
    group->instance->setJoinResponsePayload(json);
}

void hc_group_set_muted(hc_group *group, int muted) {
    group->instance->setIsMuted(muted != 0);
}

void hc_group_set_video(hc_group *group, int enabled) {
    std::lock_guard<std::mutex> lock(group->mutex);
    if (enabled) {
        if (!group->capture) {
            group->capture =
                tgcalls::VideoCaptureInterface::Create(tgcalls::StaticThreads::getThreads(), group->cameraId, false);
            group->capture->setOutput(group->localSink);
        }
        group->capture->setState(tgcalls::VideoState::Active);
        group->instance->setVideoCapture(group->capture);
    } else if (group->capture) {
        group->capture->setState(tgcalls::VideoState::Inactive);
        group->instance->setVideoCapture(nullptr);
    }
}

void hc_group_set_video_channels(hc_group *group, const hc_video_channel *channels, size_t count) {
    std::vector<tgcalls::VideoChannelDescription> requested;
    std::map<std::string, std::shared_ptr<EndpointSink>> sinks;
    for (size_t i = 0; i < count; ++i) {
        const hc_video_channel &from = channels[i];
        tgcalls::VideoChannelDescription channel;
        channel.audioSsrc = from.audio_ssrc;
        channel.userId = from.participant_id;
        channel.endpointId = from.endpoint;
        for (size_t g = 0; g < from.group_count; ++g) {
            tgcalls::MediaSsrcGroup ssrcGroup;
            ssrcGroup.semantics = from.groups[g].semantics;
            ssrcGroup.ssrcs.assign(from.groups[g].ssrcs, from.groups[g].ssrcs + from.groups[g].count);
            channel.ssrcGroups.push_back(std::move(ssrcGroup));
        }
        channel.minQuality = tgcalls::VideoChannelDescription::Quality::Thumbnail;
        channel.maxQuality = from.quality >= 2 ? tgcalls::VideoChannelDescription::Quality::Full
            : from.quality == 1 ? tgcalls::VideoChannelDescription::Quality::Medium
            : tgcalls::VideoChannelDescription::Quality::Thumbnail;
        requested.push_back(std::move(channel));

        const std::string endpoint = from.endpoint;
        auto existing = group->sinks.find(endpoint);
        if (existing != group->sinks.end()) {
            sinks[endpoint] = existing->second;
        } else {
            auto sink = std::make_shared<EndpointSink>(group->state->events, endpoint);
            group->instance->addIncomingVideoOutput(endpoint, sink);
            sinks[endpoint] = sink;
        }
    }
    // Sinks for endpoints no longer wanted are dropped here; the engine only holds them weakly.
    group->sinks = std::move(sinks);
    group->instance->setRequestedVideoChannels(std::move(requested));
}

void hc_group_participants_changed(hc_group *group) {
    auto state = group->state;
    std::vector<std::shared_ptr<DescriptionTask>> waiting;
    {
        std::lock_guard<std::mutex> lock(state->mutex);
        waiting.swap(state->waiting);
    }
    std::vector<std::shared_ptr<DescriptionTask>> still;
    for (const auto &task : waiting) {
        if (!state->tryResolve(task)) {
            still.push_back(task);
        }
    }
    if (!still.empty()) {
        std::lock_guard<std::mutex> lock(state->mutex);
        state->waiting.insert(state->waiting.end(), still.begin(), still.end());
    }
}

void hc_group_screen_start(hc_group *group, const char *source_key) {
    stopScreen(group);
    auto events = group->state->events;
    const int generation = group->screenGeneration->load();
    auto current = group->screenGeneration;

    group->screenSink = std::make_shared<EndpointSink>(events, HC_SCREEN_ENDPOINT);
    group->screenCapture = tgcalls::VideoCaptureInterface::Create(
        tgcalls::StaticThreads::getThreads(), source_key ? source_key : "", true);
    group->screenCapture->setOutput(group->screenSink);
    group->screenCapture->setOnFatalError([events, current, generation] {
        events->gate.run([&] {
            if (current->load() == generation && events->table.screen_ended) {
                events->table.screen_ended(events->table.ctx);
            }
        });
    });
    group->screenCapture->setState(tgcalls::VideoState::Active);

    tgcalls::GroupInstanceDescriptor descriptor;
    descriptor.threads = tgcalls::StaticThreads::getThreads();
    descriptor.videoContentType = tgcalls::VideoContentType::Screencast;
    descriptor.videoCapture = group->screenCapture;
    // The share carries no sound of its own.
    descriptor.createAudioDeviceModule = tgcalls::FakeAudioDeviceModule::Creator(nullptr, nullptr, {});
    group->screen = std::make_unique<tgcalls::GroupInstanceCustomImpl>(std::move(descriptor));
    group->screen->setIsMuted(true);
    group->screen->emitJoinPayload([events, current, generation](tgcalls::GroupJoinPayload const &payload) {
        events->gate.run([&] {
            if (current->load() == generation && events->table.screen_payload) {
                events->table.screen_payload(events->table.ctx, payload.audioSsrc, payload.json.c_str());
            }
        });
    });
}

void hc_group_screen_set_join_response(hc_group *group, const char *json) {
    if (!group->screen) {
        return;
    }
    group->screen->setConnectionMode(tgcalls::GroupConnectionMode::GroupConnectionModeRtc);
    group->screen->setJoinResponsePayload(json);
}

void hc_group_screen_stop(hc_group *group) {
    stopScreen(group);
}

void hc_group_stop(hc_group *group) {
    {
        std::lock_guard<std::mutex> lock(mediaMutex());
        liveGroups().erase(group);
    }
    ++group->stream->generation;
    group->stream->audio->setActive(false);
    stopScreen(group);
    auto events = group->state->events;
    if (group->capture) {
        group->capture->setState(tgcalls::VideoState::Inactive);
        group->capture->setOutput(nullptr);
    }
    auto instance = std::shared_ptr<tgcalls::GroupInstanceCustomImpl>(group->instance.release());
    auto capture = group->capture;
    auto localSink = group->localSink;
    auto sinks = group->sinks;
    auto state = group->state;
    delete group;
    instance->stop([events, instance, capture, localSink, sinks, state]() mutable {
        // The screen share's connection may still be shutting down; its
        // frames and events go through the same gate, so after this none
        // reaches the app, which may then let go.
        events->gate.close();
        events->table.stopped(events->table.ctx);
    });
}

// ---------------------------------------------------------------------------
// Devices chosen in Settings
// ---------------------------------------------------------------------------

size_t hc_media_devices(int kind, hc_device *out, size_t capacity) {
    std::vector<DeviceEntry> devices;
    switch (kind) {
    case HC_DEVICE_AUDIO_INPUT: devices = audioDevices(true); break;
    case HC_DEVICE_AUDIO_OUTPUT: devices = audioDevices(false); break;
    case HC_DEVICE_CAMERA: devices = cameras(); break;
    default: return 0;
    }
    size_t count = 0;
    for (const auto &device : devices) {
        if (count >= capacity) {
            break;
        }
        // An id that does not fit could never be matched again; leave it out.
        if (device.id.size() >= sizeof(out->id)) {
            continue;
        }
        hc_device &entry = out[count++];
        memset(&entry, 0, sizeof(entry));
        strlcpy(entry.id, device.id.c_str(), sizeof(entry.id));
        strlcpy(entry.name, device.name.c_str(), sizeof(entry.name));
        entry.is_default = device.isDefault ? 1 : 0;
    }
    return count;
}

void hc_media_set(const hc_media *media) {
    MediaSettings next;
    if (media) {
        next.input = media->audio_input ? media->audio_input : "";
        next.output = media->audio_output ? media->audio_output : "";
        next.camera = media->camera ? media->camera : "";
        next.noiseSuppression = media->noise_suppression != 0;
    }
    {
        // Restated at every call start: nothing to look up when nothing changed.
        std::lock_guard<std::mutex> lock(mediaMutex());
        const MediaSettings &previous = mediaSettings();
        if (previous.input == next.input && previous.output == next.output && previous.camera == next.camera
            && previous.noiseSuppression == next.noiseSuppression) {
            return;
        }
    }
    // Device lookups stay outside the lock.
    const std::string input = switchAudioTarget(next.input, true);
    const std::string output = switchAudioTarget(next.output, false);
    const std::string camera = chosenCamera(next.camera);

    std::lock_guard<std::mutex> lock(mediaMutex());
    const MediaSettings previous = mediaSettings();
    mediaSettings() = next;
    // Only what changed is touched, so restating the same choice never
    // interrupts a running call's audio.
    const bool inputChanged = previous.input != next.input && !input.empty();
    const bool outputChanged = previous.output != next.output && !output.empty();
    const bool cameraChanged = previous.camera != next.camera;
    for (hc_call *call : liveCalls()) {
        if (inputChanged) {
            call->instance->setAudioInputDevice(input);
        }
        if (outputChanged) {
            call->instance->setAudioOutputDevice(output);
        }
        if (cameraChanged) {
            call->switchCamera(camera);
        }
    }
    for (hc_group *group : liveGroups()) {
        if (inputChanged) {
            group->instance->setAudioInputDevice(input);
        }
        if (outputChanged) {
            group->instance->setAudioOutputDevice(output);
        }
        if (previous.noiseSuppression != next.noiseSuppression) {
            group->instance->setIsNoiseSuppressionEnabled(next.noiseSuppression);
        }
        if (cameraChanged) {
            std::lock_guard<std::mutex> groupLock(group->mutex);
            group->cameraId = camera;
            if (group->capture) {
                group->capture->switchToDevice(camera, false);
            }
        }
    }
}
