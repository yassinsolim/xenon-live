// Signs in, unlocks an achievement and prints what happens until + is pressed.
//
// The transport is that of ../common. What a Switch needs besides: sockets, enough memory for the threads (do
// not run it as an applet), and to reconnect after sleep, which client.poll() does by itself.
#include "curl_transport.hpp"

#include <cstdio>
#include <switch.h>

namespace {

constexpr std::uint32_t TITLE = 0x58455042; // examples/titles/58455042.json
constexpr std::uint32_t NETWORK_VERSION = 1;

void on_event(const xl_event& event) {
    switch (event.type) {
    case XL_EVENT_SIGNED_IN: {
        char gamertag[XL_GAMERTAG_TEXT];
        char code[XL_CODE_TEXT];
        xl_json_text(xl_json_get(event.json, "gamertag"), gamertag, sizeof gamertag);
        xl_json_text(xl_json_get(event.json, "friend_code"), code, sizeof code);
        std::printf("%s, friend code %s\n", gamertag, code);
        break;
    }
    case XL_EVENT_SIGN_IN_FAILED:
        std::printf("no sign-in: %s %s\n", xl_result_name(event.result), event.code);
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
                std::printf("Achievement unlocked: %uG %s\n", static_cast<unsigned>(achievement.gamerscore),
                            achievement.name);
            }
        });
        break;
    default:
        break;
    }
}

void run() {
    const std::filesystem::path folder = "sdmc:/switch/xenon-live-demo";
    std::filesystem::create_directories(folder);
    const example::PlayerKey key(folder / "player.pem");
    example::Transport transport(key, folder);
    xenon_live::Client client({XENON_LIVE_URL, XENON_LIVE_AUDIENCE, key.public_key()}, transport, on_event);
    client.start();
    client.set_presence({TITLE, NETWORK_VERSION, "menus", "On the go", false, nullptr});
    client.unlock(TITLE, 1);

    PadState pad;
    padConfigureInput(1, HidNpadStyleSet_NpadStandard);
    padInitializeDefault(&pad);
    while (appletMainLoop()) {
        padUpdate(&pad);
        if (padGetButtonsDown(&pad) & HidNpadButton_Plus) {
            break;
        }
        transport.pump(client);
        client.poll();
        consoleUpdate(nullptr);
    }
}

} // namespace

int main() {
    consoleInit(nullptr);
    socketInitializeDefault();
    try {
        run();
    } catch (const std::exception& error) {
        std::printf("%s\n", error.what());
        consoleUpdate(nullptr);
        svcSleepThread(5'000'000'000);
    }
    socketExit();
    consoleExit(nullptr);
    return 0;
}
