// xenon_live.hpp - xenon_live.h for C++20: typed answers, function objects and a lock.
//
// Every member function may be called from any thread. Callbacks run with the
// client's lock held, on the thread that brought the answer: they may call the
// client, but must not wait for another thread that does, and must not throw.
#ifndef XENON_LIVE_HPP
#define XENON_LIVE_HPP

#include "xenon_live.h"

#include <array>
#include <cstring>
#include <functional>
#include <memory>
#include <mutex>
#include <new>
#include <optional>
#include <span>
#include <stdexcept>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace xenon_live {

using Player = xl_player;
using Profile = xl_profile;
using ProfileChange = xl_profile_change;
using Presence = xl_presence;
using RecentGame = xl_recent_game;
using Achievement = xl_achievement;
using Score = xl_score;
using Lobby = xl_lobby;
using LobbyOptions = xl_lobby_options;
using LobbyFilter = xl_lobby_filter;
using Invite = xl_invite;
using Message = xl_message;
using Save = xl_save;
using PublicKey = std::array<std::uint8_t, XL_PUBLIC_KEY_SIZE>;
using Session = std::array<std::uint8_t, XL_SESSION_SIZE>;

inline std::string xuid_text(std::uint64_t xuid) {
    char out[XL_XUID_TEXT];
    xl_xuid_text(xuid, out);
    return out;
}

inline std::optional<std::string> normalize_code(const std::string& typed) {
    char out[XL_CODE_TEXT];
    if (!xl_code_normalize(typed.c_str(), out)) {
        return std::nullopt;
    }
    return out;
}

inline std::string json_string(xl_json value) {
    std::string out(value.size, '\0');
    out.resize(xl_json_text(value, out.data(), out.size()) ? std::strlen(out.c_str()) : 0);
    return out;
}

struct Nothing {};

template <class T>
struct Result {
    xl_result result = XL_OK;
    int status = 0;
    std::string code;    // the server's error code
    std::string message; // in English
    T value{};

    explicit operator bool() const { return result == XL_OK; }
};

template <class T>
using Done = std::function<void(const Result<T>&)>;

struct Friends {
    std::vector<Player> friends, incoming, outgoing, blocked;
};

struct PartySession {
    std::uint32_t title_id = 0;
    std::uint32_t network_version = 0;
    bool find_game = false;
    Session session{};
};

struct Party {
    std::string id;
    std::uint64_t leader = 0;
    bool open = false;
    std::int64_t max_members = 0;
    std::int64_t revision = 0;
    std::vector<Player> members;
    std::optional<PartySession> session;
};

struct ProfileCard {
    Profile profile{};
    std::vector<RecentGame> recent_games;
};

struct Achievements {
    std::string title_name;
    bool registered = false; // whether the server has a manifest of the title
    std::int64_t unlocked = 0, total = 0;
    std::int64_t gamerscore = 0, total_gamerscore = 0;
    std::vector<Achievement> achievements;
};

struct Comparison {
    struct Entry {
        Achievement achievement{};
        std::int64_t me = 0, other = 0; // when each unlocked it; 0: not yet
    };
    Player me{}, other{};
    std::int64_t my_gamerscore = 0, other_gamerscore = 0;
    std::vector<Entry> achievements;
};

struct Leaderboard {
    std::string mode;
    std::int64_t total = 0;
    std::int64_t my_rank = 0; // 0: none
    std::vector<Score> entries;
};

struct Submitted {
    bool updated = false;
    std::int64_t score = 0; // the one that stands
    std::int64_t rank = 0;
    std::int64_t total = 0;
};

struct RecentPlayer {
    Player player{};
    std::int64_t gamerscore = 0;
    bool is_friend = false;
    std::uint32_t title_id = 0;
    std::string title_name;
    std::int64_t met_at = 0;
};

struct Inbox {
    std::int64_t unread = 0;
    std::vector<Message> messages; // the newest first
};

struct LinkCode {
    std::string code;
    std::int64_t expires_in_s = 0;
};

struct Device {
    std::int64_t key_id = 0;
    std::string label;
    std::int64_t added_at = 0; // 0: unknown
    bool current = false;
};

struct Saves {
    std::int64_t used = 0, quota = 0;
    std::vector<Save> saves;
};

struct SaveData {
    Save save{};
    std::vector<std::uint8_t> data; // ciphertext, as it was put
};

namespace detail {

inline std::int64_t number(xl_json json, const char* name) {
    return xl_json_int(xl_json_get(json, name), 0);
}

inline bool flag(xl_json json, const char* name) {
    return xl_json_bool(xl_json_get(json, name), false);
}

inline std::string string(xl_json json, const char* name) {
    return json_string(xl_json_get(json, name));
}

inline std::uint32_t title(xl_json json, const char* name) {
    std::uint8_t bytes[4] = {};
    xl_unhex(string(json, name).c_str(), bytes, sizeof bytes);
    return std::uint32_t{bytes[0]} << 24 | std::uint32_t{bytes[1]} << 16 | std::uint32_t{bytes[2]} << 8 | bytes[3];
}

template <class F>
void each(xl_json array, F&& f) {
    xl_json element;
    for (std::size_t at = 0; xl_json_next(array, &at, &element);) {
        f(element);
    }
}

template <class T>
std::vector<T> list(xl_json array, bool (*read)(xl_json, T*)) {
    std::vector<T> out;
    each(array, [&](xl_json element) {
        T value;
        if (read(element, &value)) {
            out.push_back(value);
        }
    });
    return out;
}

inline bool read(xl_json, Nothing&) {
    return true;
}
inline bool read(xl_json json, Player& out) {
    return xl_read_player(json, &out);
}
inline bool read(xl_json json, ProfileCard& out) {
    out.recent_games = list(xl_json_get(json, "recent_games"), xl_read_recent_game);
    return xl_read_profile(json, &out.profile);
}
inline bool read(xl_json json, Friends& out) {
    out.friends = list(xl_json_get(json, "friends"), xl_read_player);
    out.incoming = list(xl_json_get(json, "incoming"), xl_read_player);
    out.outgoing = list(xl_json_get(json, "outgoing"), xl_read_player);
    out.blocked = list(xl_json_get(json, "blocked"), xl_read_player);
    return xl_json_get(json, "friends").data != nullptr;
}
inline bool read(xl_json json, Party& out) {
    out.id = string(json, "id");
    out.open = flag(json, "open");
    out.max_members = number(json, "max_members");
    out.revision = number(json, "revision");
    out.members = list(xl_json_get(json, "members"), xl_read_player);
    out.session.reset();
    const xl_json session = xl_json_get(json, "session");
    if (!xl_json_is_null(session)) {
        PartySession found;
        found.title_id = title(session, "title_id");
        found.network_version = static_cast<std::uint32_t>(number(session, "network_version"));
        found.find_game = xl_json_is(xl_json_get(session, "kind"), "find_game");
        if (xl_unhex(string(session, "xsession_info").c_str(), found.session.data(), found.session.size())) {
            out.session = found;
        }
    }
    return !out.id.empty() && xl_xuid_parse(string(json, "leader").c_str(), &out.leader);
}
inline bool read(xl_json json, Achievements& out) {
    out.title_name = string(json, "title_name");
    out.registered = flag(json, "registered");
    out.unlocked = number(json, "unlocked_count");
    out.total = number(json, "total_count");
    out.gamerscore = number(json, "gamerscore");
    out.total_gamerscore = number(json, "total_gamerscore");
    out.achievements = list(xl_json_get(json, "achievements"), xl_read_achievement);
    return xl_json_get(json, "achievements").data != nullptr;
}
inline bool read(xl_json json, Comparison& out) {
    const xl_json me = xl_json_get(json, "me");
    const xl_json other = xl_json_get(json, "other");
    out.my_gamerscore = number(me, "gamerscore");
    out.other_gamerscore = number(other, "gamerscore");
    each(xl_json_get(json, "achievements"), [&](xl_json element) {
        Comparison::Entry entry;
        if (xl_read_achievement(element, &entry.achievement)) {
            entry.me = number(element, "me");
            entry.other = number(element, "other");
            out.achievements.push_back(entry);
        }
    });
    return xl_read_player(me, &out.me) && xl_read_player(other, &out.other);
}
inline bool read(xl_json json, Leaderboard& out) {
    out.mode = string(json, "mode");
    out.total = number(json, "total_entries");
    out.my_rank = number(json, "my_rank");
    out.entries = list(xl_json_get(json, "entries"), xl_read_score);
    return xl_json_get(json, "entries").data != nullptr;
}
inline bool read(xl_json json, Submitted& out) {
    out.updated = flag(json, "updated");
    out.score = number(json, "score");
    out.rank = number(json, "rank");
    out.total = number(json, "total_entries");
    return out.rank > 0;
}
inline bool read(xl_json json, Lobby& out) {
    return xl_read_lobby(json, &out);
}
inline bool read(xl_json json, std::vector<Lobby>& out) {
    out = list(xl_json_get(json, "lobbies"), xl_read_lobby);
    return xl_json_get(json, "lobbies").data != nullptr;
}
inline bool read(xl_json json, std::vector<RecentPlayer>& out) {
    each(xl_json_get(json, "players"), [&](xl_json element) {
        RecentPlayer recent;
        if (xl_read_player(element, &recent.player)) {
            recent.gamerscore = number(element, "gamerscore");
            recent.is_friend = flag(element, "is_friend");
            recent.title_id = title(element, "title_id");
            recent.title_name = string(element, "title_name");
            recent.met_at = number(element, "met_at");
            out.push_back(std::move(recent));
        }
    });
    return xl_json_get(json, "players").data != nullptr;
}
inline bool read(xl_json json, Inbox& out) {
    out.unread = number(json, "unread");
    out.messages = list(xl_json_get(json, "messages"), xl_read_message_view);
    return xl_json_get(json, "messages").data != nullptr;
}
inline bool read(xl_json json, LinkCode& out) {
    out.code = string(json, "code");
    out.expires_in_s = number(json, "expires_in_s");
    return !out.code.empty();
}
inline bool read(xl_json json, std::vector<Device>& out) {
    each(xl_json_get(json, "devices"), [&](xl_json element) {
        out.push_back({number(element, "key_id"), string(element, "label"), number(element, "added_at"),
                       flag(element, "current")});
    });
    return xl_json_get(json, "devices").data != nullptr;
}
inline bool read(xl_json json, Save& out) {
    return xl_read_save(json, &out);
}
inline bool read(xl_json json, Saves& out) {
    out.used = number(json, "used");
    out.quota = number(json, "quota");
    out.saves = list(xl_json_get(json, "saves"), xl_read_save);
    return xl_json_get(json, "saves").data != nullptr;
}
inline bool read(xl_json json, SaveData& out) {
    if (!xl_read_save(json, &out.save) || out.save.size > XL_SAVE_MAX) {
        return false;
    }
    std::size_t size = out.save.size;
    out.data.resize(size);
    return xl_read_save_data(json, out.data.data(), &size) && size == out.data.size();
}

} // namespace detail

class Client;

// What a port lends to the client: see xl_transport. A transport has to outlive its client, and to be done with
// every request when the client is destroyed.
class Transport {
public:
    virtual ~Transport() = default;

    // Reports with client.http_complete, from any thread.
    virtual bool http_send(Client& client, std::uint32_t id, const xl_http_request& request) = 0;
    virtual bool sign(std::span<const std::uint8_t> message, std::uint8_t (&signature)[XL_SIGNATURE_MAX],
                      std::size_t& size) = 0;

    // Reports with client.ws_message and client.ws_closed.
    virtual bool ws_open(Client& client, const char* url, const char* authorization) = 0;
    virtual bool ws_send(std::string_view text) = 0;
    virtual void ws_close() = 0;

    virtual void save_queue(std::span<const std::uint8_t>) {}
    virtual std::size_t load_queue(std::span<std::uint8_t>) { return 0; }
};

struct Config {
    std::string url;
    std::string audience;
    PublicKey public_key{};
};

class Client {
public:
    using OnEvent = std::function<void(const xl_event&)>;

    Client(const Config& config, Transport& transport, OnEvent on_event = {})
        : transport_(transport), on_event_(std::move(on_event)) {
        xl_transport table{};
        table.user = this;
        table.http_send = [](void* user, xl_client*, std::uint32_t id, const xl_http_request* request) {
            return self(user).transport_.http_send(self(user), id, *request);
        };
        table.ws_open = [](void* user, xl_client*, const char* url, const char* authorization) {
            return self(user).transport_.ws_open(self(user), url, authorization);
        };
        table.ws_send = [](void* user, const char* text, std::size_t size) {
            return self(user).transport_.ws_send({text, size});
        };
        table.ws_close = [](void* user) { self(user).transport_.ws_close(); };
        table.sign = [](void* user, const void* message, std::size_t size, std::uint8_t* signature,
                        std::size_t* signature_size) {
            std::uint8_t made[XL_SIGNATURE_MAX];
            if (!self(user).transport_.sign({static_cast<const std::uint8_t*>(message), size}, made,
                                            *signature_size) ||
                *signature_size > sizeof made) {
                return false;
            }
            std::memcpy(signature, made, *signature_size);
            return true;
        };
        table.queue_save = [](void* user, const void* data, std::size_t size) {
            self(user).transport_.save_queue({static_cast<const std::uint8_t*>(data), size});
        };
        table.queue_load = [](void* user, void* data, std::size_t capacity) {
            return self(user).transport_.load_queue({static_cast<std::uint8_t*>(data), capacity});
        };
        xl_config c{};
        c.url = config.url.c_str();
        c.audience = config.audience.c_str();
        std::memcpy(c.public_key, config.public_key.data(), sizeof c.public_key);
        c.on_event = [](void* user, const xl_event* event) {
            if (self(user).on_event_) {
                self(user).on_event_(*event);
            }
        };
        c.event_user = this;
        const Lock lock(mutex_);
        switch (xl_client_create(&c, &table, &client_)) {
        case XL_OK:
            break;
        case XL_ERR_MEMORY:
            throw std::bad_alloc();
        default:
            throw std::invalid_argument("xenon_live: a url with http(s), an audience and an uncompressed public key");
        }
    }

    ~Client() {
        const Lock lock(mutex_);
        xl_client_destroy(client_);
    }

    Client(const Client&) = delete;
    Client& operator=(const Client&) = delete;

    // ---- what the transport reports ----

    void http_complete(std::uint32_t id, int status, std::string_view body) {
        const Lock lock(mutex_);
        xl_http_complete(client_, id, status, body.data(), body.size());
    }
    void ws_message(std::string_view text) {
        const Lock lock(mutex_);
        xl_ws_message(client_, text.data(), text.size());
    }
    void ws_closed(int http_status = 0) {
        const Lock lock(mutex_);
        xl_ws_closed(client_, http_status);
    }

    // ---- the session ----

    void start() {
        const Lock lock(mutex_);
        xl_client_start(client_);
    }
    void stop() {
        const Lock lock(mutex_);
        xl_client_stop(client_);
    }
    void poll() {
        const Lock lock(mutex_);
        xl_client_poll(client_);
    }
    bool signed_in() const {
        const Lock lock(mutex_);
        return xl_client_signed_in(client_);
    }
    bool connected() const {
        const Lock lock(mutex_);
        return xl_client_connected(client_);
    }
    std::uint64_t xuid() const {
        const Lock lock(mutex_);
        return xl_client_xuid(client_);
    }
    std::string gamertag() const {
        const Lock lock(mutex_);
        return xl_client_gamertag(client_);
    }
    std::string friend_code() const {
        const Lock lock(mutex_);
        return xl_client_friend_code(client_);
    }
    std::string lobby_id() const {
        const Lock lock(mutex_);
        return xl_client_lobby(client_);
    }
    xl_result set_presence(const Presence& presence) {
        const Lock lock(mutex_);
        return xl_set_presence(client_, &presence);
    }

    // ---- profiles ----

    void profile(Done<ProfileCard> done) {
        ask(std::move(done), [](auto... to) { return xl_get_profile(to...); }, nullptr);
    }
    // `who`: a XUID's 16 digits or a friend code.
    void profile(const std::string& who, Done<ProfileCard> done) {
        ask(std::move(done), [](auto... to) { return xl_get_profile(to...); }, who.c_str());
    }
    void change_profile(const ProfileChange& change, Done<ProfileCard> done) {
        ask(std::move(done), xl_change_profile, &change);
    }

    // ---- friends, invitations and parties ----

    void friends(Done<Friends> done) { ask(std::move(done), xl_get_friends); }
    void request_friend(const std::string& who, Done<Nothing> done) {
        ask(std::move(done), xl_request_friend, who.c_str());
    }
    void accept_friend(std::uint64_t xuid, Done<Friends> done) { ask(std::move(done), xl_accept_friend, xuid); }
    void decline_friend(std::uint64_t xuid, Done<Nothing> done) { ask(std::move(done), xl_decline_friend, xuid); }
    void remove_friend(std::uint64_t xuid, Done<Nothing> done) { ask(std::move(done), xl_remove_friend, xuid); }
    void block(std::uint64_t xuid, Done<Nothing> done) { ask(std::move(done), xl_block, xuid); }
    void unblock(std::uint64_t xuid, Done<Nothing> done) { ask(std::move(done), xl_unblock, xuid); }

    void invite_to_game(std::span<const std::uint64_t> xuids, std::uint32_t title_id, std::uint32_t network_version,
                        const Session& session, Done<Nothing> done) {
        ask(std::move(done), xl_invite_to_game, xuids.data(), xuids.size(), title_id, network_version,
            session.data());
    }
    void invite_to_party(std::span<const std::uint64_t> xuids, Done<Nothing> done) {
        ask(std::move(done), xl_invite_to_party, xuids.data(), xuids.size());
    }
    void dismiss_invite(const std::string& id, Done<Nothing> done) {
        ask(std::move(done), xl_dismiss_invite, id.c_str());
    }

    void create_party(bool open, Done<Party> done) { ask(std::move(done), xl_create_party, open); }
    void party(const std::string& id, Done<Party> done) { ask(std::move(done), xl_get_party, id.c_str()); }
    void open_party(const std::string& id, bool open, Done<Party> done) {
        ask(std::move(done), xl_open_party, id.c_str(), open);
    }
    void join_party(const std::string& id, Done<Party> done) { ask(std::move(done), xl_join_party, id.c_str()); }
    void leave_party(const std::string& id, Done<Nothing> done) { ask(std::move(done), xl_leave_party, id.c_str()); }
    void kick_from_party(const std::string& id, std::uint64_t xuid, Done<Party> done) {
        ask(std::move(done), xl_kick_from_party, id.c_str(), xuid);
    }
    void promote_in_party(const std::string& id, std::uint64_t xuid, Done<Party> done) {
        ask(std::move(done), xl_promote_in_party, id.c_str(), xuid);
    }
    void set_party_session(const std::string& id, const std::optional<PartySession>& session, Done<Party> done) {
        const PartySession s = session.value_or(PartySession{});
        ask(std::move(done), xl_set_party_session, id.c_str(), s.title_id, s.network_version, s.find_game,
            session ? s.session.data() : nullptr);
    }

    // ---- achievements and leaderboards ----

    xl_result unlock(std::uint32_t title_id, std::uint32_t achievement_id, std::uint32_t gamerscore = 0) {
        const Lock lock(mutex_);
        return xl_unlock(client_, title_id, achievement_id, gamerscore);
    }
    std::size_t unlocks_waiting() const {
        const Lock lock(mutex_);
        return xl_unlocks_waiting(client_);
    }
    void achievements(std::uint32_t title_id, Done<Achievements> done) {
        ask(std::move(done), xl_get_achievements, title_id, static_cast<const char*>(nullptr));
    }
    void achievements(std::uint32_t title_id, const std::string& who, Done<Achievements> done) {
        ask(std::move(done), xl_get_achievements, title_id, who.c_str());
    }
    void compare_achievements(std::uint32_t title_id, const std::string& who, Done<Comparison> done) {
        ask(std::move(done), xl_compare_achievements, title_id, who.c_str());
    }

    // `mode` and `stats` may be empty: see xl_submit_score.
    void submit_score(std::uint32_t title_id, const std::string& board, std::int64_t score, const std::string& mode,
                      const std::string& stats, Done<Submitted> done) {
        ask(std::move(done), xl_submit_score, title_id, board.c_str(), score, mode.empty() ? nullptr : mode.c_str(),
            stats.empty() ? nullptr : stats.c_str());
    }
    void leaderboard(std::uint32_t title_id, const std::string& board, const std::string& scope, std::uint32_t limit,
                     std::uint32_t offset, Done<Leaderboard> done) {
        ask(std::move(done), xl_get_leaderboard, title_id, board.c_str(), scope.c_str(), limit, offset);
    }
    void standings(std::uint32_t title_id, const std::string& board, std::span<const std::uint64_t> xuids,
                   Done<Leaderboard> done) {
        ask(std::move(done), xl_get_standings, title_id, board.c_str(), xuids.data(), xuids.size());
    }

    // ---- lobbies ----

    void open_lobby(const LobbyOptions& options, Done<Lobby> done) { ask(std::move(done), xl_open_lobby, &options); }
    void update_lobby(const LobbyOptions& options, Done<Lobby> done) {
        ask(std::move(done), xl_update_lobby, &options);
    }
    void close_lobby(Done<Nothing> done) { ask(std::move(done), xl_close_lobby); }
    void find_lobbies(const LobbyFilter& filter, Done<std::vector<Lobby>> done) {
        ask(std::move(done), xl_find_lobbies, &filter);
    }
    void lobby(const std::string& code, Done<Lobby> done) { ask(std::move(done), xl_get_lobby, code.c_str()); }

    // ---- recent players and messages ----

    void report_met(std::uint32_t title_id, std::span<const std::uint64_t> xuids, Done<Nothing> done) {
        ask(std::move(done), xl_report_met, title_id, xuids.data(), xuids.size());
    }
    void recent_players(Done<std::vector<RecentPlayer>> done) { ask(std::move(done), xl_get_recent_players); }
    void send_message(std::uint64_t to, const std::string& text, Done<Nothing> done) {
        ask(std::move(done), xl_send_message, to, text.c_str());
    }
    void messages(Done<Inbox> done) { ask(std::move(done), xl_get_messages); }
    void read_message(const std::string& id, Done<Nothing> done) { ask(std::move(done), xl_read_message, id.c_str()); }
    void delete_message(const std::string& id, Done<Nothing> done) {
        ask(std::move(done), xl_delete_message, id.c_str());
    }

    // ---- devices and saves ----

    void link_code(Done<LinkCode> done) { ask(std::move(done), xl_get_link_code); }
    void claim_device(const std::string& code, const std::string& label, Done<Nothing> done) {
        ask(std::move(done), xl_claim_device, code.c_str(), label.c_str());
    }
    void devices(Done<std::vector<Device>> done) { ask(std::move(done), xl_get_devices); }
    void revoke_device(std::int64_t key_id, bool even_the_last, Done<Nothing> done) {
        ask(std::move(done), xl_revoke_device, key_id, even_the_last);
    }

    // `data` is ciphertext: see xl_put_save.
    void put_save(std::uint32_t title_id, const std::string& slot, std::span<const std::uint8_t> data,
                  std::span<const std::uint8_t> nonce, std::int64_t if_version, Done<Save> done) {
        ask(std::move(done), xl_put_save, title_id, slot.c_str(), static_cast<const void*>(data.data()), data.size(),
            nonce.data(), nonce.size(), if_version);
    }
    void save(std::uint32_t title_id, const std::string& slot, Done<SaveData> done) {
        ask(std::move(done), xl_get_save, title_id, slot.c_str());
    }
    void saves(Done<Saves> done) { ask(std::move(done), xl_get_saves); }
    void delete_save(std::uint32_t title_id, const std::string& slot, Done<Nothing> done) {
        ask(std::move(done), xl_delete_save, title_id, slot.c_str());
    }

private:
    using Lock = std::lock_guard<std::recursive_mutex>;

    static Client& self(void* user) { return *static_cast<Client*>(user); }

    // Calls `function(client, arguments..., callback, user)`, and `done` exactly once.
    template <class T, class Function, class... Arguments>
    void ask(Done<T> done, Function function, Arguments... arguments) {
        auto waiting = std::make_unique<Done<T>>(std::move(done));
        const xl_callback callback = [](void* user, const xl_response* response) {
            const std::unique_ptr<Done<T>> waited(static_cast<Done<T>*>(user));
            Result<T> result{response->result, response->status, response->code, response->message, {}};
            if (result && !detail::read(response->json, result.value)) {
                result.result = XL_ERR_PROTOCOL;
            }
            if (*waited) {
                (*waited)(result);
            }
        };
        const Lock lock(mutex_);
        // The callback may come, and free it, before the call returns.
        Done<T>* const user = waiting.release();
        const xl_result refused = function(client_, arguments..., callback, static_cast<void*>(user));
        if (refused != XL_OK) {
            xl_response response{};
            response.result = refused;
            response.code = "";
            response.message = "";
            callback(user, &response);
        }
    }

    Transport& transport_;
    OnEvent on_event_;
    mutable std::recursive_mutex mutex_;
    xl_client* client_ = nullptr;
};

} // namespace xenon_live

#endif
