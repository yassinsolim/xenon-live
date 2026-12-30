// The transport of an Android port: XenonLivePlatform.kt does the work, this is the way there and back.
//
//     JNIEnv* env = static_cast<JNIEnv*>(SDL_AndroidGetJNIEnv());
//     xenon_live::AndroidTransport transport(env, platform, SDL_AndroidGetInternalStoragePath());
//     xenon_live::Client client({url, audience, transport.public_key()}, transport, on_event);
//     client.start();
//     // each frame:
//     transport.pump(client);
//     client.poll();
//
// `platform` is an XenonLivePlatform that the activity made and handed over through a native method.
#pragma once

#include "xenon_live.hpp"

#include <deque>
#include <filesystem>
#include <jni.h>

namespace xenon_live {

class AndroidTransport final : public Transport {
public:
    // `folder` keeps the unlocks that are not delivered yet.
    AndroidTransport(JNIEnv* env, jobject platform, std::filesystem::path folder);
    ~AndroidTransport() override;
    AndroidTransport(const AndroidTransport&) = delete;
    AndroidTransport& operator=(const AndroidTransport&) = delete;

    PublicKey public_key();
    // Hands over what arrived, on the thread of the game.
    void pump(Client& client);

    bool http_send(Client&, std::uint32_t id, const xl_http_request& request) override;
    bool sign(std::span<const std::uint8_t> message, std::uint8_t (&signature)[XL_SIGNATURE_MAX],
              std::size_t& size) override;
    bool ws_open(Client&, const char* url, const char* authorization) override;
    bool ws_send(std::string_view text) override;
    void ws_close() override;
    void save_queue(std::span<const std::uint8_t> data) override;
    std::size_t load_queue(std::span<std::uint8_t> data) override;

private:
    struct Mail {
        enum Kind { Answer, Text, Closed } kind;
        std::int64_t number; // of the request or the socket
        int status;
        std::string text;
    };

    void post(Mail mail);
    static void on_answer(JNIEnv* env, jobject, jlong self, jint id, jint status, jbyteArray body);
    static void on_text(JNIEnv* env, jobject, jlong self, jlong socket, jbyteArray text);
    static void on_closed(JNIEnv* env, jobject, jlong self, jlong socket, jint status);

    JavaVM* vm_ = nullptr;
    jobject platform_ = nullptr;
    jmethodID attach_, detach_, public_key_, sign_, send_, open_socket_, send_text_, close_socket_;
    const std::filesystem::path folder_;

    std::int64_t socket_ = 0; // counts them, so that what an old one says is recognized
    std::mutex mutex_;        // of the mail
    std::deque<Mail> mail_;
};

} // namespace xenon_live
