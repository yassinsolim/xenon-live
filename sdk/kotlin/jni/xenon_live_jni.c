#include "xenon_live_jni.h"

#include <jni.h>
#include <pthread.h>
#include <string.h>

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER; /* of these */
static JavaVM *vm;
static jobject bridge;
static jmethodID unlock_id, submit_id, presence_id, frame_id;

static void forget(JNIEnv *env) {
    if (bridge != NULL) {
        (*env)->DeleteGlobalRef(env, bridge);
        bridge = NULL;
    }
}

JNIEXPORT void JNICALL Java_org_xenonlive_sdk_NativeBridge_nativeAttach(JNIEnv *env, jobject self) {
    jclass type = (*env)->GetObjectClass(env, self);
    pthread_mutex_lock(&lock);
    forget(env);
    /* One that is missing throws, in Kotlin. */
    if ((unlock_id = (*env)->GetMethodID(env, type, "unlock", "(III)V")) != NULL &&
        (submit_id = (*env)->GetMethodID(env, type, "submitScore", "(I[BJ[B)V")) != NULL &&
        (presence_id = (*env)->GetMethodID(env, type, "setPresence", "(IJ[B[B[B)V")) != NULL &&
        (frame_id = (*env)->GetMethodID(env, type, "nextFrame", "()[B")) != NULL &&
        (*env)->GetJavaVM(env, &vm) == JNI_OK) {
        bridge = (*env)->NewGlobalRef(env, self);
    }
    pthread_mutex_unlock(&lock);
}

JNIEXPORT void JNICALL Java_org_xenonlive_sdk_NativeBridge_nativeDetach(JNIEnv *env, jobject self) {
    pthread_mutex_lock(&lock);
    if (bridge != NULL && (*env)->IsSameObject(env, bridge, self)) {
        forget(env);
    }
    pthread_mutex_unlock(&lock);
}

typedef struct call {
    JNIEnv *env;
    jobject bridge;
    bool attached;
} call;

/* A thread of the game's own is attached for the one call. */
static bool begin(call *c) {
    memset(c, 0, sizeof *c);
    pthread_mutex_lock(&lock);
    if (bridge != NULL) {
        void *env = NULL;
        if ((*vm)->GetEnv(vm, &env, JNI_VERSION_1_6) == JNI_OK) {
            c->env = env;
        } else {
#ifdef __ANDROID__
            c->attached = (*vm)->AttachCurrentThread(vm, &c->env, NULL) == JNI_OK;
#else
            c->attached = (*vm)->AttachCurrentThread(vm, &env, NULL) == JNI_OK;
            c->env = env;
#endif
        }
        if (c->env != NULL && (*c->env)->PushLocalFrame(c->env, 8) == JNI_OK) {
            c->bridge = (*c->env)->NewLocalRef(c->env, bridge);
        }
    }
    JavaVM *machine = vm;
    pthread_mutex_unlock(&lock);
    if (c->bridge == NULL && c->attached) {
        (*machine)->DetachCurrentThread(machine);
    }
    return c->bridge != NULL;
}

static bool end(call *c) {
    const bool thrown = (*c->env)->ExceptionCheck(c->env);
    if (thrown) {
        (*c->env)->ExceptionClear(c->env);
    }
    (*c->env)->PopLocalFrame(c->env, NULL);
    if (c->attached) {
        JavaVM *machine;
        (*c->env)->GetJavaVM(c->env, &machine);
        (*machine)->DetachCurrentThread(machine);
    }
    return !thrown;
}

/* Bytes, since the texts of JNI are not quite UTF-8. */
static jbyteArray bytes(JNIEnv *env, const void *data, size_t size) {
    if (data == NULL || (*env)->ExceptionCheck(env)) {
        return NULL;
    }
    jbyteArray array = (*env)->NewByteArray(env, (jsize)size);
    if (array != NULL) {
        (*env)->SetByteArrayRegion(env, array, 0, (jsize)size, data);
    }
    return array;
}

static jbyteArray text(JNIEnv *env, const char *data) {
    return bytes(env, data, data != NULL ? strlen(data) : 0);
}

bool xl_jni_unlock(uint32_t title_id, uint32_t achievement_id, uint32_t gamerscore) {
    call c;
    if (!begin(&c)) {
        return false;
    }
    (*c.env)->CallVoidMethod(c.env, c.bridge, unlock_id, (jint)title_id, (jint)achievement_id, (jint)gamerscore);
    return end(&c);
}

bool xl_jni_submit_score(uint32_t title_id, const char *board, int64_t score, const char *mode) {
    call c;
    if (board == NULL || !begin(&c)) {
        return false;
    }
    jbyteArray board_text = text(c.env, board);
    jbyteArray mode_text = text(c.env, mode);
    if (!(*c.env)->ExceptionCheck(c.env)) {
        (*c.env)->CallVoidMethod(c.env, c.bridge, submit_id, (jint)title_id, board_text, (jlong)score, mode_text);
    }
    return end(&c);
}

bool xl_jni_set_presence(uint32_t title_id, uint32_t network_version, const char *state, const char *rich_presence,
                         const uint8_t *session) {
    call c;
    if (state == NULL || !begin(&c)) {
        return false;
    }
    jbyteArray state_text = text(c.env, state);
    jbyteArray rich_text = text(c.env, rich_presence);
    jbyteArray session_bytes = bytes(c.env, session, 60);
    if (!(*c.env)->ExceptionCheck(c.env)) {
        (*c.env)->CallVoidMethod(c.env, c.bridge, presence_id, (jint)title_id, (jlong)network_version, state_text,
                                 rich_text, session_bytes);
    }
    return end(&c);
}

bool xl_jni_next_frame(char *json, size_t size) {
    call c;
    if (json == NULL || size == 0 || !begin(&c)) {
        return false;
    }
    jbyteArray frame = (*c.env)->CallObjectMethod(c.env, c.bridge, frame_id);
    const bool there = !(*c.env)->ExceptionCheck(c.env) && frame != NULL;
    if (there) {
        size_t length = (size_t)(*c.env)->GetArrayLength(c.env, frame);
        length = length < size ? length : size - 1;
        (*c.env)->GetByteArrayRegion(c.env, frame, 0, (jsize)length, (jbyte *)json);
        json[length] = '\0';
    }
    return end(&c) && there;
}
