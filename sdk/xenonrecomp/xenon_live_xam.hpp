// xenon_live_xam.hpp - the social part of Xbox 360's XAM on top of xenon_live::Client.
//
// For ports made with XenonRecomp: a hook takes its arguments from the PPC
// registers and gives them to the function of the same name:
//
//     PPC_FUNC(__imp__XamUserGetName) {
//         ctx.r3.u64 = bridge->XamUserGetName(ctx.r3.u32, ctx.r4.u32, ctx.r5.u32);
//     }
//
// xenon_live_xam_hooks.inl.example next to this file has all of them. Pointers
// are guest addresses, everything in guest memory is big-endian, and the answers
// are Win32 errors as the console gives them.
//
// With an XOVERLAPPED a call returns ERROR_IO_PENDING and completes from the
// thread that brought the server's answer. Without one it waits, at most ten
// seconds. Written from the public documentation of the XDK's structures; there
// is no code or data of a game or of the console in here.
#ifndef XENON_LIVE_XAM_HPP
#define XENON_LIVE_XAM_HPP

#include "xenon_live.hpp"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdio>
#include <map>
#include <thread>
#include <type_traits>

namespace xenon_live {

struct XamConfig {
    std::uint8_t* base = nullptr; // where guest address 0 is
    std::uint32_t title_id = 0;
    std::uint32_t network_version = 1; // ports that can play together share one
    std::uint32_t user_index = 0;      // the controller that is signed in

    // Who plays until the first sign-in: what the port kept from the last session. 0: nobody.
    std::uint64_t last_xuid = 0;
    std::string last_gamertag;

    // ---- the port's kernel ----

    // Sets or resets the event a guest handle stands for.
    std::function<void(std::uint32_t handle, bool signaled)> set_event;
    // The guest thread that calls; handed to queue_apc.
    std::function<std::uint32_t()> current_thread;
    // Queues `routine(error, length, overlapped)` to a guest thread.
    std::function<void(std::uint32_t thread, std::uint32_t routine, std::uint32_t error, std::uint32_t length,
                       std::uint32_t overlapped)>
        queue_apc;
    // What a call without XOVERLAPPED does while it waits. If empty: Client::poll and a short sleep.
    std::function<void()> pump;
    std::chrono::milliseconds patience{10000};
    // Enumerators get the handles from here on: a range the port's kernel does not use.
    std::uint32_t first_handle = 0xF5000000;

    // ---- what the game's own files say ----

    // The gamerscore of an achievement; matters only if the server has no manifest of the title.
    std::function<std::uint32_t(std::uint32_t achievement_id)> gamerscore_of;
    // The leaderboard of a stats view. If empty: "view." and its 8 hex digits.
    std::function<std::string(std::uint32_t view_id)> board_of;
    // "best_high", "best_low", "replace", "increment". If empty: the leaderboard's own.
    std::function<std::string(std::uint32_t view_id)> mode_of;
    // The property that ranks a view. If empty, or 0: the first one written that is a whole number.
    std::function<std::uint32_t(std::uint32_t view_id)> rating_of;
    // The column a property is written to. If empty: the low 16 bits of the property's id.
    std::function<std::uint16_t(std::uint32_t view_id, std::uint32_t property_id)> column_of;
    // The lobby mode that a matchmaking query looks for. If empty: any.
    std::function<std::string(std::uint32_t procedure)> mode_of_query;
    // The XSESSION_INFO that XInviteSend invites to; none when the player is in no session.
    std::function<std::optional<Session>()> current_session;

    // ---- what the port draws ----

    // Any of these may be empty: then the call fails, as if the guide could not be opened.
    std::function<void()> show_friends;
    std::function<void(std::uint64_t xuid)> show_gamer_card;
    std::function<void(std::uint32_t title_id)> show_achievements;
    std::function<void()> show_party;
    std::function<void()> show_players;
};

// Has to be destroyed before its client. No guest thread may be inside a call then.
class XamBridge {
public:
    static constexpr std::uint32_t SUCCESS = 0;
    static constexpr std::uint32_t INVALID_HANDLE = 6;
    static constexpr std::uint32_t NO_MORE_FILES = 18;
    static constexpr std::uint32_t INVALID_PARAMETER = 87;
    static constexpr std::uint32_t INSUFFICIENT_BUFFER = 122;
    static constexpr std::uint32_t IO_PENDING = 997;
    static constexpr std::uint32_t NO_SUCH_USER = 1317;
    static constexpr std::uint32_t FUNCTION_FAILED = 1627;
    static constexpr std::uint32_t E_INVALID_ARGUMENT = 0x80070057;
    static constexpr std::uint32_t E_NO_USER = 0x80070525;

    static constexpr std::uint32_t ACHIEVEMENT_SIZE = 500; // XACHIEVEMENT_DETAILS and its three texts

    XamBridge(Client& client, XamConfig config) : client_(client), config_(std::move(config)) {}

    ~XamBridge() {
        // After this no answer touches the guest's memory or the bridge.
        const std::lock_guard lock(gate_->mutex);
        gate_->open = false;
    }

    XamBridge(const XamBridge&) = delete;
    XamBridge& operator=(const XamBridge&) = delete;

    // ---- the player ----

    std::uint32_t XamUserGetXUID(std::uint32_t user, std::uint32_t /*types*/, std::uint32_t xuid) {
        if (user > 3 || xuid == 0) {
            return E_INVALID_ARGUMENT;
        }
        const std::uint64_t mine = my_xuid();
        if (user != config_.user_index || mine == 0) {
            return E_NO_USER;
        }
        store64(xuid, mine);
        return SUCCESS;
    }

    std::uint32_t XamUserGetName(std::uint32_t user, std::uint32_t buffer, std::uint32_t size) {
        if (user > 3 || buffer == 0 || size == 0) {
            return E_INVALID_ARGUMENT;
        }
        if (user != config_.user_index || my_xuid() == 0) {
            return NO_SUCH_USER;
        }
        const std::string name = client_.xuid() != 0 ? client_.gamertag() : config_.last_gamertag;
        const std::size_t length = std::min<std::size_t>(name.size(), size - 1);
        std::memcpy(at(buffer), name.data(), length);
        *at(buffer + static_cast<std::uint32_t>(length)) = 0;
        return SUCCESS;
    }

    // ---- achievements ----

    // Never waits for the server: the client keeps the unlocks until it has them.
    std::uint32_t XUserWriteAchievements(std::uint32_t count, std::uint32_t achievements, std::uint32_t overlapped) {
        if (count == 0 || achievements == 0) {
            return INVALID_PARAMETER;
        }
        const auto call = begin(overlapped);
        std::uint32_t error = SUCCESS;
        for (std::uint32_t i = 0; i < count; i++) {
            const std::uint32_t id = load32(achievements + i * 8 + 4);
            if (load32(achievements + i * 8) != config_.user_index) {
                error = NO_SUCH_USER;
            } else if (client_.unlock(config_.title_id, id, config_.gamerscore_of ? config_.gamerscore_of(id) : 0) !=
                       XL_OK) {
                error = FUNCTION_FAILED;
            }
        }
        complete(call, error, 0);
        return wait(call);
    }

    std::uint32_t XUserCreateAchievementEnumerator(std::uint32_t title_id, std::uint32_t user, std::uint64_t xuid,
                                                   std::uint32_t /*flags*/, std::uint32_t start, std::uint32_t count,
                                                   std::uint32_t buffer_size, std::uint32_t handle) {
        if (user > 3 || count == 0 || count > 1000 || buffer_size == 0 || handle == 0) {
            return INVALID_PARAMETER;
        }
        if (user != config_.user_index) {
            return NO_SUCH_USER;
        }
        auto enumerator = std::make_shared<Enumerator>();
        enumerator->title_id = title_id != 0 ? title_id : config_.title_id;
        enumerator->xuid = xuid;
        enumerator->next = start;
        enumerator->count = count;
        const std::lock_guard lock(handles_mutex_);
        const std::uint32_t given = config_.first_handle + next_handle_++ * 4;
        handles_.emplace(given, std::move(enumerator));
        store32(buffer_size, count * ACHIEVEMENT_SIZE);
        store32(handle, given);
        return SUCCESS;
    }

    // Whether XamEnumerate and CloseHandle for `handle` are the bridge's business.
    bool owns(std::uint32_t handle) const {
        const std::lock_guard lock(handles_mutex_);
        return handles_.contains(handle);
    }

    bool CloseHandle(std::uint32_t handle) {
        const std::lock_guard lock(handles_mutex_);
        return handles_.erase(handle) != 0;
    }

    std::uint32_t XamEnumerate(std::uint32_t handle, std::uint32_t /*flags*/, std::uint32_t buffer, std::uint32_t size,
                               std::uint32_t returned, std::uint32_t overlapped) {
        std::shared_ptr<Enumerator> enumerator;
        {
            const std::lock_guard lock(handles_mutex_);
            const auto found = handles_.find(handle);
            if (found == handles_.end()) {
                return INVALID_HANDLE;
            }
            enumerator = found->second;
        }
        if (buffer == 0 || size / ACHIEVEMENT_SIZE < enumerator->count) {
            return INSUFFICIENT_BUFFER;
        }
        const auto call = begin(overlapped);
        const auto give = [this, enumerator, call, buffer, returned] {
            const std::uint32_t written = write_achievements(*enumerator, buffer);
            if (returned != 0) {
                store32(returned, written);
            }
            complete(call, written == 0 ? NO_MORE_FILES : SUCCESS, written);
        };
        if (enumerator->loaded) {
            answered(call, give);
            return wait(call);
        }
        auto done = [this, enumerator, call, give](const Result<Achievements>& result) {
            answered(call, [&] {
                if (!result) {
                    complete(call, FUNCTION_FAILED, 0);
                    return;
                }
                enumerator->achievements = result.value.achievements;
                enumerator->loaded = true;
                give();
            });
        };
        if (enumerator->xuid == 0 || enumerator->xuid == my_xuid()) {
            client_.achievements(enumerator->title_id, std::move(done));
        } else {
            client_.achievements(enumerator->title_id, xuid_text(enumerator->xuid), std::move(done));
        }
        return wait(call);
    }

    // ---- stats ----

    std::uint32_t XUserReadStats(std::uint32_t title_id, std::uint32_t xuid_count, std::uint32_t xuids,
                                 std::uint32_t spec_count, std::uint32_t specs, std::uint32_t buffer_size,
                                 std::uint32_t buffer, std::uint32_t overlapped) {
        if (xuid_count == 0 || xuid_count > 101 || xuids == 0 || spec_count == 0 || spec_count > 8 || specs == 0 ||
            buffer_size == 0) {
            return INVALID_PARAMETER;
        }
        auto reading = std::make_shared<Reading>();
        std::uint32_t needed = 8;
        for (std::uint32_t i = 0; i < spec_count; i++) {
            const std::uint32_t spec = specs + i * STATS_SPEC_SIZE;
            View view;
            view.id = load32(spec);
            const std::uint32_t columns = load32(spec + 4);
            if (columns > 64) {
                return INVALID_PARAMETER;
            }
            for (std::uint32_t column = 0; column < columns; column++) {
                view.columns.push_back(load16(spec + 8 + column * 2));
            }
            needed += VIEW_SIZE + xuid_count * (ROW_SIZE + columns * COLUMN_SIZE);
            reading->views.push_back(std::move(view));
        }
        if (buffer == 0 || load32(buffer_size) < needed) {
            store32(buffer_size, needed);
            return INSUFFICIENT_BUFFER;
        }
        for (std::uint32_t i = 0; i < xuid_count; i++) {
            reading->xuids.push_back(load64(xuids + i * 8));
        }
        const std::size_t batches = (reading->xuids.size() + XL_BATCH_MAX - 1) / XL_BATCH_MAX;
        const auto call = begin(overlapped);
        reading->missing = batches * spec_count;
        for (std::size_t v = 0; v < spec_count; v++) {
            const std::string board = board_of(reading->views[v].id);
            for (std::size_t b = 0; b < batches; b++) {
                const std::size_t first = b * XL_BATCH_MAX;
                const std::size_t count = std::min<std::size_t>(XL_BATCH_MAX, reading->xuids.size() - first);
                client_.standings(title_id != 0 ? title_id : config_.title_id, board,
                                  std::span(reading->xuids).subspan(first, count),
                                  [this, reading, call, v, buffer](const Result<Leaderboard>& result) {
                                      answered(call, [&] { take_standings(*reading, call, v, buffer, result); });
                                  });
            }
        }
        return wait(call);
    }

    // Only what the player did: the ports of the others in the session write theirs.
    std::uint32_t XSessionWriteStats(std::uint32_t /*session*/, std::uint64_t xuid, std::uint32_t view_count,
                                     std::uint32_t views, std::uint32_t overlapped) {
        if (view_count == 0 || view_count > 5 || views == 0) {
            return INVALID_PARAMETER;
        }
        struct Score {
            std::string board, mode, stats;
            std::int64_t rating = 0;
        };
        std::vector<Score> scores;
        for (std::uint32_t i = 0; i < view_count && xuid == my_xuid(); i++) {
            const std::uint32_t view = views + i * 12;
            const std::uint32_t id = load32(view);
            const std::uint32_t count = load32(view + 4);
            const std::uint32_t properties = load32(view + 8);
            if (count > 64 || (count != 0 && properties == 0)) {
                return INVALID_PARAMETER;
            }
            const std::uint32_t rating = config_.rating_of ? config_.rating_of(id) : 0;
            bool rated = false;
            Score score;
            score.stats = "{";
            for (std::uint32_t p = 0; p < count; p++) {
                const std::uint32_t property = load32(properties + p * PROPERTY_SIZE);
                const std::uint32_t data = properties + p * PROPERTY_SIZE + 8;
                const std::uint8_t type = *at(data);
                if (!is_number(type)) {
                    continue;
                }
                const std::int64_t value = load_value(type, data + 8);
                if (rating != 0 ? property == rating : !rated && (type == INT32 || type == INT64)) {
                    score.rating = value;
                    rated = true;
                }
                const auto column = config_.column_of ? config_.column_of(id, property)
                                                      : static_cast<std::uint16_t>(property & 0xffff);
                score.stats += (score.stats.size() > 1 ? "," : "") + column_key(column, type) + ":" +
                               std::to_string(value);
            }
            score.stats += "}";
            if (!rated) {
                return INVALID_PARAMETER;
            }
            if (score.stats.size() > 512) {
                score.stats.clear(); // the server takes no more: the rating still counts
            }
            score.board = board_of(id);
            score.mode = config_.mode_of ? config_.mode_of(id) : std::string();
            scores.push_back(std::move(score));
        }
        const auto call = begin(overlapped);
        if (scores.empty()) {
            complete(call, SUCCESS, 0);
            return wait(call);
        }
        const auto left = std::make_shared<Several>(Several{scores.size(), true});
        for (const Score& score : scores) {
            client_.submit_score(config_.title_id, score.board, score.rating, score.mode, score.stats,
                                 [this, call, left](const Result<Submitted>& result) {
                                     answered(call, [&] { one_of(*left, call, static_cast<bool>(result)); });
                                 });
        }
        return wait(call);
    }

    // ---- sessions and invitations ----

    // The last three arguments are on the guest's stack: see stack_argument.
    std::uint32_t XSessionSearchEx(std::uint32_t procedure, std::uint32_t user, std::uint32_t results,
                                   std::uint32_t users, std::uint32_t /*property_count*/,
                                   std::uint32_t /*context_count*/, std::uint32_t /*properties*/,
                                   std::uint32_t /*contexts*/, std::uint32_t buffer_size, std::uint32_t buffer,
                                   std::uint32_t overlapped) {
        if (user > 3 || results == 0 || results > 50 || buffer_size == 0) {
            return INVALID_PARAMETER;
        }
        if (user != config_.user_index) {
            return NO_SUCH_USER;
        }
        const std::uint32_t needed = 8 + results * SEARCHRESULT_SIZE;
        if (buffer == 0 || load32(buffer_size) < needed) {
            store32(buffer_size, needed);
            return INSUFFICIENT_BUFFER;
        }
        const std::string mode = config_.mode_of_query ? config_.mode_of_query(procedure) : std::string();
        LobbyFilter filter{};
        filter.title_id = config_.title_id;
        filter.network_version = config_.network_version;
        filter.mode = mode.empty() ? nullptr : mode.c_str();
        filter.joinable = true;
        const auto call = begin(overlapped);
        client_.find_lobbies(filter, [this, call, results, users, buffer](const Result<std::vector<Lobby>>& found) {
            answered(call, [&] {
                std::uint32_t count = 0;
                for (const Lobby& lobby : found.value) {
                    if (count == results || !lobby.has_session || lobby.host == my_xuid() ||
                        lobby.players > lobby.max_players || lobby.max_players - lobby.players < users) {
                        continue;
                    }
                    const std::uint32_t result = buffer + 8 + count++ * SEARCHRESULT_SIZE;
                    std::memset(at(result), 0, SEARCHRESULT_SIZE);
                    std::memcpy(at(result), lobby.session, sizeof lobby.session);
                    store32(result + 60, lobby.max_players - lobby.players);
                    store32(result + 68, lobby.players);
                }
                store32(buffer, count);
                store32(buffer + 4, buffer + 8);
                complete(call, found ? SUCCESS : FUNCTION_FAILED, 0);
            });
        });
        return wait(call);
    }

    std::uint32_t XInviteSend(std::uint32_t user, std::uint32_t count, std::uint32_t xuids, std::uint32_t /*text*/,
                              std::uint32_t overlapped) {
        if (user > 3 || count == 0 || count > 100 || xuids == 0) {
            return INVALID_PARAMETER;
        }
        if (user != config_.user_index) {
            return NO_SUCH_USER;
        }
        const std::optional<Session> session = config_.current_session ? config_.current_session() : std::nullopt;
        if (!session) {
            return FUNCTION_FAILED;
        }
        std::vector<std::uint64_t> to;
        for (std::uint32_t i = 0; i < count; i++) {
            to.push_back(load64(xuids + i * 8));
        }
        const auto call = begin(overlapped);
        const auto left = std::make_shared<Several>(Several{(to.size() + XL_BATCH_MAX - 1) / XL_BATCH_MAX, true});
        for (std::size_t first = 0; first < to.size(); first += XL_BATCH_MAX) {
            const auto part = std::span(to).subspan(first, std::min<std::size_t>(XL_BATCH_MAX, to.size() - first));
            client_.invite_to_game(part, config_.title_id, config_.network_version, *session,
                                   [this, call, left](const Result<Nothing>& result) {
                                       answered(call, [&] { one_of(*left, call, static_cast<bool>(result)); });
                                   });
        }
        return wait(call);
    }

    // ---- the guide ----

    std::uint32_t XamShowFriendsUI(std::uint32_t user) { return show(user, config_.show_friends); }
    std::uint32_t XamShowGamerCardUI(std::uint32_t user, std::uint64_t xuid) {
        return show(user, config_.show_gamer_card, xuid);
    }
    std::uint32_t XamShowAchievementsUI(std::uint32_t user, std::uint32_t title_id) {
        return show(user, config_.show_achievements, title_id != 0 ? title_id : config_.title_id);
    }
    std::uint32_t XamShowPartyUI(std::uint32_t user) { return show(user, config_.show_party); }
    std::uint32_t XamShowPlayersUI(std::uint32_t user) { return show(user, config_.show_players); }

    // The argument with this index, from 8 on, of a function that was called with this r1.
    std::uint32_t stack_argument(std::uint32_t r1, std::uint32_t index) const {
        return load32(r1 + 0x54 + (index - 8) * 8);
    }

private:
    static constexpr std::uint32_t STATS_SPEC_SIZE = 136;
    static constexpr std::uint32_t VIEW_SIZE = 16;
    static constexpr std::uint32_t ROW_SIZE = 48;
    static constexpr std::uint32_t COLUMN_SIZE = 24;
    static constexpr std::uint32_t PROPERTY_SIZE = 24;
    static constexpr std::uint32_t SEARCHRESULT_SIZE = 92;
    static constexpr std::uint32_t DETAILS_SIZE = 36;

    // XUSER_DATA_TYPE
    static constexpr std::uint8_t INT32 = 1;
    static constexpr std::uint8_t INT64 = 2;
    static constexpr std::uint8_t DOUBLE = 3;
    static constexpr std::uint8_t FLOAT = 5;
    static constexpr std::uint8_t DATETIME = 7;
    static constexpr std::uint8_t NO_DATA = 0xff;

    // Held by every answer: an answer that comes after the bridge finds it closed.
    struct Gate {
        std::recursive_mutex mutex;
        bool open = true;
    };

    struct Call {
        std::uint32_t overlapped = 0;
        std::uint32_t thread = 0;
        std::shared_ptr<Gate> gate;
        // The rest under the gate's mutex.
        bool done = false;
        bool abandoned = false;
        std::uint32_t error = 0;
    };

    struct Enumerator {
        std::uint32_t title_id = 0;
        std::uint64_t xuid = 0;
        std::size_t next = 0;
        std::uint32_t count = 0;
        std::atomic<bool> loaded = false;
        std::vector<Achievement> achievements;
    };

    struct View {
        std::uint32_t id = 0;
        std::uint32_t total = 0;
        std::vector<std::uint16_t> columns;
        std::map<std::uint64_t, xl_score> rows;
    };

    struct Reading {
        std::vector<std::uint64_t> xuids;
        std::vector<View> views;
        std::size_t missing = 0;
        bool failed = false;
    };

    struct Several {
        std::size_t left;
        bool good;
    };

    // ---- guest memory ----

    std::uint8_t* at(std::uint32_t address) const { return config_.base + address; }

    std::uint64_t load(std::uint32_t address, int size) const {
        std::uint64_t value = 0;
        for (int i = 0; i < size; i++) {
            value = value << 8 | at(address)[i];
        }
        return value;
    }
    std::uint16_t load16(std::uint32_t address) const { return static_cast<std::uint16_t>(load(address, 2)); }
    std::uint32_t load32(std::uint32_t address) const { return static_cast<std::uint32_t>(load(address, 4)); }
    std::uint64_t load64(std::uint32_t address) const { return load(address, 8); }

    void store(std::uint32_t address, std::uint64_t value, int size) const {
        for (int i = size - 1; i >= 0; i--) {
            at(address)[i] = static_cast<std::uint8_t>(value);
            value >>= 8;
        }
    }
    void store16(std::uint32_t address, std::uint16_t value) const { store(address, value, 2); }
    void store32(std::uint32_t address, std::uint32_t value) const { store(address, value, 4); }
    void store64(std::uint32_t address, std::uint64_t value) const { store(address, value, 8); }

    // ---- calls ----

    std::shared_ptr<Call> begin(std::uint32_t overlapped) {
        auto call = std::make_shared<Call>();
        call->overlapped = overlapped;
        call->gate = gate_;
        if (overlapped != 0) {
            call->thread = config_.current_thread ? config_.current_thread() : 0;
            store32(overlapped, IO_PENDING);
            store32(overlapped + 4, 0);
            store32(overlapped + 24, 0);
            const std::uint32_t event = load32(overlapped + 12);
            if (event != 0 && config_.set_event) {
                config_.set_event(event, false);
            }
        }
        return call;
    }

    // Runs `write` unless the bridge is gone or the game does not wait any more: the memory may be another's then.
    template <class F>
    static void answered(const std::shared_ptr<Call>& call, F&& write) {
        const std::shared_ptr<Gate> gate = call->gate;
        const std::lock_guard lock(gate->mutex);
        if (gate->open && !call->abandoned) {
            write();
        }
    }

    void complete(const std::shared_ptr<Call>& call, std::uint32_t error, std::uint32_t length) {
        const std::lock_guard lock(gate_->mutex);
        call->error = error;
        call->done = true;
        const std::uint32_t overlapped = call->overlapped;
        if (overlapped == 0) {
            return;
        }
        const std::uint32_t event = load32(overlapped + 12);
        const std::uint32_t routine = load32(overlapped + 16);
        store32(overlapped + 4, length);
        store32(overlapped + 24, error == SUCCESS ? 0 : 0x80070000 | error);
        // The game polls the first field, and may reuse everything once it is not ERROR_IO_PENDING.
        std::uint8_t bytes[4] = {static_cast<std::uint8_t>(error >> 24), static_cast<std::uint8_t>(error >> 16),
                                 static_cast<std::uint8_t>(error >> 8), static_cast<std::uint8_t>(error)};
        std::uint32_t result;
        std::memcpy(&result, bytes, sizeof result);
        std::atomic_thread_fence(std::memory_order_release);
        *reinterpret_cast<volatile std::uint32_t*>(at(overlapped)) = result;
        if (event != 0 && config_.set_event) {
            config_.set_event(event, true);
        }
        if (routine != 0 && config_.queue_apc) {
            config_.queue_apc(call->thread, routine, error, length, overlapped);
        }
    }

    std::uint32_t wait(const std::shared_ptr<Call>& call) {
        if (call->overlapped != 0) {
            return IO_PENDING;
        }
        const auto deadline = std::chrono::steady_clock::now() + config_.patience;
        for (;;) {
            {
                const std::lock_guard lock(gate_->mutex);
                if (call->done) {
                    return call->error;
                }
                if (std::chrono::steady_clock::now() >= deadline) {
                    call->abandoned = true;
                    return FUNCTION_FAILED;
                }
            }
            if (config_.pump) {
                config_.pump();
            } else {
                client_.poll();
                std::this_thread::sleep_for(std::chrono::milliseconds(2));
            }
        }
    }

    void one_of(Several& several, const std::shared_ptr<Call>& call, bool good) {
        several.good = several.good && good;
        if (--several.left == 0) {
            complete(call, several.good ? SUCCESS : FUNCTION_FAILED, 0);
        }
    }

    template <class... Arguments>
    std::uint32_t show(std::uint32_t user, const std::function<void(Arguments...)>& hook,
                       std::type_identity_t<Arguments>... arguments) const {
        if (user != config_.user_index) {
            return NO_SUCH_USER;
        }
        if (!hook) {
            return FUNCTION_FAILED;
        }
        hook(arguments...);
        return SUCCESS;
    }

    std::uint64_t my_xuid() const {
        const std::uint64_t xuid = client_.xuid();
        return xuid != 0 ? xuid : config_.last_xuid;
    }

    // ---- achievements ----

    // As UTF-16, cut to `capacity` with the terminating zero.
    void store_text(std::uint32_t address, const char* text, std::uint32_t capacity) const {
        std::uint32_t used = 0;
        for (const auto* from = reinterpret_cast<const unsigned char*>(text); *from != 0;) {
            const int more = *from >= 0xf0 ? 3 : *from >= 0xe0 ? 2 : *from >= 0xc0 ? 1 : 0;
            std::uint32_t c = more == 0 ? *from : *from & (0x3fu >> more);
            from++;
            for (int i = 0; i < more && (*from & 0xc0) == 0x80; i++) {
                c = c << 6 | (*from++ & 0x3fu);
            }
            const std::uint32_t units = c > 0xffff ? 2 : 1;
            if (used + units >= capacity) {
                break;
            }
            if (units == 2) {
                store16(address + used * 2, static_cast<std::uint16_t>(0xd800 + ((c - 0x10000) >> 10 & 0x3ff)));
                store16(address + used * 2 + 2, static_cast<std::uint16_t>(0xdc00 + ((c - 0x10000) & 0x3ff)));
            } else {
                store16(address + used * 2, static_cast<std::uint16_t>(c));
            }
            used += units;
        }
        store16(address + used * 2, 0);
    }

    // The details first, as an array, and behind them the texts they point to.
    std::uint32_t write_achievements(Enumerator& enumerator, std::uint32_t buffer) const {
        const auto& all = enumerator.achievements;
        const std::size_t left = all.size() - std::min(all.size(), enumerator.next);
        const auto count = static_cast<std::uint32_t>(std::min<std::size_t>(left, enumerator.count));
        std::uint32_t texts = buffer + count * DETAILS_SIZE;
        for (std::uint32_t i = 0; i < count; i++) {
            const Achievement& achievement = all[enumerator.next++];
            const std::uint32_t details = buffer + i * DETAILS_SIZE;
            const bool unlocked = achievement.unlocked_at != 0;
            const std::uint64_t filetime =
                unlocked ? (static_cast<std::uint64_t>(achievement.unlocked_at) + 11644473600u) * 10000000u : 0;
            store32(details, achievement.id);
            store32(details + 4, texts);
            store_text(texts, achievement.name, 32);
            store32(details + 8, texts + 64);
            store_text(texts + 64, achievement.description, 100);
            store32(details + 12, texts + 264);
            store_text(texts + 264, achievement.description, 100);
            store32(details + 16, achievement.id);
            store32(details + 20, achievement.gamerscore);
            store32(details + 24, static_cast<std::uint32_t>(filetime));
            store32(details + 28, static_cast<std::uint32_t>(filetime >> 32));
            store32(details + 32, unlocked ? 0x30000 : 0); // achieved, and online
            texts += ACHIEVEMENT_SIZE - DETAILS_SIZE;
        }
        return count;
    }

    // ---- stats ----

    std::string board_of(std::uint32_t view_id) const {
        if (config_.board_of) {
            return config_.board_of(view_id);
        }
        char name[14];
        std::snprintf(name, sizeof name, "view.%08x", static_cast<unsigned>(view_id));
        return name;
    }

    static bool is_number(std::uint8_t type) {
        return type == INT32 || type == INT64 || type == DOUBLE || type == FLOAT || type == DATETIME;
    }

    // Floating-point values travel as their bits: exact, and whole numbers in JSON like the others.
    static std::string column_key(std::uint16_t column, std::uint8_t type) {
        return "\"" + std::to_string(column) + "." + std::to_string(type) + "\"";
    }

    std::int64_t load_value(std::uint8_t type, std::uint32_t address) const {
        return type == INT32 || type == FLOAT ? static_cast<std::int32_t>(load32(address))
                                              : static_cast<std::int64_t>(load64(address));
    }

    void take_standings(Reading& reading, const std::shared_ptr<Call>& call, std::size_t view, std::uint32_t buffer,
                        const Result<Leaderboard>& result) {
        // Nobody has written to a leaderboard the server does not know yet.
        if (!result && result.status != 404) {
            reading.failed = true;
        }
        reading.views[view].total = static_cast<std::uint32_t>(
            std::max<std::int64_t>(reading.views[view].total, result.value.total));
        for (const xl_score& score : result.value.entries) {
            reading.views[view].rows.insert_or_assign(score.xuid, score);
        }
        if (--reading.missing != 0) {
            return;
        }
        if (reading.failed) {
            complete(call, FUNCTION_FAILED, 0);
            return;
        }
        write_stats(reading, buffer);
        complete(call, SUCCESS, 0);
    }

    // The header, the views, all rows, all columns.
    void write_stats(const Reading& reading, std::uint32_t buffer) const {
        const auto views = static_cast<std::uint32_t>(reading.views.size());
        const auto players = static_cast<std::uint32_t>(reading.xuids.size());
        std::uint32_t row = buffer + 8 + views * VIEW_SIZE;
        std::uint32_t column = row + views * players * ROW_SIZE;
        store32(buffer, views);
        store32(buffer + 4, buffer + 8);
        for (std::uint32_t v = 0; v < views; v++) {
            const View& view = reading.views[v];
            const std::uint32_t head = buffer + 8 + v * VIEW_SIZE;
            store32(head, view.id);
            store32(head + 4, view.total);
            store32(head + 8, players);
            store32(head + 12, row);
            for (const std::uint64_t xuid : reading.xuids) {
                const auto found = view.rows.find(xuid);
                const xl_score* score = found == view.rows.end() ? nullptr : &found->second;
                std::memset(at(row), 0, ROW_SIZE);
                store64(row, xuid);
                if (score != nullptr) { // otherwise rank 0: has no row
                    store32(row + 8, static_cast<std::uint32_t>(score->rank));
                    store64(row + 16, static_cast<std::uint64_t>(score->score));
                    static_assert(sizeof score->gamertag == 16);
                    std::memcpy(at(row + 24), score->gamertag, sizeof score->gamertag);
                }
                store32(row + 40, static_cast<std::uint32_t>(view.columns.size()));
                store32(row + 44, view.columns.empty() ? 0 : column);
                for (const std::uint16_t id : view.columns) {
                    std::memset(at(column), 0, COLUMN_SIZE);
                    store16(column, id);
                    write_column(column + 8, id, score);
                    column += COLUMN_SIZE;
                }
                row += ROW_SIZE;
            }
        }
    }

    void write_column(std::uint32_t data, std::uint16_t id, const xl_score* score) const {
        *at(data) = NO_DATA;
        if (score == nullptr) {
            return;
        }
        const xl_json stats = xl_json_check(score->stats, std::strlen(score->stats));
        for (const std::uint8_t type : {INT32, INT64, DOUBLE, FLOAT, DATETIME}) {
            const std::string key = column_key(id, type);
            const xl_json value = xl_json_get(stats, key.substr(1, key.size() - 2).c_str());
            if (value.data != nullptr) {
                const auto bits = static_cast<std::uint64_t>(xl_json_int(value, 0));
                *at(data) = type;
                if (type == INT32 || type == FLOAT) {
                    store32(data + 8, static_cast<std::uint32_t>(bits));
                } else {
                    store64(data + 8, bits);
                }
                return;
            }
        }
    }

    Client& client_;
    const XamConfig config_;
    const std::shared_ptr<Gate> gate_ = std::make_shared<Gate>();
    mutable std::mutex handles_mutex_;
    std::map<std::uint32_t, std::shared_ptr<Enumerator>> handles_;
    std::uint32_t next_handle_ = 0;
};

} // namespace xenon_live

#endif
