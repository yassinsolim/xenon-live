#include "xenon_live_nx.hpp"

#include <switch.h>

namespace xenon_live::nx {

namespace {

std::filesystem::path made(const std::filesystem::path& folder) {
    std::filesystem::create_directories(folder);
    return folder;
}

} // namespace

Services::Services() {
    sockets_ = R_SUCCEEDED(socketInitializeDefault()); // fails if the port did it before
    network_ = R_SUCCEEDED(nifmInitialize(NifmServiceType_User));
}

Services::~Services() {
    if (network_) {
        nifmExit();
    }
    if (sockets_) {
        socketExit();
    }
}

bool Services::online() const {
    if (!network_) { // nobody to ask: trying tells
        return true;
    }
    NifmInternetConnectionType type{};
    u32 strength = 0;
    NifmInternetConnectionStatus status{};
    return R_SUCCEEDED(nifmGetInternetConnectionStatus(&type, &strength, &status)) &&
           status == NifmInternetConnectionStatus_Connected;
}

Live::Live(const Options& options, Client::OnEvent on_event)
    : key_(made(options.folder) / "player.pem"), transport_(key_, options.folder),
      client_({options.url, options.audience, key_.public_key()}, transport_, std::move(on_event)) {}

void Live::update() {
    if (!started_) {
        const auto now = std::chrono::steady_clock::now();
        if (now < next_look_) {
            return;
        }
        next_look_ = now + std::chrono::seconds(1);
        if (!services_.online()) {
            return;
        }
        started_ = true; // for good: after a break or sleep the client reconnects by itself
        client_.start();
    }
    transport_.pump(client_);
    client_.poll();
}

} // namespace xenon_live::nx
