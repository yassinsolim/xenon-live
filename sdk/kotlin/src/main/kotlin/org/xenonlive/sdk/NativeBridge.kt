package org.xenonlive.sdk

/**
 * Lends the client to the game's native code, which calls jni/xenon_live_jni.h. Make it once the library with
 * xenon_live_jni.c in it is loaded; one at a time.
 *
 * If the app is minified: `-keep class org.xenonlive.sdk.NativeBridge { *; }`
 */
class NativeBridge(private val client: XenonLiveClient) : AutoCloseable {
    private val frames = ArrayDeque<ByteArray>()

    init {
        client.onFrame = { frame ->
            synchronized(frames) {
                if (frames.size == FRAMES_MAX) frames.removeFirst() // a game that does not ask for them
                frames.addLast(frame.toByteArray())
            }
        }
        nativeAttach()
    }

    override fun close() {
        nativeDetach()
        client.onFrame = null
    }

    private external fun nativeAttach()
    private external fun nativeDetach()

    // ---- called by xenon_live_jni.c, on any thread; texts are UTF-8 ----

    @Suppress("unused")
    private fun unlock(titleId: Int, achievement: Int, gamerscore: Int) = client.unlock(titleId, achievement, gamerscore)

    @Suppress("unused")
    private fun submitScore(titleId: Int, board: ByteArray, score: Long, mode: ByteArray?) = client.work {
        try {
            client.submitScore(titleId, String(board), score, mode?.let { String(it) })
        } catch (_: java.io.IOException) { // as the header says
        }
    }

    @Suppress("unused")
    private fun setPresence(titleId: Int, networkVersion: Long, state: ByteArray, text: ByteArray?, session: ByteArray?) =
        client.setPresence(Presence(titleId, networkVersion, String(state), text?.let { String(it) } ?: "", session))

    @Suppress("unused")
    private fun nextFrame(): ByteArray? = synchronized(frames) { frames.removeFirstOrNull() }

    private companion object {
        const val FRAMES_MAX = 64
    }
}
