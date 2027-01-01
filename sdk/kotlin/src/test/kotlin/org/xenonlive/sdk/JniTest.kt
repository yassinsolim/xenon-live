package org.xenonlive.sdk

import org.json.JSONObject
import org.junit.Assume.assumeTrue
import java.io.File
import java.nio.file.Files
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** With XENON_LIVE_TEST_JNI, the path of the library that jni/CMakeLists.txt makes. */
class JniTest {
    private external fun play(): Boolean
    private external fun frame(size: Int): ByteArray?

    @Test
    fun `native code unlocks, and gets the frames`() {
        val library = System.getenv("XENON_LIVE_TEST_JNI")
        assumeTrue("no XENON_LIVE_TEST_JNI", library != null)
        System.load(File(library!!).absolutePath)
        assertFalse(play()) // no bridge

        val folder = Files.createTempDirectory("xenon-live").toFile()
        try {
            XenonLiveClient("http://127.0.0.1:9", "social.test", FileKey(File(folder, "key")), folder).use { live ->
                NativeBridge(live).use {
                    assertTrue(play())
                    assertEquals(1, live.unlocksWaiting)
                    val unlock = JSONObject(File(folder, "unlocks.json").readText()).getJSONArray("unlocks").getJSONObject(0)
                    assertEquals("58455042", unlock.getString("title_id"))
                    assertEquals(2, unlock.getInt("id"))
                    assertEquals(40, unlock.getInt("gamerscore"))

                    assertNull(frame(4096))
                    live.onFrame!!("""{"type":"message","text":"Grüße 🏁"}""")
                    live.onFrame!!("""{"type":"message"}""")
                    assertEquals("""{"type":"message","text":"Grüße 🏁"}""", String(frame(4096)!!))
                    assertEquals("""{"type"""", String(frame(8)!!))
                    assertNull(frame(4096))
                }
                assertFalse(play())
            }
        } finally {
            folder.deleteRecursively()
        }
    }
}
