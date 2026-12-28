#include <jni.h>

int hifi_smoke(const char *);

JNIEXPORT jint JNICALL Java_org_hifiaudio_localtest_Playback_runCheck(
        JNIEnv *env, jclass cls, jstring dir) {
    (void)cls;
    const char *s = (*env)->GetStringUTFChars(env, dir, NULL);
    if (!s) return 1;
    int status = hifi_smoke(s);
    (*env)->ReleaseStringUTFChars(env, dir, s);
    return status;
}
