/* What a game would do, for JniTest.kt: on a thread that Java does not know. */
#include "xenon_live_jni.h"

#include <jni.h>
#include <pthread.h>

#define TITLE 0x58455042

static bool done;

static void *game(void *unused) {
    (void)unused;
    done = xl_jni_unlock(TITLE, 2, 40) &&
           xl_jni_set_presence(TITLE, 1, "menus", "Caf\xc3\xa9 \xf0\x9f\x8f\x81", NULL);
    return NULL;
}

JNIEXPORT jboolean JNICALL Java_org_xenonlive_sdk_JniTest_play(JNIEnv *env, jobject self) {
    (void)env;
    (void)self;
    pthread_t thread;
    done = false;
    if (pthread_create(&thread, NULL, game, NULL) != 0) {
        return JNI_FALSE;
    }
    pthread_join(thread, NULL);
    return done;
}

JNIEXPORT jbyteArray JNICALL Java_org_xenonlive_sdk_JniTest_frame(JNIEnv *env, jobject self, jint size) {
    (void)self;
    char json[4096];
    if (!xl_jni_next_frame(json, (size_t)size)) {
        return NULL;
    }
    jsize length = 0;
    while (json[length] != '\0') {
        length++;
    }
    jbyteArray out = (*env)->NewByteArray(env, length);
    (*env)->SetByteArrayRegion(env, out, 0, length, (const jbyte *)json);
    return out;
}
