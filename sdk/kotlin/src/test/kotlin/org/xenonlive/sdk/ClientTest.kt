package org.xenonlive.sdk

import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Before
import java.io.File
import java.nio.file.Files
import java.security.GeneralSecurityException
import java.util.concurrent.CopyOnWriteArrayList
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertIs
import kotlin.test.assertNull
import kotlin.test.assertTrue

const val TITLE = 0x58455042

fun until(what: String, done: () -> Boolean) {
    val end = System.nanoTime() + 20_000_000_000
    while (!done()) {
        check(System.nanoTime() < end) { "never: $what" }
        Thread.sleep(10)
    }
}

/** What a real server does not do when asked: it fails. */
class ClientTest {
    private val folder = Files.createTempDirectory("xenon-live").toFile()
    private val server = MockWebServer()
    private val asked = CopyOnWriteArrayList<Pair<String, String>>()

    /** Answers anything but the sign-in; null is 503. */
    private var answer: (path: String, token: String, body: String) -> MockResponse? = { _, _, _ -> null }

    @Before
    fun listen() {
        var tokens = 0
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val path = request.requestUrl!!.encodedPath.removePrefix("/social/v1")
                val body = request.body.readUtf8()
                asked += path to body
                return when (path) {
                    "/auth/challenge" -> ok("""{"nonce":"${"ab".repeat(32)}","expires_in_s":60}""")
                    "/auth/verify" -> ok(
                        """{"token":"t${++tokens}","expires_in_s":86400,"new":false,"xuid":"0009000000000001",
                            "gamertag":"Alpha","friend_code":"7K3Q-M0X1"}""",
                    )
                    else -> answer(path, request.getHeader("Authorization").orEmpty(), body)
                        ?: MockResponse().setResponseCode(503).setBody("<html>")
                }
            }
        }
        server.start()
    }

    @After
    fun stop() {
        server.shutdown()
        folder.deleteRecursively()
    }

    private fun ok(json: String) = MockResponse().setBody(json)
    private fun refused(status: Int, code: String) =
        MockResponse().setResponseCode(status).setBody("""{"error":{"code":"$code","message":"no"}}""")

    private fun client(onEvent: (XenonLiveEvent) -> Unit = {}) = XenonLiveClient(
        server.url("/social").toString(), "social.test", FileKey(File(folder, "key")), folder, onEvent = onEvent,
    )

    private fun count(path: String) = asked.count { it.first == path }

    @Test
    fun `an unlock outlives a restart and a server that is down, and is sent until it is taken`() {
        client().use { it.unlock(TITLE, 1, 10) }
        client().use { live ->
            live.unlock(TITLE, 1, 10)
            live.unlock(TITLE, 2)
            assertEquals(2, live.unlocksWaiting)
            live.start()
            until("a first try") { count("/achievements/unlock") == 1 }
            assertEquals(2, live.unlocksWaiting)
            answer = { path, _, _ -> if (path == "/achievements/unlock") ok("""{"results":[],"gamerscore":10}""") else null }
            until("delivered") { live.unlocksWaiting == 0 }
        }
        val sent = JSONArray(asked.last { it.first == "/achievements/unlock" }.second)
        assertEquals(listOf(1, 2), List(sent.length()) { sent.getJSONObject(it).getInt("id") })
        client().use { assertEquals(0, it.unlocksWaiting) }
    }

    @Test
    fun `a batch that is never accepted does not hold up the rest, but a refused sign-in keeps it`() {
        var status = 403
        answer = { path, _, _ ->
            if (path == "/achievements/unlock") refused(status, if (status == 403) "device_revoked" else "bad_batch") else null
        }
        client().use { live ->
            live.unlock(TITLE, 1)
            live.start()
            until("a first try") { count("/achievements/unlock") == 1 }
            Thread.sleep(100)
            assertEquals(1, live.unlocksWaiting)
            status = 400
            until("dropped") { live.unlocksWaiting == 0 }
        }
    }

    @Test
    fun `an expired token is replaced once`() {
        answer = { path, token, _ ->
            when {
                path == "/friends" && token == "Bearer t2" ->
                    ok("""{"friends":[],"incoming":[],"outgoing":[],"blocked":[]}""")
                else -> refused(401, "unauthorized")
            }
        }
        client().use { live ->
            assertEquals(emptyList(), live.friends().friends)
            assertEquals(2, count("/auth/verify"))
            val error = assertFailsWith<XenonLiveException> { live.messages() }
            assertEquals("unauthorized", error.code)
            assertEquals(3, count("/auth/verify"))
        }
    }

    @Test
    fun `a page of the proxy is an error like any other`() {
        client().use { live ->
            assertEquals(503, assertFailsWith<XenonLiveException> { live.friends() }.status)
        }
    }

    @Test
    fun `saves are those of the other SDKs`() {
        // AES-256-GCM, test case 14 of the specification: the text, then the tag.
        val known = unhex("cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919")
        val cipher = SaveCipher(ByteArray(32))
        assertContentEquals(ByteArray(16), cipher.decrypt(known, ByteArray(12)))

        val own = SaveCipher.load(File(folder, "saves.key"))
        val made = own.encrypt("lap 3".toByteArray())
        val again = SaveCipher.load(File(folder, "saves.key"))
        assertEquals("lap 3", String(again.decrypt(made.data, made.nonce)))
        assertFailsWith<GeneralSecurityException> { cipher.decrypt(made.data, made.nonce) }
    }

    @Test
    fun `a key that cannot be read is no new account`() {
        val file = File(folder, "key")
        val first = FileKey(file).publicKey
        assertContentEquals(first, FileKey(file).publicKey)
        file.writeText("broken")
        assertFailsWith<Exception> { FileKey(file) }
        assertEquals("broken", file.readText())
    }

    @Test
    fun `frames become events, and what is null stays null`() {
        val unlocked = XenonLiveEvent.of(
            JSONObject(
                """{"type":"achievement","gamerscore":40,"unlocked":[{"title_id":"fffe0001","title_name":null,"id":2,
                    "name":null,"description":null,"gamerscore":40,"unlocked_at":1798600000,"rarity_pct":12.5}]}""",
            ),
        )
        assertIs<XenonLiveEvent.AchievementsUnlocked>(unlocked)
        assertNull(unlocked.unlocked.single().name)
        assertEquals(0xfffe0001.toInt(), unlocked.unlocked.single().titleId)
        assertEquals("fffe0001", titleText(unlocked.unlocked.single().titleId))
        val later = XenonLiveEvent.of(JSONObject("""{"type":"trophy","shelf":3}"""))
        assertTrue(later is XenonLiveEvent.Other && later.json.getInt("shelf") == 3)
    }
}
