// xenon-live in Kotlin, with OkHttp 4 and nothing else: for an app whose menus are Android's, or a game in Kotlin. A
// game in C++ can take sdk/examples/android instead, or call this one through jni/xenon_live_jni.h.
//
//     val live = XenonLiveClient("https://example.org/social", "example.org", KeystoreKey(), filesDir, mainExecutor) {
//         if (it is XenonLiveEvent.AchievementsUnlocked) it.unlocked.forEach(::showToast)
//     }
//     live.start()
//     live.unlock(0x58455042, 1)
//     thread { val friends = live.friends() }
package org.xenonlive.sdk

import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import java.io.Closeable
import java.io.File
import java.io.IOException
import java.util.Base64
import java.util.concurrent.Executor
import java.util.concurrent.Executors
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.TimeUnit
import kotlin.random.Random

/** The server refused: `code` is one of PROTOCOL.md, for example "version_conflict". No answer is an [IOException]. */
class XenonLiveException(val status: Int, val code: String, message: String) : IOException(message)

/**
 * One player on one server.
 *
 * [unlock], [setPresence], [start] and [close] return at once. Everything else waits for the answer, so it belongs on
 * a thread other than Android's main one, and throws [XenonLiveException] or [IOException].
 *
 * @param audience the server's XENON_LIVE_AUDIENCE
 * @param folder keeps the unlocks that the server does not have yet
 * @param callbacks where `onEvent` is called: on Android, the activity's `mainExecutor`
 */
class XenonLiveClient(
    url: String,
    private val audience: String,
    private val key: PlayerKey,
    folder: File,
    private val callbacks: Executor = Executor { it.run() },
    private val onEvent: (XenonLiveEvent) -> Unit = {},
) : Closeable {
    private class Session(val token: String, val me: User)

    private val base: HttpUrl = url.toHttpUrl()
    private val http = OkHttpClient.Builder().followRedirects(false).callTimeout(30, TimeUnit.SECONDS).build()

    // A socket whose ping is not answered is closed: how a phone notices that it changed networks.
    private val sockets = http.newBuilder()
        .callTimeout(0, TimeUnit.SECONDS)
        .readTimeout(0, TimeUnit.SECONDS)
        .pingInterval(30, TimeUnit.SECONDS)
        .build()

    /** Everything that happens by itself happens here, one thing after the other. */
    private val worker = Executors.newSingleThreadScheduledExecutor { Thread(it, "xenon-live").apply { isDaemon = true } }

    private val signing = Any()

    @Volatile
    private var session: Session? = null

    private val queue = UnlockQueue(File(folder, "unlocks.json"))

    // Of the worker.
    private var started = false
    private var socket: WebSocket? = null
    private var attempts = 0
    private var deliveryAttempts = 0
    private var presence: Presence? = null
    private var deliveryWaits = false

    @Volatile
    private var lobbyId: String? = null

    @Volatile
    private var closed = false

    /** The frames as they came, for [NativeBridge]. */
    @Volatile
    internal var onFrame: ((String) -> Unit)? = null

    /** Whether friends see the player online. */
    @Volatile
    var connected = false
        private set

    /** With the friend code that others add the player with: show it somewhere. null until the first sign-in. */
    val me: User? get() = session?.me

    /** Signs in and stays connected until [close]. */
    fun start() = work {
        if (!started) {
            started = true
            worker.scheduleWithFixedDelay(::keepLobby, 15, 15, TimeUnit.SECONDS)
            connect()
        }
    }

    override fun close() {
        closed = true
        work {
            socket?.close(1000, null)
            socket = null
            connected = false
        }
        worker.shutdown()
        http.dispatcher.executorService.shutdown()
    }

    /** Remembered, and sent again after each reconnect. */
    fun setPresence(presence: Presence) = work {
        this.presence = presence
        if (connected) socket?.send(presence.json().toString())
    }

    // ---- profiles; `who` is a XUID or a friend code, null is the player ----

    fun gamerCard(who: String? = null): GamerCard =
        GamerCard(call("GET", if (who == null) path("profile") else path("profiles", who)))

    fun changeProfile(change: ProfileChange): GamerCard = GamerCard(
        call(
            "PATCH", path("profile"),
            JSONObject().putOpt("gamertag", change.gamertag).putOpt("motto", change.motto).putOpt("bio", change.bio)
                .putOpt("zone", change.zone).putOpt("appearance", change.appearance)
                .putOpt("avatar_id", change.avatarId),
        ),
    )

    // ---- achievements ----

    /** Kept until the server has it, also over a restart. `gamerscore` counts if the server has no manifest. */
    fun unlock(titleId: Int, achievement: Int, gamerscore: Int = 0) {
        queue.add(
            JSONObject().put("title_id", titleText(titleId)).put("id", achievement).put("gamerscore", gamerscore)
                .put("unlocked_at", System.currentTimeMillis() / 1000),
        )
        work { if (started) deliver() }
    }

    val unlocksWaiting: Int get() = queue.size

    fun achievements(titleId: Int, who: String? = null): Achievements {
        val title = titleText(titleId)
        return Achievements(
            call("GET", if (who == null) path("achievements", title) else path("profiles", who, "achievements", title)),
        )
    }

    fun compareAchievements(titleId: Int, who: String): Comparison =
        Comparison(call("GET", path("achievements", titleText(titleId), "compare", who)))

    // ---- friends ----

    fun friends(): Friends = Friends(call("GET", path("friends")))

    /** Whether they are friends now, which they are if the other one had asked already. */
    fun requestFriend(who: String): Boolean {
        val name = if (who.length == 16) "xuid" else "code"
        return call("POST", path("friends", "request"), JSONObject().put(name, who)).getString("status") == "friends"
    }

    fun acceptFriend(xuid: String): Friends = Friends(call("POST", path("friends", "accept"), xuid(xuid)))
    fun declineFriend(xuid: String) = tell("POST", path("friends", "decline"), xuid(xuid))
    fun removeFriend(xuid: String) = tell("DELETE", path("friends", xuid))
    fun block(xuid: String) = tell("POST", path("friends", "block"), xuid(xuid))
    fun unblock(xuid: String) = tell("POST", path("friends", "unblock"), xuid(xuid))

    fun inviteToGame(xuids: List<String>, titleId: Int, networkVersion: Long, session: ByteArray) {
        call(
            "POST", path("invites"),
            JSONObject().put("kind", "game").put("to", JSONArray(xuids)).put("title_id", titleText(titleId))
                .put("network_version", networkVersion).put("xsession_info", hex(session)),
        )
    }

    // ---- leaderboards ----

    /** `mode`: "best_high", "best_low", "replace" or "increment"; null is the leaderboard's own. */
    fun submitScore(titleId: Int, board: String, score: Long, mode: String? = null): ScoreResult = ScoreResult(
        call(
            "POST", path("leaderboards", titleText(titleId), board),
            JSONObject().put("score", score).putOpt("mode", mode),
        ),
    )

    /** `scope`: "global", "friends" or "around". */
    fun leaderboard(titleId: Int, board: String, scope: String = "global", limit: Int = 25, offset: Int = 0) =
        Leaderboard(
            call(
                "GET",
                path("leaderboards", titleText(titleId), board).newBuilder().addQueryParameter("scope", scope)
                    .addQueryParameter("limit", "$limit").apply {
                        if (offset != 0) addQueryParameter("offset", "$offset")
                    }.build(),
            ),
        )

    // ---- lobbies ----

    /** In place of the one before, and kept alive until it is closed. */
    fun openLobby(options: LobbyOptions): Lobby =
        Lobby(call("POST", path("lobbies"), options.json(all = true))).also { lobbyId = it.id }

    fun updateLobby(options: LobbyOptions): Lobby {
        val id = checkNotNull(lobbyId) { "no lobby is open" }
        return Lobby(call("PATCH", path("lobbies", id), options.json(all = false)))
    }

    fun closeLobby() {
        val id = lobbyId ?: return
        lobbyId = null
        tell("DELETE", path("lobbies", id))
    }

    fun lobbies(titleId: Int? = null, networkVersion: Long? = null, joinable: Boolean? = null): List<Lobby> {
        val url = path("lobbies").newBuilder()
        titleId?.let { url.addQueryParameter("title_id", titleText(it)) }
        networkVersion?.let { url.addQueryParameter("network_version", "$it") }
        joinable?.let { url.addQueryParameter("joinable", if (it) "1" else "0") }
        return call("GET", url.build()).each("lobbies", ::Lobby)
    }

    fun lobby(code: String): Lobby = Lobby(call("GET", path("lobbies", "code", code)))

    // ---- recent players and messages ----

    fun reportMet(titleId: Int, xuids: List<String>) = tell(
        "POST", path("recent-players"),
        JSONObject().put("title_id", titleText(titleId)).put("xuids", JSONArray(xuids)),
    )

    fun recentPlayers(): List<RecentPlayer> = call("GET", path("recent-players")).each("players", ::RecentPlayer)

    fun sendMessage(to: String, text: String) =
        tell("POST", path("messages"), JSONObject().put("to", to).put("text", text))

    fun messages(): List<Message> = call("GET", path("messages")).each("messages", ::Message)
    fun markRead(messageId: String) = tell("POST", path("messages", messageId, "read"))
    fun deleteMessage(messageId: String) = tell("DELETE", path("messages", messageId))

    // ---- devices ----

    /** For the player to type in on the new device. */
    fun linkCode(): LinkCode =
        call("POST", path("devices", "link-code")).let { LinkCode(it.getString("code"), it.getLong("expires_in_s")) }

    /**
     * Makes this device one of the account that showed `code`, and signs in to it. Before [start] and anything else: a
     * key that has signed in has an account of its own.
     */
    fun claimDevice(code: String, label: String): User = synchronized(signing) {
        // Signed as it is written on the screen, however it was typed.
        val digits = code.uppercase().filter { it.isLetterOrDigit() }
        val written = if (digits.length == 8) "${digits.take(4)}-${digits.drop(4)}" else code
        signIn("devices/claim", "xenon-live-link-v1", "\n$written") { it.put("code", written).put("device_label", label) }
            .me
    }

    fun devices(): List<LinkedDevice> = call("GET", path("devices")).each("devices", ::LinkedDevice)
    fun revokeDevice(keyId: Long) = tell("DELETE", path("devices", "$keyId"))

    // ---- saves ----

    /**
     * `after`: the version this device last saw, 0 for a new slot, null to overwrite whatever is there. If another
     * device has stored a newer one the code is "version_conflict": ask the player which one to keep.
     */
    fun putSave(titleId: Int, slot: String, save: ByteArray, after: Long?, cipher: SaveCipher): SaveInfo {
        val made = cipher.encrypt(save)
        return SaveInfo(
            call(
                "PUT", path("saves", titleText(titleId), slot),
                JSONObject().put("data", Base64.getEncoder().encodeToString(made.data)).put("nonce", hex(made.nonce))
                    .put("sha256", hex(sha256(made.data))).putOpt("if_version", after),
            ),
        )
    }

    fun save(titleId: Int, slot: String, cipher: SaveCipher): SaveData {
        val json = call("GET", path("saves", titleText(titleId), slot))
        val data = Base64.getDecoder().decode(json.getString("data"))
        return SaveData(SaveInfo(json), cipher.decrypt(data, unhex(json.getString("nonce"))))
    }

    fun saves(): List<SaveInfo> = call("GET", path("saves")).each("saves", ::SaveInfo)
    fun deleteSave(titleId: Int, slot: String) = tell("DELETE", path("saves", titleText(titleId), slot))

    // ---- everything else ----

    /** Any request of PROTOCOL.md, for example `request("GET", "/v1/parties/$id")`. */
    fun request(method: String, path: String, body: JSONObject? = null): JSONObject =
        call(method, "${base.toString().trimEnd('/')}$path".toHttpUrl(), body)

    /** Runs it after what the client is doing. */
    internal fun work(task: () -> Unit) {
        try {
            worker.execute(task)
        } catch (_: RejectedExecutionException) { // closed
        }
    }

    private fun path(vararg segments: String): HttpUrl = base.newBuilder().addPathSegment("v1")
        .apply { segments.forEach { addPathSegment(it) } }.build()

    private fun xuid(xuid: String) = JSONObject().put("xuid", xuid)

    private fun tell(method: String, url: HttpUrl, body: JSONObject? = null) {
        call(method, url, body)
    }

    private fun call(method: String, url: HttpUrl, body: Any? = null): JSONObject {
        val session = session ?: signIn(null)
        return try {
            send(method, url, body, session.token)
        } catch (error: XenonLiveException) {
            if (error.status != 401) throw error
            send(method, url, body, signIn(session).token)
        }
    }

    private fun send(method: String, url: HttpUrl, body: Any?, token: String?): JSONObject {
        val content = when {
            body != null -> body.toString().toRequestBody(JSON)
            method == "GET" || method == "DELETE" -> null
            else -> ByteArray(0).toRequestBody()
        }
        val request = Request.Builder().url(url).method(method, content)
        token?.let { request.header("Authorization", "Bearer $it") }
        return http.newCall(request.build()).execute().use { response ->
            val text = response.body?.string().orEmpty()
            val json = try {
                if (text.isEmpty()) JSONObject() else JSONObject(text)
            } catch (_: JSONException) { // the proxy's
                JSONObject()
            }
            if (!response.isSuccessful) {
                val error = json.optJSONObject("error") ?: JSONObject()
                throw XenonLiveException(
                    response.code, error.optString("code"), error.optString("message", "HTTP ${response.code}"),
                )
            }
            json
        }
    }

    /** A new session in place of `old`, unless another thread has made one since. */
    private fun signIn(old: Session?): Session = synchronized(signing) {
        session?.takeIf { it !== old } ?: signIn("auth/verify", "xenon-live-auth-v1", "") { it }
    }

    private fun signIn(path: String, name: String, tail: String, more: (JSONObject) -> JSONObject): Session {
        val nonce = send("POST", path("auth", "challenge"), null, null).getString("nonce")
        // That of this key, which on a linked device is not the account's.
        val xuid = "0009" + hex(sha256(key.publicKey)).take(12)
        val signature = key.sign("$name\n$audience\n$nonce\n$xuid$tail".toByteArray())
        val body = JSONObject().put("nonce", nonce).put("public_key", hex(key.publicKey))
            .put("signature", hex(signature))
        val answer = send("POST", path(*path.split('/').toTypedArray()), more(body), null)
        return Session(answer.getString("token"), User(answer)).also {
            session = it
            report(XenonLiveEvent.SignedIn(it.me))
        }
    }

    private fun report(event: XenonLiveEvent) = callbacks.execute { onEvent(event) }

    // ---- on the worker ----

    private fun connect() {
        if (closed || socket != null) return
        val session = try {
            session ?: signIn(null)
        } catch (error: XenonLiveException) {
            val final = error.status in 400..499 && error.status != 429
            report(XenonLiveEvent.SignInFailed(error.code, final))
            if (!final) again(::connect, attempts++)
            return
        } catch (_: IOException) {
            report(XenonLiveEvent.SignInFailed("", false))
            again(::connect, attempts++)
            return
        }
        val request = Request.Builder().url(path("ws")).header("Authorization", "Bearer ${session.token}").build()
        socket = sockets.newWebSocket(request, Listener(session))
    }

    private inner class Listener(private val session: Session) : WebSocketListener() {
        override fun onMessage(webSocket: WebSocket, text: String) = work {
            if (webSocket === socket) received(text)
        }

        override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
            webSocket.close(1000, null)
            lost(webSocket, 0)
        }

        override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) =
            lost(webSocket, response?.code ?: 0)

        private fun lost(webSocket: WebSocket, status: Int) = work {
            if (webSocket === socket) {
                socket = null
                if (connected) {
                    connected = false
                    report(XenonLiveEvent.Disconnected)
                }
                if (status == 401 && this@XenonLiveClient.session === session) this@XenonLiveClient.session = null
                again(::connect, attempts++)
                deliver()
            }
        }
    }

    private fun received(text: String) {
        val frame = try {
            JSONObject(text)
        } catch (_: JSONException) {
            return
        }
        val event = try {
            XenonLiveEvent.of(frame)
        } catch (_: JSONException) { // of a later server
            XenonLiveEvent.Other(frame.optString("type"), frame)
        }
        if (event is XenonLiveEvent.Connected) {
            connected = true
            attempts = 0
            presence?.let { socket?.send(it.json().toString()) }
        }
        onFrame?.invoke(text)
        report(event)
        if (event is XenonLiveEvent.Connected) deliver()
    }

    private fun deliver() {
        // While a socket opens, the server has nowhere to send the toast: this is called again when it is open or lost.
        if (deliveryWaits || session == null || (socket != null && !connected)) return
        while (!closed) {
            val batch = queue.first(BATCH)
            if (batch.isEmpty()) return
            try {
                // One that is refused by itself has an error in the answer, and no use in being sent again.
                call("POST", path("achievements", "unlock"), JSONArray(batch))
            } catch (error: IOException) {
                val final = error is XenonLiveException && error.status in 400..499 && error.status !in LATER
                if (!final) {
                    deliveryWaits = true
                    again({
                        deliveryWaits = false
                        deliver()
                    }, deliveryAttempts++)
                    return
                }
            }
            deliveryAttempts = 0
            queue.remove(batch.size)
        }
    }

    private fun keepLobby() {
        val id = lobbyId ?: return
        try {
            call("PATCH", path("lobbies", id), JSONObject())
        } catch (error: XenonLiveException) {
            if (error.status == 404 && lobbyId == id) {
                lobbyId = null
                report(XenonLiveEvent.LobbyLost)
            }
        } catch (_: IOException) { // in 15 seconds again
        }
    }

    /** After 1, 2, 4, ... 60 seconds, and not all players at once. */
    private fun again(task: () -> Unit, attempt: Int) {
        if (closed) return
        val most = minOf(60_000L, 1000L shl minOf(attempt, 6))
        try {
            worker.schedule(task, Random.nextLong(most / 2, most + 1), TimeUnit.MILLISECONDS)
        } catch (_: RejectedExecutionException) { // closed
        }
    }

    private companion object {
        val JSON = "application/json".toMediaType()
        const val BATCH = 32

        /** Not the fault of the unlocks; 401 and 403 are of the sign-in. */
        val LATER = setOf(401, 403, 408, 429)
    }
}

/** Unlocks that the server does not have yet, in a file. */
private class UnlockQueue(private val file: File) {
    private val waiting: MutableList<JSONObject> = try {
        JSONObject(file.readText()).each("unlocks") { it }.toMutableList()
    } catch (_: IOException) { // none yet
        mutableListOf()
    } catch (_: JSONException) {
        mutableListOf()
    }

    val size: Int @Synchronized get() = waiting.size

    @Synchronized
    fun add(unlock: JSONObject) {
        val key = { it: JSONObject -> it.getString("title_id") to it.getInt("id") }
        if (waiting.none { key(it) == key(unlock) }) {
            waiting += unlock
            save()
        }
    }

    @Synchronized
    fun first(count: Int): List<JSONObject> = waiting.take(count)

    @Synchronized
    fun remove(count: Int) {
        waiting.subList(0, count).clear()
        save()
    }

    private fun save() {
        try {
            writeWhole(file, JSONObject().put("unlocks", JSONArray(waiting)).toString().toByteArray())
        } catch (_: IOException) { // then it is only kept until the game ends
        }
    }
}
