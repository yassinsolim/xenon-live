// The SDK and the transport of examples/common against a real server, whose titles are those of
// examples/titles: test_live <url> <audience>
#include "curl_transport.hpp"

#include <chrono>
#include <cstdio>
#include <cstdlib>

namespace {

using namespace xenon_live;

constexpr std::uint32_t TITLE = 0x58455042;

int checks = 0;

#define REQUIRE(what)                                                                                                  \
    do {                                                                                                               \
        checks++;                                                                                                      \
        if (!(what)) {                                                                                                 \
            std::printf("FAILED line %d: %s\n", __LINE__, #what);                                                      \
            std::exit(1);                                                                                              \
        }                                                                                                              \
    } while (false)

std::filesystem::path new_folder(const std::string& name) {
    const auto now = std::chrono::steady_clock::now().time_since_epoch().count();
    auto folder = std::filesystem::temp_directory_path() / ("xenon-live-test-" + std::to_string(now) + "-" + name);
    std::filesystem::create_directories(folder);
    return folder;
}

struct Player {
    Player(const std::string& url, const std::string& audience, const std::string& name)
        : folder(new_folder(name)), key(folder / "player.pem"), transport(key, folder),
          client({url, audience, key.public_key()}, transport, [this](const xl_event& event) {
              events[event.type]++;
              if (event.type == XL_EVENT_SIGN_IN_FAILED) {
                  std::printf("no sign-in: %s %s\n", xl_result_name(event.result), event.code);
              }
          }) {}

    ~Player() {
        std::error_code ignored;
        std::filesystem::remove_all(folder, ignored);
    }

    void step() {
        transport.pump(client);
        client.poll();
    }

    std::filesystem::path folder;
    example::PlayerKey key;
    example::Transport transport;
    std::array<int, XL_EVENT_LOBBY_LOST + 1> events{};
    Client client;
};

std::vector<Player*> players;

bool until(const std::function<bool()>& reached) {
    const auto end = std::chrono::steady_clock::now() + std::chrono::seconds(20);
    while (!reached()) {
        if (std::chrono::steady_clock::now() > end) {
            return false;
        }
        for (Player* player : players) {
            player->step();
        }
        std::this_thread::sleep_for(std::chrono::milliseconds(2));
    }
    return true;
}

// The answer to one request, waited for.
template <class T, class F>
Result<T> ask(F&& request) {
    std::optional<Result<T>> answer;
    request([&answer](const Result<T>& result) { answer = result; });
    if (!until([&answer] { return answer.has_value(); })) {
        std::puts("no answer in time");
        std::exit(1);
    }
    if (!*answer) {
        std::printf("  (%s %d %s)\n", xl_result_name(answer->result), answer->status, answer->code.c_str());
    }
    return *answer;
}

void everything(const std::string& url, const std::string& audience) {
    Player alice(url, audience, "alice");
    Player bob(url, audience, "bob");
    players = {&alice, &bob};
    Client& a = alice.client;
    Client& b = bob.client;

    // Unlocked before there is a connection.
    REQUIRE(a.unlock(TITLE, 1) == XL_OK);
    a.start();
    b.start();
    REQUIRE(until([&] { return a.connected() && b.connected(); }));
    REQUIRE(until([&] { return alice.events[XL_EVENT_ACHIEVEMENT] == 1 && a.unlocks_waiting() == 0; }));
    std::uint8_t code_key[XL_PUBLIC_KEY_SIZE];
    std::memcpy(code_key, alice.key.public_key().data(), sizeof code_key);
    REQUIRE(a.xuid() == xl_xuid_of_key(code_key));

    ProfileChange change{};
    change.motto = "Schöne Grüße";
    change.avatar_id = 7;
    REQUIRE(ask<ProfileCard>([&](auto done) { a.change_profile(change, done); }));
    const auto card = ask<ProfileCard>([&](auto done) { b.profile(a.friend_code(), done); });
    REQUIRE(card && card.value.profile.gamerscore == 10 && card.value.profile.player.avatar_id == 7);
    REQUIRE(std::string(card.value.profile.motto) == "Schöne Grüße");

    REQUIRE(ask<Nothing>([&](auto done) { a.request_friend(b.friend_code(), done); }));
    REQUIRE(until([&] { return bob.events[XL_EVENT_FRIEND_REQUEST] == 1; }));
    const auto friends = ask<Friends>([&](auto done) { b.accept_friend(a.xuid(), done); });
    REQUIRE(friends && friends.value.friends.size() == 1 && friends.value.friends[0].online);
    REQUIRE(ask<Nothing>([&](auto done) { a.send_message(b.xuid(), "\"Hallo\" \\ 👋", done); }));
    REQUIRE(until([&] { return bob.events[XL_EVENT_MESSAGE] == 1; }));
    const auto inbox = ask<Inbox>([&](auto done) { b.messages(done); });
    REQUIRE(inbox && inbox.value.unread == 1 && std::string(inbox.value.messages[0].text) == "\"Hallo\" \\ 👋");
    REQUIRE(ask<Nothing>([&](auto done) { b.read_message(inbox.value.messages[0].id, done); }));
    REQUIRE(ask<Nothing>([&](auto done) { b.delete_message(inbox.value.messages[0].id, done); }));

    REQUIRE(a.set_presence({TITLE, 3, "in_match", "Harbor, lap 2 of 3", false, nullptr}) == XL_OK);
    REQUIRE(until([&] { return bob.events[XL_EVENT_PRESENCE] >= 1; }));
    const auto playing = ask<Friends>([&](auto done) { b.friends(done); });
    REQUIRE(playing && playing.value.friends[0].playing &&
            std::string(playing.value.friends[0].rich_presence) == "Harbor, lap 2 of 3");

    const auto score = ask<Submitted>([&](auto done) { a.submit_score(TITLE, "lap.harbor", 83214, "", "", done); });
    REQUIRE(score && score.value.updated);
    const auto worse = ask<Submitted>([&](auto done) { a.submit_score(TITLE, "lap.harbor", 90000, "", "", done); });
    REQUIRE(worse && !worse.value.updated && worse.value.score == 83214);
    REQUIRE(ask<Submitted>([&](auto done) { b.submit_score(TITLE, "lap.harbor", 80000, "", R"({"car":7})", done); }));
    const auto board = ask<Leaderboard>([&](auto done) { a.leaderboard(TITLE, "lap.harbor", "friends", 10, 0, done); });
    REQUIRE(board && board.value.my_rank == 2 && board.value.entries.size() == 2);
    REQUIRE(std::string(board.value.entries[0].stats) == R"({"car":7})");
    const std::uint64_t both[] = {a.xuid(), b.xuid()};
    const auto standings = ask<Leaderboard>([&](auto done) { a.standings(TITLE, "lap.harbor", both, done); });
    REQUIRE(standings && standings.value.entries.size() == 2);
    const auto compared = ask<Comparison>([&](auto done) { b.compare_achievements(TITLE, a.friend_code(), done); });
    REQUIRE(compared && compared.value.my_gamerscore == 0 && compared.value.other_gamerscore == 10);

    LobbyOptions options{};
    options.title_id = TITLE;
    options.network_version = 3;
    options.mode = "race";
    options.players = 1;
    options.max_players = 8;
    options.join_token = "token";
    const auto opened = ask<Lobby>([&](auto done) { a.open_lobby(options, done); });
    REQUIRE(opened);
    const auto found = ask<std::vector<Lobby>>([&](auto done) { b.find_lobbies({TITLE, 3, "race", nullptr, true}, done); });
    REQUIRE(found && !found.value.empty());
    options.players = 2;
    REQUIRE(ask<Lobby>([&](auto done) { a.update_lobby(options, done); }));
    const auto by_code = ask<Lobby>([&](auto done) { b.lobby(opened.value.code, done); });
    REQUIRE(by_code && by_code.value.players == 2 && std::string(by_code.value.join_token) == "token");
    REQUIRE(ask<Nothing>([&](auto done) { a.close_lobby(done); }));

    const auto party = ask<Party>([&](auto done) { a.create_party(true, done); });
    REQUIRE(party);
    REQUIRE(ask<Party>([&](auto done) { b.join_party(party.value.id, done); }));
    REQUIRE(until([&] { return alice.events[XL_EVENT_PARTY] >= 1; }));
    Session session{};
    // The server refuses an empty session ID or host address.
    session[0] = 0xae;
    session[8] = 1;
    REQUIRE(ask<Party>([&](auto done) { a.set_party_session(party.value.id, PartySession{TITLE, 3, false, session}, done); }));
    const auto followed = ask<Party>([&](auto done) { b.party(party.value.id, done); });
    REQUIRE(followed && followed.value.session && followed.value.session->session == session);
    REQUIRE(ask<Nothing>([&](auto done) { b.leave_party(party.value.id, done); }));
    const std::uint64_t guest[] = {b.xuid()};
    REQUIRE(ask<Nothing>([&](auto done) { a.invite_to_game(guest, TITLE, 3, session, done); }));
    REQUIRE(until([&] { return bob.events[XL_EVENT_INVITE] == 1; }));

    REQUIRE(ask<Nothing>([&](auto done) { a.report_met(TITLE, guest, done); }));
    const auto met = ask<std::vector<RecentPlayer>>([&](auto done) { a.recent_players(done); });
    REQUIRE(met && met.value.size() == 1 && met.value[0].is_friend && met.value[0].title_name == "Example Racer");

    // As big as a save may be.
    const example::SaveKey save_key = example::save_key(alice.folder / "save.key");
    std::vector<std::uint8_t> save(XL_SAVE_MAX - 16);
    for (std::size_t i = 0; i < save.size(); i++) {
        save[i] = static_cast<std::uint8_t>(i * i >> 7);
    }
    example::SaveNonce nonce;
    const auto sealed = example::encrypt(save_key, nonce, save);
    const auto put = ask<Save>([&](auto done) { a.put_save(TITLE, "slot-1", sealed, nonce, 0, done); });
    REQUIRE(put && put.value.version > 0 && put.value.size == XL_SAVE_MAX);

    // Another device of Alice.
    Player handheld(url, audience, "handheld");
    players.push_back(&handheld);
    const auto link = ask<LinkCode>([&](auto done) { a.link_code(done); });
    REQUIRE(link);
    REQUIRE(ask<Nothing>([&](auto done) { handheld.client.claim_device(link.value.code, "Handheld", done); }));
    REQUIRE(until([&] { return handheld.client.connected(); }));
    REQUIRE(handheld.client.xuid() == a.xuid());
    const auto devices = ask<std::vector<Device>>([&](auto done) { handheld.client.devices(done); });
    REQUIRE(devices && devices.value.size() == 2);

    const auto got = ask<SaveData>([&](auto done) { handheld.client.save(TITLE, "slot-1", done); });
    REQUIRE(got);
    const auto unsealed = example::decrypt(save_key, {got.value.save.nonce, got.value.save.nonce_size}, got.value.data);
    REQUIRE(unsealed && *unsealed == save);
    REQUIRE(ask<Nothing>([&](auto done) { handheld.client.delete_save(TITLE, "slot-1", done); }));

    // Gone and back.
    a.stop();
    REQUIRE(!a.connected());
    a.start();
    REQUIRE(until([&] { return a.connected(); }));
    REQUIRE(alice.events[XL_EVENT_SIGNED_IN] == 2);
    players.clear();
}

} // namespace

int main(int argc, char** argv) {
    if (argc != 3) {
        std::fprintf(stderr, "usage: %s <url> <audience>\n", argv[0]);
        return 2;
    }
    try {
        everything(argv[1], argv[2]);
    } catch (const std::exception& error) {
        std::printf("FAILED: %s\n", error.what());
        return 1;
    }
    std::printf("%d checks passed\n", checks);
    return 0;
}
