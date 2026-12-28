/* Native integration test. The only input is a one-second silent WAV built
 * here in a new temporary file. Call hifi_smoke() after Android installation. */
#include "hifi_audio.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "line %d: %s: %s (%s)\n", __LINE__, #expr, hifi_last_error(), state.detail); \
    result = __LINE__; goto cleanup; } } while(0)

int hifi_smoke(const char *dir) {
    HifiPlayer *player = NULL;
    HifiPlayback state = {0};
    int result = 0;
    char path[1024];
    if (snprintf(path, sizeof path, "%s/hifi-XXXXXX", dir) >= (int)sizeof path) return 1;
    int fd = mkstemp(path);
    if (fd < 0) return 2;
    unsigned char wav[44] = {
        'R','I','F','F', 0x24,0xee,2,0, 'W','A','V','E', 'f','m','t',' ',
        16,0,0,0, 1,0, 2,0, 0x80,0xbb,0,0, 0,0xee,2,0, 4,0,16,0,
        'd','a','t','a', 0,0xee,2,0
    };
    CHECK(write(fd,wav,sizeof wav) == sizeof wav);
    CHECK(ftruncate(fd,44 + 48000*4) == 0);
    CHECK(hifi_player_open(path,HIFI_MODE_HIFI,NULL,&player) == HIFI_OK);
    CHECK(hifi_player_play(player) == HIFI_OK);
    usleep(180000);
    CHECK(hifi_player_pause(player) == HIFI_OK);
    CHECK(hifi_player_status(player,&state) == HIFI_OK && state.state == HIFI_PAUSED);
    printf("paused at %llu, backend %u, route %u, rate %u, %s\n",
        (unsigned long long)state.position,state.backend,state.route,state.device_sample_rate,state.detail);
    CHECK(state.position < 48000);
    CHECK(hifi_player_seek(player,24000) == HIFI_OK);
    CHECK(hifi_player_play(player) == HIFI_OK);
    for (int i=0;i<600;++i) {
        usleep(10000);
        CHECK(hifi_player_status(player,&state) == HIFI_OK && state.state != HIFI_FAILED);
        if (state.state == HIFI_FINISHED) break;
    }
    CHECK(state.state == HIFI_FINISHED && state.position == 48000);
    CHECK(hifi_player_stop(player) == HIFI_OK);
    hifi_player_close(player);
    player = NULL;
#if defined(__APPLE__) || defined(__ANDROID__)
    CHECK(hifi_player_open(path,HIFI_MODE_BIT_PERFECT,NULL,&player) == HIFI_OK);
    CHECK(hifi_player_play(player) == HIFI_UNSUPPORTED);
    CHECK(hifi_player_status(player,&state) == HIFI_OK && state.state == HIFI_FAILED);
#endif
    puts("Silent playback OK");
cleanup:
    hifi_player_close(player);
    close(fd);
    unlink(path);
    return result;
}
#ifndef __ANDROID__
int main(void) {
    const char *tmp = getenv("TMPDIR");
    return hifi_smoke(tmp ? tmp : "/tmp");
}
#endif
