// xenon-live for a Nintendo Switch port: the client with everything the console needs around it.
//
//     xenon_live::nx::Live live({url, audience, "sdmc:/switch/my-game"}, on_event);
//     live.client().unlock(TITLE, 1);
//     // each frame:
//     live.update();
//
// Every callback runs in update(). HTTP and the WebSocket are libcurl's, on two threads; the player's key and the
// unlocks that wait are files in the folder. example::save_key, encrypt and decrypt of keys.hpp are for cloud saves.
#pragma once

#include "curl_transport.hpp"

#include <chrono>

namespace xenon_live::nx {

// The services of the console, for as long as it lives. A port may have started the sockets itself: then they stay.
class Services {
public:
    Services();
    ~Services();
    Services(const Services&) = delete;
    Services& operator=(const Services&) = delete;

    // Whether the console is on the internet. Not in airplane mode, nor while it still looks for a network.
    bool online() const;

private:
    bool sockets_ = false;
    bool network_ = false;
};

struct Options {
    std::string url;
    std::string audience;
    std::filesystem::path folder; // of the port's own, on the SD card. Made if there is none
};

class Live {
public:
    // Throws std::exception if the folder cannot be used or the URL is none.
    explicit Live(const Options& options, Client::OnEvent on_event = {});

    // Once a frame. Signs in as soon as the console is on the internet; until then, unlocks are kept.
    void update();

    Client& client() { return client_; }

private:
    Services services_;
    example::PlayerKey key_;
    example::Transport transport_;
    Client client_; // goes first
    bool started_ = false;
    std::chrono::steady_clock::time_point next_look_{};
};

} // namespace xenon_live::nx
