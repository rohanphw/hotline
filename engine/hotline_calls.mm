// The call engine shim: wraps tgcalls behind the C interface in hotline_calls.h.

#include "hotline_calls.h"

#import <AVFoundation/AVFoundation.h>
#import <CoreVideo/CoreVideo.h>

#include <array>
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

// Events shared by the call and everything the engine may still call back
// into while it shuts down.
struct Events {
    hc_events table;
    std::atomic<bool> open{true};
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
        if (!_events->open.load()) {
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
        // Ownership of the buffer passes to the receiver.
        _events->table.frame(_events->table.ctx, _source, pixels);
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

} // namespace

struct hc_call {
    std::shared_ptr<Events> events;
    std::unique_ptr<tgcalls::Instance> instance;
    std::shared_ptr<tgcalls::VideoCaptureInterface> capture;
    std::shared_ptr<FrameSink> remoteSink;
    std::shared_ptr<FrameSink> localSink;
    std::mutex mutex;

    void ensureCapture() {
        if (capture) {
            return;
        }
        capture = tgcalls::VideoCaptureInterface::Create(tgcalls::StaticThreads::getThreads());
        capture->setOutput(localSink);
    }
};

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

    auto call = new hc_call();
    call->events = events;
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
    settings.enableNS = true;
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
                if (!events->open.load()) {
                    return;
                }
                int value = HC_STATE_CONNECTING;
                switch (state) {
                case tgcalls::State::Established: value = HC_STATE_ESTABLISHED; break;
                case tgcalls::State::Failed: value = HC_STATE_FAILED; break;
                case tgcalls::State::Reconnecting: value = HC_STATE_RECONNECTING; break;
                default: break;
                }
                events->table.state(events->table.ctx, value);
            },
        .signalBarsUpdated =
            [events](int bars) {
                if (events->open.load()) {
                    events->table.signal_bars(events->table.ctx, bars);
                }
            },
        .remoteMediaStateUpdated =
            [events](tgcalls::AudioState audio, tgcalls::VideoState video) {
                if (events->open.load()) {
                    events->table.remote_media(
                        events->table.ctx, audio == tgcalls::AudioState::Active, video == tgcalls::VideoState::Active);
                }
            },
        .signalingDataEmitted =
            [events](const std::vector<uint8_t> &data) {
                if (events->open.load()) {
                    events->table.signaling(events->table.ctx, data.data(), data.size());
                }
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
        call->capture->setState(tgcalls::VideoState::Active);
        if (fresh) {
            call->instance->setVideoCapture(call->capture);
        }
    } else if (call->capture) {
        call->capture->setState(tgcalls::VideoState::Inactive);
    }
}

int64_t hc_call_relay_id(hc_call *call) {
    return call->instance->getPreferredRelayId();
}

void hc_call_stop(hc_call *call) {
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
        events->open.store(false);
        events->table.stopped(events->table.ctx);
    });
}

// ---------------------------------------------------------------------------
// Group calls
// ---------------------------------------------------------------------------

namespace {

struct GroupEvents {
    hc_group_events table;
    std::atomic<bool> open{true};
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
        if (task->cancelled.load() || !events->open.load()) {
            return true;
        }
        std::vector<tgcalls::MediaChannelDescription> result;
        for (const auto ssrc : task->ssrcs) {
            const int64_t participant = events->table.resolve(events->table.ctx, ssrc);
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
            if (self->_events->open.load()) {
                self->_events->table.frame(self->_events->table.ctx, self->_endpoint.c_str(), pixels);
            } else {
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

struct hc_group {
    std::shared_ptr<GroupState> state;
    std::unique_ptr<tgcalls::GroupInstanceCustomImpl> instance;
    std::shared_ptr<tgcalls::VideoCaptureInterface> capture;
    std::shared_ptr<EndpointSink> localSink;
    std::map<std::string, std::shared_ptr<EndpointSink>> sinks;
};

hc_group *hc_group_start(const hc_group_events *table, const char *log_path, int silent) {
    auto events = std::make_shared<GroupEvents>();
    events->table = *table;
    auto state = std::make_shared<GroupState>();
    state->events = events;

    auto group = new hc_group();
    group->state = state;
    group->localSink = std::make_shared<EndpointSink>(events, "");

    tgcalls::GroupInstanceDescriptor descriptor;
    descriptor.threads = tgcalls::StaticThreads::getThreads();
    descriptor.config.need_log = log_path && *log_path;
    if (descriptor.config.need_log) {
        descriptor.config.logPath.data = log_path;
    }
    descriptor.networkStateUpdated = [events](tgcalls::GroupNetworkState network) {
        if (events->open.load()) {
            events->table.connected(events->table.ctx, network.isConnected);
        }
    };
    descriptor.audioLevelsUpdated = [events](tgcalls::GroupLevelsUpdate const &update) {
        if (!events->open.load() || update.updates.empty()) {
            return;
        }
        std::vector<hc_level> levels;
        levels.reserve(update.updates.size());
        for (const auto &entry : update.updates) {
            levels.push_back(hc_level{entry.ssrc, entry.value.level, entry.value.voice ? 1 : 0});
        }
        events->table.levels(events->table.ctx, levels.data(), levels.size());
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
    descriptor.initialEnableNoiseSuppression = true;
    if (silent) {
        descriptor.createAudioDeviceModule = tgcalls::FakeAudioDeviceModule::Creator(nullptr, nullptr, {});
    } else {
        descriptor.createAudioDeviceModule = createAudioDevice;
    }

    group->instance = std::make_unique<tgcalls::GroupInstanceCustomImpl>(std::move(descriptor));
    group->instance->setIsMuted(true);
    return group;
}

void hc_group_emit_join_payload(hc_group *group) {
    auto events = group->state->events;
    group->instance->emitJoinPayload([events](tgcalls::GroupJoinPayload const &payload) {
        if (events->open.load()) {
            events->table.join_payload(events->table.ctx, payload.audioSsrc, payload.json.c_str());
        }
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
    if (enabled) {
        if (!group->capture) {
            group->capture = tgcalls::VideoCaptureInterface::Create(tgcalls::StaticThreads::getThreads());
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

void hc_group_stop(hc_group *group) {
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
        events->open.store(false);
        events->table.stopped(events->table.ctx);
    });
}
