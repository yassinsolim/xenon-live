/*
 * xenon_live_jni.h - the Kotlin client for the native code of the same app. The app makes the client and a
 * NativeBridge; the game calls these, on any thread.
 *
 *     xl_jni_unlock(0x58455042, 1, 10);
 *     // each frame:
 *     char frame[4096];
 *     while (xl_jni_next_frame(frame, sizeof frame)) { ... }
 *
 * All of them return at once, and false if there is no bridge.
 */
#ifndef XENON_LIVE_JNI_H
#define XENON_LIVE_JNI_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Kept until the server has it. */
bool xl_jni_unlock(uint32_t title_id, uint32_t achievement_id, uint32_t gamerscore);

/* `mode` may be NULL. Tried once: a score that is set offline is lost. */
bool xl_jni_submit_score(uint32_t title_id, const char *board, int64_t score, const char *mode);

/* `state`: "menus", "lobby" or "in_match". `rich_presence` may be NULL. `session`: 60 bytes of XSESSION_INFO if others
 * can join, or NULL. */
bool xl_jni_set_presence(uint32_t title_id, uint32_t network_version, const char *state, const char *rich_presence,
                         const uint8_t *session);

/* The next frame of the server, as in PROTOCOL.md: {"type":"achievement",...}. false if there is none. One that is
 * longer than `size` with its zero is cut, and no JSON then. */
bool xl_jni_next_frame(char *json, size_t size);

#ifdef __cplusplus
}
#endif

#endif
