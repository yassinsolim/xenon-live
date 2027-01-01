// The objects of PROTOCOL.md. XUIDs are its 16 hexadecimal digits, times are Unix seconds.
package org.xenonlive.sdk

import org.json.JSONArray
import org.json.JSONObject

data class User(val xuid: String, val gamertag: String, val friendCode: String) {
    internal constructor(json: JSONObject) :
        this(json.getString("xuid"), json.getString("gamertag"), json.getString("friend_code"))
}

data class Presence(
    val titleId: Int,
    val networkVersion: Long,
    /** "menus", "lobby" or "in_match". */
    val state: String,
    val richPresence: String = "",
    /** The 60 bytes of an XSESSION_INFO, if others can join. Another client's: check them before using them. */
    val session: ByteArray? = null,
) {
    internal constructor(json: JSONObject) : this(
        json.title(), json.getLong("network_version"), json.getString("state"), json.optString("rich_presence"),
        json.text("xsession_info")?.let(::unhex),
    )

    internal fun json(): JSONObject = JSONObject()
        .put("type", "presence").put("title_id", titleText(titleId)).put("network_version", networkVersion)
        .put("state", state).put("rich_presence", richPresence).put("joinable", session != null)
        .putOpt("xsession_info", session?.let(::hex))
}

/** `status`: "online", "away", "busy" or "offline". */
data class Player(
    val user: User, val online: Boolean, val status: String, val avatarId: Int, val presence: Presence?,
) {
    internal constructor(json: JSONObject) : this(
        User(json), json.getBoolean("online"), json.getString("status"), json.getInt("avatar_id"),
        json.optJSONObject("presence")?.let(::Presence),
    )
}

data class Friends(
    val friends: List<Player>, val incoming: List<User>, val outgoing: List<User>, val blocked: List<User>,
) {
    internal constructor(json: JSONObject) : this(
        json.each("friends", ::Player), json.each("incoming", ::User), json.each("outgoing", ::User),
        json.each("blocked", ::User),
    )
}

data class RecentGame(
    val titleId: Int, val titleName: String?, val lastPlayedAt: Long?, val unlockedCount: Int, val gamerscore: Long,
) {
    internal constructor(json: JSONObject) : this(
        json.title(), json.text("title_name"), json.number("last_played_at"), json.getInt("unlocked_count"),
        json.getLong("gamerscore"),
    )
}

/** `zone`: "recreation", "pro", "underground" or "family". */
data class GamerCard(
    val player: Player, val motto: String, val bio: String, val zone: String, val createdAt: Long?,
    val gamerscore: Long, val isFriend: Boolean, val recentGames: List<RecentGame>,
) {
    internal constructor(json: JSONObject) : this(
        Player(json), json.getString("motto"), json.getString("bio"), json.getString("zone"),
        json.number("created_at"), json.getLong("gamerscore"), json.getBoolean("is_friend"),
        json.each("recent_games", ::RecentGame),
    )
}

/** What is null stays as it is. `appearance`: "online", "away", "busy" or "appear_offline". */
data class ProfileChange(
    val gamertag: String? = null, val motto: String? = null, val bio: String? = null, val zone: String? = null,
    val appearance: String? = null, val avatarId: Int? = null,
)

/** `name` is null for a secret one, and where the server has no manifest of the title. */
data class Achievement(
    val id: Int, val name: String?, val description: String?, val gamerscore: Int, val secret: Boolean,
    val rarityPct: Double, val unlocked: Boolean, val unlockedAt: Long?,
) {
    internal constructor(json: JSONObject) : this(
        json.getInt("id"), json.text("name"), json.text("description"), json.getInt("gamerscore"),
        json.getBoolean("secret"), json.getDouble("rarity_pct"), json.getBoolean("unlocked"),
        json.number("unlocked_at"),
    )
}

data class Achievements(
    val titleId: Int, val titleName: String?, val unlockedCount: Int, val totalCount: Int?, val gamerscore: Long,
    val totalGamerscore: Long?, val achievements: List<Achievement>,
) {
    internal constructor(json: JSONObject) : this(
        json.title(), json.text("title_name"), json.getInt("unlocked_count"), json.number("total_count")?.toInt(),
        json.getLong("gamerscore"), json.number("total_gamerscore"), json.each("achievements", ::Achievement),
    )
}

/** When either unlocked it, or null. */
data class ComparedAchievement(
    val id: Int, val name: String?, val gamerscore: Int, val mine: Long?, val theirs: Long?,
) {
    internal constructor(json: JSONObject) : this(
        json.getInt("id"), json.text("name"), json.getInt("gamerscore"), json.number("me"), json.number("other"),
    )
}

data class Comparison(
    val titleId: Int, val titleName: String?, val myGamerscore: Long, val other: User, val theirGamerscore: Long,
    val achievements: List<ComparedAchievement>,
) {
    internal constructor(json: JSONObject) : this(
        json.title(), json.text("title_name"), json.getJSONObject("me").getLong("gamerscore"),
        User(json.getJSONObject("other")), json.getJSONObject("other").getLong("gamerscore"),
        json.each("achievements", ::ComparedAchievement),
    )
}

/** What a toast is made of. */
data class UnlockedAchievement(
    val titleId: Int, val titleName: String?, val id: Int, val name: String?, val description: String?,
    val gamerscore: Int, val unlockedAt: Long, val rarityPct: Double,
) {
    internal constructor(json: JSONObject) : this(
        json.title(), json.text("title_name"), json.getInt("id"), json.text("name"), json.text("description"),
        json.getInt("gamerscore"), json.getLong("unlocked_at"), json.getDouble("rarity_pct"),
    )
}

data class ScoreResult(val updated: Boolean, val score: Long, val rank: Long, val totalEntries: Long) {
    internal constructor(json: JSONObject) :
        this(json.getBoolean("updated"), json.getLong("score"), json.getLong("rank"), json.getLong("total_entries"))
}

data class Leaderboard(
    val titleId: Int, val titleName: String?, val boardId: String, val mode: String, val totalEntries: Long,
    val myRank: Long?, val entries: List<Entry>,
) {
    data class Entry(val rank: Long, val user: User, val avatarId: Int, val score: Long, val updatedAt: Long) {
        internal constructor(json: JSONObject) : this(
            json.getLong("rank"), User(json), json.getInt("avatar_id"), json.getLong("score"),
            json.getLong("updated_at"),
        )
    }

    internal constructor(json: JSONObject) : this(
        json.title(), json.text("title_name"), json.getString("board_id"), json.getString("mode"),
        json.getLong("total_entries"), json.number("my_rank"), json.each("entries", ::Entry),
    )
}

/** Exactly one of `session`, the 60 bytes of an XSESSION_INFO, and `joinToken`, whatever the port joins with. */
data class LobbyOptions(
    val titleId: Int, val networkVersion: Long, val players: Int, val maxPlayers: Int,
    val session: ByteArray? = null, val joinToken: String? = null,
    val mode: String = "", val map: String = "", val region: String = "", val label: String = "",
    val joinable: Boolean = true,
    /** For those who have its code. */
    val unlisted: Boolean = false,
) {
    /** A change may not name what stays. */
    internal fun json(all: Boolean): JSONObject {
        require((session == null) != (joinToken == null)) { "a lobby has a session or a join token" }
        val json = JSONObject()
            .put("players", players).put("max_players", maxPlayers).put("mode", mode).put("map", map)
            .put("region", region).put("label", label).put("joinable", joinable).put("private", unlisted)
            .putOpt("xsession_info", session?.let(::hex)).putOpt("join_token", joinToken)
        return if (all) json.put("title_id", titleText(titleId)).put("network_version", networkVersion) else json
    }
}

/** `session` and `joinToken` are another client's: check them before using them. */
data class Lobby(
    val id: String, val code: String, val host: User, val titleId: Int, val titleName: String?,
    val networkVersion: Long, val mode: String, val map: String, val region: String, val label: String,
    val players: Int, val maxPlayers: Int, val joinable: Boolean, val session: ByteArray?, val joinToken: String?,
) {
    internal constructor(json: JSONObject) : this(
        json.getString("lobby_id"), json.getString("lobby_code"), User(json.getJSONObject("host")), json.title(),
        json.text("title_name"), json.getLong("network_version"), json.getString("mode"), json.getString("map"),
        json.getString("region"), json.getString("label"), json.getInt("players"), json.getInt("max_players"),
        json.getBoolean("joinable"), json.text("xsession_info")?.let(::unhex), json.text("join_token"),
    )
}

data class RecentPlayer(
    val player: Player, val gamerscore: Long, val isFriend: Boolean, val titleId: Int, val titleName: String?,
    val metAt: Long,
) {
    internal constructor(json: JSONObject) : this(
        Player(json), json.getLong("gamerscore"), json.getBoolean("is_friend"), json.title(),
        json.text("title_name"), json.getLong("met_at"),
    )
}

data class Message(val id: String, val from: User, val text: String, val sentAt: Long, val read: Boolean) {
    internal constructor(json: JSONObject) : this(
        json.getString("id"), User(json.getJSONObject("from")), json.getString("text"), json.getLong("sent_at"),
        json.getBoolean("read"),
    )
}

/** A game's has a title, a network version and a session, a party's has a party. */
data class Invite(
    val id: String, val from: User, val titleId: Int?, val networkVersion: Long?, val session: ByteArray?,
    val partyId: String?,
) {
    internal constructor(json: JSONObject) : this(
        json.getString("id"), User(json.getJSONObject("from")), json.text("title_id")?.let { json.title() },
        json.number("network_version"), json.text("xsession_info")?.let(::unhex), json.text("party_id"),
    )
}

data class LinkCode(val code: String, val expiresInSeconds: Long)

data class LinkedDevice(val keyId: Long, val label: String, val addedAt: Long?, val current: Boolean) {
    internal constructor(json: JSONObject) : this(
        json.getLong("key_id"), json.getString("label"), json.number("added_at"), json.getBoolean("current"),
    )
}

data class SaveInfo(
    val titleId: Int, val titleName: String?, val slot: String, val version: Long, val size: Long, val updatedAt: Long,
) {
    internal constructor(json: JSONObject) : this(
        json.title(), json.text("title_name"), json.getString("slot"), json.getLong("version"),
        json.getLong("size"), json.getLong("updated_at"),
    )
}

class SaveData(val info: SaveInfo, val save: ByteArray)

sealed class XenonLiveEvent {
    data class SignedIn(val me: User) : XenonLiveEvent()

    /** `final`: it is no use to try again. */
    data class SignInFailed(val code: String, val final: Boolean) : XenonLiveEvent()

    /** With everything that may have changed since the last time. */
    data class Connected(val friends: Friends, val invites: List<Invite>) : XenonLiveEvent()
    object Disconnected : XenonLiveEvent()
    data class PresenceChanged(val player: Player) : XenonLiveEvent()
    data class FriendRequest(val from: User) : XenonLiveEvent()
    data class FriendAdded(val friend: Player) : XenonLiveEvent()
    data class FriendRemoved(val xuid: String) : XenonLiveEvent()
    data class Invited(val invite: Invite) : XenonLiveEvent()

    /** What the player just unlocked, on any of their devices, and the new Gamerscore. */
    data class AchievementsUnlocked(val unlocked: List<UnlockedAchievement>, val gamerscore: Long) : XenonLiveEvent()
    data class MessageReceived(val message: Message) : XenonLiveEvent()

    /** The lobby that was opened is no more. */
    object LobbyLost : XenonLiveEvent()

    /** Parties, errors, and frames of a later server: as in PROTOCOL.md. */
    class Other(val type: String, val json: JSONObject) : XenonLiveEvent()

    internal companion object {
        fun of(frame: JSONObject): XenonLiveEvent = when (val type = frame.optString("type")) {
            "hello" -> Connected(Friends(frame), frame.each("invites", ::Invite))
            "presence" -> PresenceChanged(Player(frame.getJSONObject("player")))
            "friend_request" -> FriendRequest(User(frame.getJSONObject("from")))
            "friend_added" -> FriendAdded(Player(frame.getJSONObject("friend")))
            "friend_removed" -> FriendRemoved(frame.getString("xuid"))
            "invite" -> Invited(Invite(frame.getJSONObject("invite")))
            "achievement" ->
                AchievementsUnlocked(frame.each("unlocked", ::UnlockedAchievement), frame.getLong("gamerscore"))
            "message" -> MessageReceived(Message(frame.getJSONObject("message")))
            else -> Other(type, frame)
        }
    }
}

internal fun titleText(titleId: Int): String = "%08x".format(titleId)

private fun JSONObject.title(): Int = getString("title_id").toLong(16).toInt()

/** optString of Android makes "null" of null. */
internal fun JSONObject.text(name: String): String? = if (isNull(name)) null else getString(name)

private fun JSONObject.number(name: String): Long? = if (isNull(name)) null else getLong(name)

internal fun <T> JSONObject.each(name: String, make: (JSONObject) -> T): List<T> {
    val array: JSONArray = getJSONArray(name)
    return List(array.length()) { make(array.getJSONObject(it)) }
}
