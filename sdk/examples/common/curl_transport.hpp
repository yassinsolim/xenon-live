// A transport for ports that have libcurl: HTTP and the WebSocket. The keys are those of keys.hpp.
//
// Two threads do the waiting. What they bring is kept until pump() hands it to the client, so
// that every callback runs on the thread of the game that calls pump().
#pragma once

#include "keys.hpp"

#include <atomic>
#include <condition_variable>
#include <deque>
#include <thread>

struct curl_slist;

namespace example {

class Transport final : public xenon_live::Transport {
public:
    // `folder` keeps the unlocks that are not delivered yet.
    Transport(const PlayerKey& key, std::filesystem::path folder);
    ~Transport() override;

    // Hands over what arrived. Call it once a frame, together with client.poll().
    void pump(xenon_live::Client& client);

    bool http_send(xenon_live::Client&, std::uint32_t id, const xl_http_request& request) override;
    bool ws_open(xenon_live::Client&, const char* url, const char* authorization) override;
    bool ws_send(std::string_view text) override;
    void ws_close() override;
    bool sign(std::span<const std::uint8_t> message, std::uint8_t (&signature)[XL_SIGNATURE_MAX],
              std::size_t& size) override {
        return key_.sign(message, signature, size);
    }
    void save_queue(std::span<const std::uint8_t> data) override;
    std::size_t load_queue(std::span<std::uint8_t> data) override;

private:
    struct Request {
        std::uint32_t id;
        std::string method, url, authorization, body;
        bool has_body;
    };
    struct Mail {
        enum Kind { Answer, Text, Closed } kind;
        std::uint64_t number; // of the request or the socket
        int status;
        std::string text;
    };

    void http_loop();
    void ws_loop();
    int ws_run(std::uint64_t socket, const std::string& url, const std::string& authorization);
    bool ws_ended(std::uint64_t socket) const { return quit_ || socket != socket_; }
    void post(Mail mail);

    const PlayerKey& key_;
    const std::filesystem::path folder_;

    std::mutex mutex_; // of everything below but the atomics
    std::condition_variable work_;
    std::deque<Request> requests_;
    std::deque<Mail> mail_;
    std::deque<std::string> frames_; // to send
    std::string ws_url_, ws_authorization_;
    bool ws_wanted_ = false;

    std::atomic<bool> quit_ = false;
    std::atomic<std::uint64_t> socket_ = 0; // counts them, so that what an old one says is recognized
    void* wake_;                            // CURLM, only to wait with
    std::thread http_, ws_;
};

} // namespace example
