// xenon_live_demo <url> <audience> [folder]
//
// Signs in, unlocks an achievement, reports a score, opens a lobby and then prints what happens
// until Enter is pressed. A game does the same from its own loop.
#include "curl_transport.hpp"

#include <chrono>
#include <cinttypes>
#include <cstdio>

namespace {

constexpr std::uint32_t TITLE = 0x58455042; // examples/titles/58455042.json
constexpr std::uint32_t NETWORK_VERSION = 1; // changes whenever two builds could not play together

void on_event(const xl_event& event) {
    switch (event.type) {
    case XL_EVENT_SIGN_IN_FAILED:
        std::printf("no sign-in: %s %s%s\n", xl_result_name(event.result), event.code,
                    event.final ? ", for good" : ", trying again");
        break;
    case XL_EVENT_CONNECTED:
        std::puts("online");
        break;
    case XL_EVENT_DISCONNECTED:
        std::puts("offline");
        break;
    case XL_EVENT_ACHIEVEMENT:
        xenon_live::detail::each(xl_json_get(event.json, "unlocked"), [](xl_json element) {
            xl_achievement achievement;
            if (xl_read_achievement(element, &achievement)) {
                std::printf("Achievement unlocked: %uG %s\n", achievement.gamerscore, achievement.name);
            }
        });
        break;
    case XL_EVENT_FRIEND_REQUEST: {
        xl_player player;
        if (xl_read_player(xl_json_get(event.json, "from"), &player)) {
            std::printf("%s wants to be your friend\n", player.gamertag);
        }
        break;
    }
    case XL_EVENT_MESSAGE: {
        xl_message message;
        if (xl_read_message_view(xl_json_get(event.json, "message"), &message)) {
            std::printf("%s: %s\n", message.from_gamertag, message.text);
        }
        break;
    }
    case XL_EVENT_INVITE: {
        xl_invite invite;
        if (xl_read_invite(xl_json_get(event.json, "invite"), &invite)) {
            std::printf("%s invites you to a %s\n", invite.from_gamertag, invite.to_game ? "game" : "party");
        }
        break;
    }
    default:
        break;
    }
}

int run(const std::string& url, const std::string& audience, const std::filesystem::path& folder) {
    std::filesystem::create_directories(folder);
    const example::PlayerKey key(folder / "player.pem");
    example::Transport transport(key, folder);
    xenon_live::Client client({url, audience, key.public_key()}, transport, on_event);
    client.start();

    client.profile([](const xenon_live::Result<xenon_live::ProfileCard>& card) {
        if (card) {
            const auto& [player, motto, bio, zone, appearance, created_at, gamerscore, is_friend, games] =
                card.value.profile;
            std::printf("%s, friend code %s, %" PRId64 " G\n", player.gamertag, player.friend_code, gamerscore);
        } else {
            std::printf("no profile: %s %s\n", xl_result_name(card.result), card.code.c_str());
        }
    });
    client.set_presence({TITLE, NETWORK_VERSION, "lobby", "Waiting for players", false, nullptr});
    client.unlock(TITLE, 1);
    client.submit_score(TITLE, "lap.harbor", 83'214, "", R"({"car":7})",
                        [](const xenon_live::Result<xenon_live::Submitted>& score) {
                            if (score) {
                                std::printf("best lap %" PRId64 " ms, place %" PRId64 " of %" PRId64 "\n",
                                            score.value.score, score.value.rank, score.value.total);
                            }
                        });

    xenon_live::LobbyOptions lobby{};
    lobby.title_id = TITLE;
    lobby.network_version = NETWORK_VERSION;
    lobby.mode = "race";
    lobby.map = "harbor";
    lobby.players = 1;
    lobby.max_players = 8;
    lobby.join_token = "whatever the network layer of the port joins with";
    client.open_lobby(lobby, [](const xenon_live::Result<xenon_live::Lobby>& opened) {
        if (opened) {
            std::printf("lobby open, code %s\n", opened.value.code);
        }
    });

    std::atomic<bool> enter = false;
    std::thread keyboard([&enter] {
        std::getchar();
        enter = true;
    });
    while (!enter) { // the game's loop
        transport.pump(client);
        client.poll();
        std::this_thread::sleep_for(std::chrono::milliseconds(16));
    }
    keyboard.join();
    return 0;
}

} // namespace

int main(int argc, char** argv) {
    if (argc < 3) {
        std::fprintf(stderr, "usage: %s <url> <audience> [folder]\n", argv[0]);
        return 2;
    }
    try {
        return run(argv[1], argv[2], argc > 3 ? argv[3] : "xenon-live");
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
