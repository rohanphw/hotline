// C interface to the call media engine, used from Rust (src/calls.rs).
//
// Every callback may arrive on an engine thread. Strings and buffers passed
// to callbacks are only valid for the duration of the call.
#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct hc_call hc_call;

// Connection states reported through `hc_events.state`.
enum { HC_STATE_CONNECTING = 0, HC_STATE_ESTABLISHED = 1, HC_STATE_FAILED = 2, HC_STATE_RECONNECTING = 3 };

// Video sources reported through `hc_events.frame`.
enum { HC_SOURCE_REMOTE = 0, HC_SOURCE_LOCAL = 1 };

typedef struct hc_events {
    void *ctx;
    void (*state)(void *ctx, int state);
    // Signalling data to deliver to the other side through Telegram.
    void (*signaling)(void *ctx, const uint8_t *data, size_t len);
    // The other side muted/unmuted or started/stopped video.
    void (*remote_media)(void *ctx, int audio_active, int video_active);
    void (*signal_bars)(void *ctx, int bars);
    // A video frame as a retained CVPixelBufferRef (NV12, full range); the
    // receiver releases it.
    void (*frame)(void *ctx, int source, void *pixel_buffer);
    // The engine has shut down; no callback follows this one.
    void (*stopped)(void *ctx);
    // Screen sharing stopped on its own (the screen or window went away, or
    // capture failed).
    void (*screen_ended)(void *ctx);
} hc_events;

typedef struct hc_server {
    // 1-based index among reflectors; 0 for plain STUN/TURN servers.
    uint8_t id;
    const char *host;
    uint16_t port;
    const char *login;
    const char *password;
    int is_turn;
    int is_tcp;
} hc_server;

typedef struct hc_config {
    const char *version;
    const uint8_t *key; // 256 bytes
    int is_outgoing;
    int allow_p2p;
    int max_layer;
    const char *custom_parameters;
    const hc_server *servers;
    size_t server_count;
    const char *log_path; // may be empty
    int video;            // start with the camera on
    int silent;           // tests only: no microphone or speaker
} hc_config;

// Comma-separated protocol versions, newest first. Static storage.
const char *hc_versions(void);
int hc_max_layer(void);

// Ask macOS for microphone access (and camera access when `video` is set) if
// the user has not decided yet. Returns at once; the system shows its prompt.
void hc_request_access(int video);

// ---------------------------------------------------------------------------
// Microphone, speaker and camera
// ---------------------------------------------------------------------------

enum { HC_DEVICE_AUDIO_INPUT = 0, HC_DEVICE_AUDIO_OUTPUT = 1, HC_DEVICE_CAMERA = 2 };

typedef struct hc_device {
    char id[256];   // CoreAudio device UID, or AVCaptureDevice uniqueID
    char name[256];
    int is_default; // the system's current default of its kind
} hc_device;

// Devices of one kind that calls can use. Returns how many were written (at
// most `capacity`). Safe to call from any thread, whether or not calls run.
size_t hc_media_devices(int kind, hc_device *out, size_t capacity);

typedef struct hc_media {
    const char *audio_input;  // a device id from hc_media_devices; NULL or "" for the system default
    const char *audio_output; // likewise
    const char *camera;       // likewise
    int noise_suppression;
} hc_media;

// The devices and processing calls use. Applies to every call and group call
// that is running (switching devices at once) and to those started later.
// Unknown or unplugged devices fall back to the system default. Noise
// suppression of a running one-to-one call keeps its setting until the next call.
void hc_media_set(const hc_media *media);

// ---------------------------------------------------------------------------
// Screen sharing
// ---------------------------------------------------------------------------

// Whether the app may record the screen. With `request` set and no decision
// made yet, macOS shows its prompt (the answer applies after a relaunch).
int hc_screen_access(int request);

typedef struct hc_capture_source {
    char key[64];     // what hc_call_set_screen / hc_group_screen_start take
    char title[192];  // empty for screens
    int is_window;
    int64_t id;
} hc_capture_source;

// Screens first, then windows that have a title. Returns how many were
// written (at most `capacity`).
size_t hc_capture_sources(hc_capture_source *out, size_t capacity);

hc_call *hc_call_start(const hc_config *config, const hc_events *events);
void hc_call_receive_signaling(hc_call *call, const uint8_t *data, size_t len);
void hc_call_set_muted(hc_call *call, int muted);
void hc_call_set_video(hc_call *call, int enabled);
// Send a screen or window (a key from hc_capture_sources) instead of the
// camera. NULL or "" stops sharing; the camera then follows `camera`.
void hc_call_set_screen(hc_call *call, const char *source_key, int camera);
int64_t hc_call_relay_id(hc_call *call);
// Shuts the call down and frees it; `stopped` fires when that is complete.
void hc_call_stop(hc_call *call);

// ---------------------------------------------------------------------------
// Group calls (video chats)
// ---------------------------------------------------------------------------

typedef struct hc_group hc_group;

typedef struct hc_level {
    uint32_t ssrc; // 0 is our own microphone
    float level;
    int voice;     // the engine judged this to be speech
} hc_level;

typedef struct hc_group_events {
    void *ctx;
    void (*connected)(void *ctx, int connected);
    // Answer to hc_group_emit_join_payload: what to send to Telegram to join.
    void (*join_payload)(void *ctx, uint32_t audio_ssrc, const char *json);
    void (*levels)(void *ctx, const hc_level *levels, size_t count);
    // The participant (user or chat id) behind an audio source, or 0 if not
    // known yet. Called on an engine thread.
    int64_t (*resolve)(void *ctx, uint32_t ssrc);
    // A video frame (retained CVPixelBufferRef, NV12) from a participant's
    // endpoint, or from our own camera when `endpoint` is empty.
    void (*frame)(void *ctx, const char *endpoint, void *pixel_buffer);
    void (*stopped)(void *ctx);
    // Answer to hc_group_screen_start: what to send to Telegram to start
    // sharing (startGroupCallScreenSharing).
    void (*screen_payload)(void *ctx, uint32_t audio_ssrc, const char *json);
    // Screen sharing stopped on its own.
    void (*screen_ended)(void *ctx);
} hc_group_events;

typedef struct hc_ssrc_group {
    const char *semantics;
    const uint32_t *ssrcs;
    size_t count;
} hc_ssrc_group;

typedef struct hc_video_channel {
    const char *endpoint;
    uint32_t audio_ssrc;
    int64_t participant_id;
    const hc_ssrc_group *groups;
    size_t group_count;
    int quality; // highest wanted: 0 thumbnail, 1 medium, 2 full
} hc_video_channel;

hc_group *hc_group_start(const hc_group_events *events, const char *log_path, int silent);
void hc_group_emit_join_payload(hc_group *group);
void hc_group_stream_part(hc_group *group, int64_t timestamp, int duration, const uint8_t *audio, size_t audio_size,
                          const uint8_t *video, size_t video_size);
void hc_group_set_join_response(hc_group *group, const char *json);
void hc_group_set_muted(hc_group *group, int muted);
void hc_group_set_video(hc_group *group, int enabled);
// The full set of participant videos to receive; others are dropped.
void hc_group_set_video_channels(hc_group *group, const hc_video_channel *channels, size_t count);
// More participants are known now: retry audio sources that could not be resolved.
void hc_group_participants_changed(hc_group *group);
// Screen sharing runs as a second connection beside the call. Starting it
// emits `screen_payload`; Telegram's answer goes to
// hc_group_screen_set_join_response. Frames of our own share arrive through
// `frame` with the endpoint HC_SCREEN_ENDPOINT.
#define HC_SCREEN_ENDPOINT "#screen"
void hc_group_screen_start(hc_group *group, const char *source_key);
void hc_group_screen_set_join_response(hc_group *group, const char *json);
void hc_group_screen_stop(hc_group *group);
void hc_group_stop(hc_group *group);

#ifdef __cplusplus
}
#endif
