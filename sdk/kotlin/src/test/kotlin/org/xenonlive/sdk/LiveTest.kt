package org.xenonlive.sdk

import org.junit.After
import org.junit.Assume.assumeTrue
import org.junit.Before
import java.io.File
import java.nio.file.Files
import java.util.concurrent.CopyOnWriteArrayList
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** With XENON_LIVE_TEST_URL and XENON_LIVE_TEST_AUDIENCE, against a server, which gets new players. */
class LiveTest {
    /** Without a manifest, which would say what leaderboards there are. */
    private val UNLISTED = 0x584507ff

    private val folder = Files.createTempDirectory("xenon-live").toFile()
    private val events = CopyOnWriteArrayList<XenonLiveEvent>()
    private val clients = mutableListOf<XenonLiveClient>()

    private fun client(name: String, onEvent: (XenonLiveEvent) -> Unit = {}): XenonLiveClient = XenonLiveClient(
        System.getenv("XENON_LIVE_TEST_URL"), System.getenv("XENON_LIVE_TEST_AUDIENCE"),
        FileKey(File(folder, "$name.key")), File(folder, name), onEvent = onEvent,
    ).also { clients += it }

    private inline fun <reified T> event(): T? = events.filterIsInstance<T>().firstOrNull()

    @Before
    fun server() = assumeTrue("no XENON_LIVE_TEST_URL", System.getenv("XENON_LIVE_TEST_URL") != null)

    @After
    fun close() {
        clients.forEach { it.close() }
        folder.deleteRecursively()
    }

    @Test
    fun `two players, and a second device`() {
        val a = client("a") { events += it }
        val b = client("b")
        a.unlock(TITLE, 1, 10) // before there is a session
        a.setPresence(Presence(TITLE, 1, "menus", "Café 🏁"))
        a.start()
        b.start()
        until("connected") { a.connected && b.connected }
        until("the toast") { event<XenonLiveEvent.AchievementsUnlocked>() != null }
        assertEquals(1, event<XenonLiveEvent.AchievementsUnlocked>()!!.unlocked.single().id)
        until("delivered") { a.unlocksWaiting == 0 }
        val (alpha, beta) = a.me!! to b.me!!

        val card = a.changeProfile(ProfileChange(motto = "Seitwärts", avatarId = 7))
        assertEquals("Seitwärts" to 7, card.motto to card.player.avatarId)
        assertEquals(10, card.gamerscore)
        assertTrue(b.achievements(TITLE, alpha.friendCode).achievements.single { it.id == 1 }.unlocked)
        val compared = b.compareAchievements(TITLE, alpha.xuid)
        assertEquals(0L to 10L, compared.myGamerscore to compared.theirGamerscore)
        val first = compared.achievements.single { it.id == 1 }
        assertNull(first.mine)
        assertNotNull(first.theirs)

        assertEquals(false, b.requestFriend(alpha.friendCode))
        assertEquals(listOf(beta), a.acceptFriend(beta.xuid).friends.map { it.user })
        until("friends") { event<XenonLiveEvent.FriendAdded>() != null }
        until("the presence") { b.friends().friends.single().presence?.richPresence == "Café 🏁" }
        b.sendMessage(alpha.xuid, "Another lap?")
        until("the message") { event<XenonLiveEvent.MessageReceived>()?.message?.text == "Another lap?" }
        a.markRead(a.messages().single().id)
        assertTrue(a.messages().single().read)
        b.inviteToGame(listOf(alpha.xuid), TITLE, 1, ByteArray(60) { (it + 1).toByte() })
        until("the invitation") { event<XenonLiveEvent.Invited>()?.invite?.session?.get(59) == 60.toByte() }
        a.reportMet(TITLE, listOf(beta.xuid))
        assertEquals(beta, a.recentPlayers().single().player.user)

        assertTrue(a.submitScore(UNLISTED, "kotlin.test", -5, "best_low").updated)
        assertEquals(listOf(-5L), b.leaderboard(UNLISTED, "kotlin.test", "friends").entries.map { it.score })

        val options = LobbyOptions(TITLE, 1, players = 1, maxPlayers = 8, joinToken = "relay-1", map = "harbor")
        val lobby = a.openLobby(options)
        assertEquals("relay-1" to "harbor", b.lobby(lobby.code).let { it.joinToken to it.map })
        assertEquals(2, a.updateLobby(options.copy(players = 2)).players)
        assertTrue(b.lobbies(TITLE, 1, joinable = true).any { it.id == lobby.id })
        a.closeLobby()
        assertEquals(404, assertFailsWith<XenonLiveException> { b.lobby(lobby.code) }.status)

        val cipher = SaveCipher.load(File(folder, "saves.key"))
        val stored = a.putSave(TITLE, "slot1", "lap 3".toByteArray(), 0, cipher)
        val conflict = assertFailsWith<XenonLiveException> { a.putSave(TITLE, "slot1", ByteArray(1), 0, cipher) }
        assertEquals("version_conflict", conflict.code)

        val phone = client("phone")
        assertEquals(alpha, phone.claimDevice(a.linkCode().code.lowercase().replace("-", " "), "Phone"))
        val back = phone.save(TITLE, "slot1", cipher)
        assertEquals("lap 3" to stored.version, String(back.save) to back.info.version)
        assertEquals("Phone", phone.devices().single { it.current }.label)
    }
}
