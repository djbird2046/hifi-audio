#include "hifi_audio.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

static void verify(const char *path, size_t buffer_frames) {
    HifiDecoder *d = NULL;
    HifiInfo info;
    uint64_t pos;
    size_t frames;
    uint8_t buf[61] = {0};
    assert(hifi_open(path, buffer_frames, &d, &info) == HIFI_OK);
    assert(info.codec == HIFI_FLAC && info.sample_rate == 96000);
    assert(info.channels == 2 && info.channel_mask == 3 && info.frame_bytes == 6);
    assert(info.total_frames == 10531 && info.sample_format == HIFI_S24_LE);
    assert(hifi_read(d, buf, 5, &frames) == HIFI_INVALID_ARGUMENT && frames == 0);
    assert(hifi_seek(d, info.total_frames + 1) == HIFI_OUT_OF_RANGE);
    assert(hifi_position(d, &pos) == HIFI_OK && pos == 0);
    assert(hifi_seek(d, 9216) == HIFI_OK);
    assert(hifi_seek(d, 0) == HIFI_OK);
    int status;
    time_t end = time(NULL) + 10;
    do {
        memset(buf, 0x55, sizeof buf);
        status = hifi_read(d, buf, sizeof buf, &frames);
        assert(time(NULL) <= end);
        if (status == HIFI_PENDING) {
            assert(buffer_frames && !frames);
            continue;
        }
        if (status == HIFI_EOF) break;
        if (status < 0) fprintf(stderr, "read at %llu (buffer %zu): %s\n", (unsigned long long)pos, buffer_frames, hifi_last_error());
        assert(status == HIFI_OK && frames && frames <= 10);
        assert(buf[frames * 6] == 0x55);
        for (size_t i = 0; i < frames * 2; i++) {
            const int32_t edge[] = {-8388608,8388607,0,-1,1,255,-256,256};
            int n = (int)pos * 2 + (int)i;
            uint32_t expected = (uint32_t)(n < 8 ? edge[n] : n * 257 - 8388608);
            for (int j = 0; j < 3; j++) assert(buf[3*i+j] == (uint8_t)(expected >> (8*j)));
        }
        pos += frames;
    } while (1);
    assert(pos == info.total_frames);
    assert(hifi_position(d, &pos) == HIFI_OK && pos == info.total_frames);
    hifi_close(d);
}

int main(int argc, char **argv) {
    assert(argc == 2 && hifi_abi_version() == HIFI_ABI_VERSION);
    HifiDecoder *d = NULL;
    HifiInfo info;
    assert(hifi_open(NULL, 0, &d, &info) == HIFI_INVALID_ARGUMENT && d == NULL);
    assert(hifi_last_error()[0] != 0);
    hifi_close(NULL);
    verify(argv[1], 0);
    verify(argv[1], 257);
    HifiPlayer *p = NULL;
    HifiPlayback status;
    assert(hifi_player_open(argv[1], 77, NULL, &p) == HIFI_INVALID_ARGUMENT && !p);
    assert(hifi_player_open(argv[1], HIFI_MODE_BIT_PERFECT, NULL, &p) == HIFI_OK);
    assert(hifi_player_status(p, &status) == HIFI_OK && status.state == HIFI_STOPPED);
    assert(status.source.total_frames == 10531 && status.backend == HIFI_NO_BACKEND);
    assert(hifi_player_seek(p, 9400) == HIFI_OK);
    assert(hifi_player_seek(p, 10532) == HIFI_OUT_OF_RANGE);
    assert(hifi_player_status(p, &status) == HIFI_OK && status.position == 9400);
    assert(hifi_player_pause(p) == HIFI_OK);
    assert(hifi_player_stop(p) == HIFI_OK);
    assert(hifi_player_status(p, &status) == HIFI_OK && status.position == 0);
    assert(hifi_player_play(NULL) == HIFI_INVALID_ARGUMENT);
    hifi_player_close(p);
    hifi_player_close(NULL);
    puts("C ABI OK");
    return 0;
}
