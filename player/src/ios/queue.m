#import <AVFoundation/AVFoundation.h>
#import <AudioToolbox/AudioToolbox.h>
#import <stdatomic.h>

// The AudioQueue callback only returns a slot. All allocation, notifications,
// copying, stopping and disposal happen outside the real-time callback.
enum { slots = 6, maxFrames = 4096 };
typedef struct {
    AudioQueueBufferRef buffer;
    atomic_bool busy;
} Slot;

@interface HifiQueue : NSObject {
@public
    AudioQueueRef queue;
    Slot ring[slots];
    UInt32 stride;
    uint64_t submitted;
    BOOL started, draining, restoreRate;
    double oldRate, requested, activeRate;
    NSString *uid;
    atomic_bool interrupted;
}
@end

@implementation HifiQueue
- (void)interruption:(NSNotification *)note {
    if ([note.userInfo[AVAudioSessionInterruptionTypeKey] unsignedIntegerValue] ==
        AVAudioSessionInterruptionTypeBegan) atomic_store(&interrupted, true);
}
- (void)dealloc {
    [[NSNotificationCenter defaultCenter] removeObserver:self];
    if (queue) AudioQueueDispose(queue, true);
    AVAudioSession *s = AVAudioSession.sharedInstance;
    if (restoreRate && s.preferredSampleRate == requested)
        [s setPreferredSampleRate:oldRate error:nil];
    // Category, background playback and deactivation belong to the host app.
}
@end

static void returned(void *user, AudioQueueRef queue, AudioQueueBufferRef buf) {
    (void)user; (void)queue;
    Slot *slot = buf->mUserData;
    atomic_store_explicit(&slot->busy, false, memory_order_release);
}

void *hifi_ios_open(uint32_t rate, uint32_t channels, uint32_t bits, bool floating,
                    bool match, uint32_t *actual, int32_t *err) {
    @autoreleasepool {
        HifiQueue *q = [HifiQueue new];
        AVAudioSession *s = AVAudioSession.sharedInstance;
        NSError *error = nil;
        q->requested = rate;
        q->oldRate = s.preferredSampleRate;
        if (match && q->oldRate != rate) {
            if (![s setPreferredSampleRate:rate error:&error]) {
                *err = (int32_t)error.code;
                return NULL;
            }
            q->restoreRate = YES;
        }
        if (![s setActive:YES error:&error]) {
            *err = (int32_t)error.code;
            return NULL;
        }
        q->activeRate = s.sampleRate;
        *actual = (uint32_t)q->activeRate;
        q->uid = s.currentRoute.outputs.firstObject.UID;
        if (!q->uid || (match && q->activeRate != rate)) {
            *err = kAudioFormatUnsupportedDataFormatError;
            return NULL;
        }
        atomic_init(&q->interrupted, false);
        [[NSNotificationCenter defaultCenter] addObserver:q selector:@selector(interruption:)
            name:AVAudioSessionInterruptionNotification object:s];
        q->stride = channels * (bits / 8);
        AudioStreamBasicDescription fmt = {
            .mSampleRate = rate, .mFormatID = kAudioFormatLinearPCM,
            .mFormatFlags = kAudioFormatFlagIsPacked |
                (floating ? kAudioFormatFlagIsFloat : (bits == 8 ? 0 : kAudioFormatFlagIsSignedInteger)),
            .mBytesPerPacket = q->stride, .mFramesPerPacket = 1, .mBytesPerFrame = q->stride,
            .mChannelsPerFrame = channels, .mBitsPerChannel = bits,
        };
        *err = AudioQueueNewOutput(&fmt, returned, NULL, NULL, NULL, 0, &q->queue);
        if (*err) return NULL;
        for (int i=0; i<slots; ++i) {
            Slot *slot = &q->ring[i];
            atomic_init(&slot->busy, false);
            *err = AudioQueueAllocateBuffer(q->queue, maxFrames * q->stride, &slot->buffer);
            if (*err) return NULL;
            slot->buffer->mUserData = slot;
        }
        return (__bridge_retained void *)q;
    }
}

int32_t hifi_ios_write(void *ptr, const void *pcm, uint32_t frames, uint32_t *used) {
    HifiQueue *q = (__bridge HifiQueue *)ptr;
    *used = 0;
    for (int i=0; i<slots; ++i) {
        Slot *slot = &q->ring[i];
        if (atomic_exchange_explicit(&slot->busy, true, memory_order_acquire)) continue;
        AudioQueueBufferRef buf = slot->buffer;
        frames = MIN(frames, maxFrames);
        buf->mAudioDataByteSize = frames * q->stride;
        memcpy(buf->mAudioData, pcm, buf->mAudioDataByteSize);
        OSStatus rc = AudioQueueEnqueueBuffer(q->queue, buf, 0, NULL);
        if (rc) return rc;
        if (!q->started) {
            rc = AudioQueueStart(q->queue, NULL);
            if (rc) return rc;
            q->started = YES;
        }
        q->submitted += frames;
        *used = frames;
        break;
    }
    return 0;
}

int32_t hifi_ios_poll(void *ptr, bool eof, uint64_t *pending) {
    @autoreleasepool {
        HifiQueue *q = (__bridge HifiQueue *)ptr;
        AVAudioSession *s = AVAudioSession.sharedInstance;
        if (atomic_load(&q->interrupted) || s.sampleRate != q->activeRate ||
            ![q->uid isEqualToString:s.currentRoute.outputs.firstObject.UID])
            return kAudioQueueErr_InvalidRunState;
        *pending = 0;
        if (!q->started) return 0;
        if (eof) {
            // Non-immediate stop flushes the final partial buffer asynchronously.
            if (!q->draining) {
                OSStatus rc = AudioQueueStop(q->queue, false);
                if (rc) return rc;
                q->draining = YES;
            }
            UInt32 running = 0, len = sizeof(running);
            OSStatus rc = AudioQueueGetProperty(q->queue, kAudioQueueProperty_IsRunning, &running, &len);
            *pending = running;
            return rc;
        }
        AudioTimeStamp t = {0};
        OSStatus rc = AudioQueueGetCurrentTime(q->queue, NULL, &t, NULL);
        *pending = q->submitted;
        if (!rc && (t.mFlags & kAudioTimeStampSampleTimeValid) && t.mSampleTime > 0)
            *pending -= MIN((uint64_t)t.mSampleTime, q->submitted);
        return rc == kAudioQueueErr_InvalidRunState ? 0 : rc;
    }
}

void hifi_ios_close(void *ptr) {
    @autoreleasepool {
        HifiQueue *q = (__bridge_transfer HifiQueue *)ptr;
        if (q->started) AudioQueueStop(q->queue, true);
    }
}
