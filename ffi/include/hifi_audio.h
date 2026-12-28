#ifndef HIFI_AUDIO_H
#define HIFI_AUDIO_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define HIFI_ABI_VERSION 1u
typedef struct HifiDecoder HifiDecoder;

enum HifiStatus {
    HIFI_OK = 0, HIFI_EOF = 1, HIFI_PENDING = 2,
    HIFI_INVALID_ARGUMENT = -1, HIFI_IO = -2, HIFI_UNSUPPORTED = -3,
    HIFI_DECODE_ERROR = -4, HIFI_OUT_OF_RANGE = -5, HIFI_PANIC = -6, HIFI_OUTPUT_ERROR = -7
};
enum HifiCodec {
    HIFI_PCM = 1, HIFI_FLAC = 2, HIFI_ALAC = 3, HIFI_APE = 4, HIFI_WAVPACK = 5,
    HIFI_MP3 = 6, HIFI_AAC = 7, HIFI_VORBIS = 8, HIFI_OPUS = 9
};
enum HifiSampleFormat {
    HIFI_U8 = 1, HIFI_S16_LE = 2, HIFI_S24_LE = 3,
    HIFI_S32_LE = 4, HIFI_F32_LE = 5, HIFI_F64_LE = 6
};

typedef struct {
    uint32_t codec;
    uint32_t sample_rate;
    uint32_t channels;
    uint32_t channel_mask;  /* WAVE speaker bits, interleaved in ascending order */
    uint32_t sample_format; /* HIFI_S24_LE uses exactly three bytes per sample */
    uint32_t frame_bytes;
    uint64_t total_frames;
} HifiInfo;

uint32_t hifi_abi_version(void);

/* Use handles serially. Stop the callback before closing or seeking.
 * Pass 0 for synchronous reads or the ring capacity in PCM frames for
 * asynchronous read-ahead. A failed open sets *out to NULL. */
int32_t hifi_open(const char *utf8_path, size_t buffer_frames,
                  HifiDecoder **out, HifiInfo *info);

/* Supply initialized memory for at least one complete frame. Only the
 * first (*frames * frame_bytes) bytes contain new PCM on HIFI_OK.
 * HIFI_PENDING is transient. HIFI_EOF is final until a seek.
 * A short read can occur anywhere, including on synchronous handles. */
int32_t hifi_read(HifiDecoder *decoder, uint8_t *dst, size_t capacity_bytes,
                  size_t *frames);
int32_t hifi_position(const HifiDecoder *decoder, uint64_t *frame);
int32_t hifi_seek(HifiDecoder *decoder, uint64_t frame);

/* A NULL handle is accepted. A live handle must be closed exactly once. */
void hifi_close(HifiDecoder *decoder);

/* Playback extension. All controls are synchronous and must be serialized
 * per handle on a non-realtime thread. PCM stays in the native library. */
typedef struct HifiPlayer HifiPlayer;
enum HifiMode { HIFI_MODE_STANDARD = 0, HIFI_MODE_HIFI = 1, HIFI_MODE_BIT_PERFECT = 2 };
enum HifiState {
    HIFI_STOPPED = 0, HIFI_PLAYING = 1, HIFI_PAUSED = 2,
    HIFI_FINISHED = 3, HIFI_FAILED = 4
};
enum HifiBackend {
    HIFI_NO_BACKEND = 0, HIFI_ALSA = 1, HIFI_WASAPI = 2, HIFI_AUDIO_TRACK = 3,
    HIFI_AUDIO_QUEUE = 4, HIFI_BROKER = 5
};
enum HifiRoute {
    HIFI_NO_ROUTE = 0, HIFI_SHARED = 1, HIFI_EXCLUSIVE = 2,
    HIFI_USB_DIRECT = 3, HIFI_MATCHED_RATE = 4
};

typedef struct {
    HifiInfo source;
    uint64_t position;  /* estimated consumed source frames */
    uint32_t state;
    uint32_t backend;   /* last negotiated path, active only while playing */
    uint32_t route;     /* OS transport, never proof of DAC output */
    uint32_t submitted_sample_format; /* original rate and channel order */
    uint32_t device_sample_rate; /* zero if unknown */
    char detail[384]; /* UTF-8, NUL-terminated fallback reason or asynchronous error */
} HifiPlayback;

/* Pass NULL for the default device. Device selection and mode are applied
 * on play. Opening a file alone never reserves an endpoint. */
int32_t hifi_player_open(const char *utf8_path, uint32_t mode,
                         const char *utf8_device, HifiPlayer **out);
int32_t hifi_player_play(HifiPlayer *player);
int32_t hifi_player_pause(HifiPlayer *player);
int32_t hifi_player_seek(HifiPlayer *player, uint64_t frame);
int32_t hifi_player_stop(HifiPlayer *player);
/* Check state for HIFI_FAILED even after a successful play. */
int32_t hifi_player_status(const HifiPlayer *player, HifiPlayback *out);
void hifi_player_close(HifiPlayer *player);

/* UTF-8 text borrowed until the next error on the calling thread. */
const char *hifi_last_error(void);

#ifdef __cplusplus
}
#endif
#endif
