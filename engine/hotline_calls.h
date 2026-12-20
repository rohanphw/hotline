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

hc_call *hc_call_start(const hc_config *config, const hc_events *events);
void hc_call_receive_signaling(hc_call *call, const uint8_t *data, size_t len);
void hc_call_set_muted(hc_call *call, int muted);
void hc_call_set_video(hc_call *call, int enabled);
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
void hc_group_set_join_response(hc_group *group, const char *json);
void hc_group_set_muted(hc_group *group, int muted);
void hc_group_set_video(hc_group *group, int enabled);
// The full set of participant videos to receive; others are dropped.
void hc_group_set_video_channels(hc_group *group, const hc_video_channel *channels, size_t count);
// More participants are known now: retry audio sources that could not be resolved.
void hc_group_participants_changed(hc_group *group);
void hc_group_stop(hc_group *group);

#ifdef __cplusplus
}
#endif
