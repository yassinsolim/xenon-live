#include "curl_transport.hpp"

#include <curl/curl.h>

#include <chrono>
#include <fstream>
#include <iterator>

namespace example {

namespace {

constexpr std::size_t BODY_MAX = 4u << 20; // a save of 2 MiB is 2.8 MB of base64
constexpr std::size_t FRAME_MAX = 1u << 20;
constexpr auto SILENCE = std::chrono::seconds(90); // the server pings every 30

struct Free {
    void operator()(CURL* p) const { curl_easy_cleanup(p); }
    void operator()(curl_slist* p) const { curl_slist_free_all(p); }
};
template <class T>
using Owned = std::unique_ptr<T, Free>;

std::filesystem::path beside(std::filesystem::path file, const char* suffix) {
    file += suffix;
    return file;
}

std::string base64(std::span<const std::uint8_t> data) {
    static constexpr char DIGITS[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    std::string out;
    for (std::size_t i = 0; i < data.size(); i += 3) {
        const std::size_t left = data.size() - i;
        const std::uint32_t bits = std::uint32_t{data[i]} << 16 | (left > 1 ? std::uint32_t{data[i + 1]} : 0) << 8 |
                                   (left > 2 ? std::uint32_t{data[i + 2]} : 0);
        out += DIGITS[bits >> 18];
        out += DIGITS[bits >> 12 & 63];
        out += left > 1 ? DIGITS[bits >> 6 & 63] : '=';
        out += left > 2 ? DIGITS[bits & 63] : '=';
    }
    return out;
}

void common_options(CURL* curl) {
    curl_easy_setopt(curl, CURLOPT_NOSIGNAL, 1L);
    curl_easy_setopt(curl, CURLOPT_CONNECTTIMEOUT, 10L);
    curl_easy_setopt(curl, CURLOPT_USERAGENT, "xenon-live-sdk/" XL_VERSION);
}

} // namespace

// ---- files ----

std::string read_file(const std::filesystem::path& file) {
    const std::filesystem::path old = beside(file, ".old");
    const bool there = std::filesystem::exists(file);
    if (!there && !std::filesystem::exists(old)) {
        return {};
    }
    std::ifstream in(there ? file : old, std::ios::binary);
    if (!in) { // not taken for a missing one: a new key would be another account
        throw std::runtime_error("cannot read " + file.string());
    }
    return {std::istreambuf_iterator<char>(in), {}};
}

void write_file(const std::filesystem::path& file, std::string_view data) {
    const std::filesystem::path fresh = beside(file, ".new");
    std::error_code error;
    {
        std::ofstream out(fresh, std::ios::binary | std::ios::trunc);
        std::filesystem::permissions(
            fresh, std::filesystem::perms::owner_read | std::filesystem::perms::owner_write, error); // not on an SD card
        out.write(data.data(), static_cast<std::streamsize>(data.size()));
        if (!out.flush()) {
            throw std::runtime_error("cannot write " + fresh.string());
        }
    }
    std::filesystem::rename(fresh, file, error);
    if (error) { // a Switch does not replace files: read_file() finds the old one after a crash in between
        const std::filesystem::path old = beside(file, ".old");
        if (std::filesystem::exists(file)) {
            std::filesystem::remove(old);
            std::filesystem::rename(file, old);
        }
        std::filesystem::rename(fresh, file);
        std::filesystem::remove(old);
    }
}

SaveKey save_key(const std::filesystem::path& file) {
    SaveKey key;
    if (const std::string data = read_file(file); !data.empty()) {
        if (data.size() != key.size()) {
            throw std::runtime_error("not a save key: " + file.string());
        }
        std::memcpy(key.data(), data.data(), key.size());
        return key;
    }
    random(key.data(), key.size());
    write_file(file, {reinterpret_cast<const char*>(key.data()), key.size()});
    return key;
}

// ---- the transport ----

Transport::Transport(const PlayerKey& key, std::filesystem::path folder) : key_(key), folder_(std::move(folder)) {
    static const CURLcode ready = curl_global_init(CURL_GLOBAL_DEFAULT);
    wake_ = ready == CURLE_OK ? curl_multi_init() : nullptr;
    if (wake_ == nullptr) {
        throw std::runtime_error("no libcurl");
    }
    http_ = std::thread([this] { http_loop(); });
    ws_ = std::thread([this] { ws_loop(); });
}

Transport::~Transport() {
    {
        const std::lock_guard lock(mutex_);
        quit_ = true;
    }
    work_.notify_all();
    curl_multi_wakeup(static_cast<CURLM*>(wake_));
    http_.join();
    ws_.join();
    curl_multi_cleanup(static_cast<CURLM*>(wake_));
}

void Transport::post(Mail mail) {
    const std::lock_guard lock(mutex_);
    mail_.push_back(std::move(mail));
}

void Transport::pump(xenon_live::Client& client) {
    for (;;) {
        Mail mail;
        {
            const std::lock_guard lock(mutex_);
            if (mail_.empty()) {
                return;
            }
            mail = std::move(mail_.front());
            mail_.pop_front();
        }
        if (mail.kind == Mail::Answer) {
            client.http_complete(static_cast<std::uint32_t>(mail.number), mail.status, mail.text);
        } else if (mail.number == socket_) { // otherwise it was closed since
            mail.kind == Mail::Text ? client.ws_message(mail.text) : client.ws_closed(mail.status);
        }
    }
}

void Transport::save_queue(std::span<const std::uint8_t> data) {
    try {
        write_file(folder_ / "unlocks.bin", {reinterpret_cast<const char*>(data.data()), data.size()});
    } catch (const std::exception&) {
        // Then it is only kept until the game ends.
    }
}

std::size_t Transport::load_queue(std::span<std::uint8_t> data) {
    const std::string stored = read_file(folder_ / "unlocks.bin");
    if (stored.size() > data.size()) {
        return 0;
    }
    std::memcpy(data.data(), stored.data(), stored.size());
    return stored.size();
}

// ---- HTTP: one request after the other, over one connection ----

bool Transport::http_send(xenon_live::Client&, std::uint32_t id, const xl_http_request& request) {
    {
        const std::lock_guard lock(mutex_);
        requests_.push_back({id, request.method, request.url, request.authorization ? request.authorization : "",
                             request.body ? std::string(request.body, request.body_size) : "",
                             request.body != nullptr});
    }
    work_.notify_all();
    return true;
}

void Transport::http_loop() {
    const Owned<CURL> curl(curl_easy_init());
    for (;;) {
        Request request;
        {
            std::unique_lock lock(mutex_);
            work_.wait(lock, [this] { return quit_ || !requests_.empty(); });
            if (quit_) {
                return;
            }
            request = std::move(requests_.front());
            requests_.pop_front();
        }
        curl_easy_reset(curl.get()); // keeps the connection
        common_options(curl.get());
        curl_easy_setopt(curl.get(), CURLOPT_TIMEOUT, 30L);
        curl_easy_setopt(curl.get(), CURLOPT_URL, request.url.c_str());
        curl_easy_setopt(curl.get(), CURLOPT_CUSTOMREQUEST, request.method.c_str());
        curl_slist* list = nullptr;
        if (!request.authorization.empty()) {
            list = curl_slist_append(list, ("Authorization: " + request.authorization).c_str());
        }
        if (request.has_body) {
            list = curl_slist_append(list, "Content-Type: application/json");
            list = curl_slist_append(list, "Expect:");
            curl_easy_setopt(curl.get(), CURLOPT_POSTFIELDSIZE_LARGE, static_cast<curl_off_t>(request.body.size()));
            curl_easy_setopt(curl.get(), CURLOPT_POSTFIELDS, request.body.c_str());
        }
        const Owned<curl_slist> headers(list);
        curl_easy_setopt(curl.get(), CURLOPT_HTTPHEADER, list);

        std::string body;
        curl_easy_setopt(curl.get(), CURLOPT_WRITEDATA, &body);
        curl_easy_setopt(curl.get(), CURLOPT_WRITEFUNCTION,
                         +[](char* data, std::size_t, std::size_t size, void* out) -> std::size_t {
                             auto& text = *static_cast<std::string*>(out);
                             if (text.size() + size > BODY_MAX) {
                                 return 0;
                             }
                             text.append(data, size);
                             return size;
                         });
        curl_easy_setopt(curl.get(), CURLOPT_NOPROGRESS, 0L);
        curl_easy_setopt(curl.get(), CURLOPT_XFERINFODATA, this);
        curl_easy_setopt(curl.get(), CURLOPT_XFERINFOFUNCTION,
                         +[](void* self, curl_off_t, curl_off_t, curl_off_t, curl_off_t) -> int {
                             return static_cast<Transport*>(self)->quit_;
                         });

        long status = 0;
        if (curl_easy_perform(curl.get()) == CURLE_OK) {
            curl_easy_getinfo(curl.get(), CURLINFO_RESPONSE_CODE, &status);
        }
        post({Mail::Answer, request.id, static_cast<int>(status), std::move(body)});
    }
}

// ---- the WebSocket ----
//
// libcurl 8.11 has one of its own; the systems of today often have an older one.

bool Transport::ws_open(xenon_live::Client&, const char* url, const char* authorization) {
    {
        const std::lock_guard lock(mutex_);
        socket_++;
        ws_url_ = url;
        ws_authorization_ = authorization;
        ws_wanted_ = true;
        frames_.clear();
    }
    work_.notify_all();
    return true;
}

bool Transport::ws_send(std::string_view text) {
    {
        const std::lock_guard lock(mutex_);
        frames_.emplace_back(text);
    }
    curl_multi_wakeup(static_cast<CURLM*>(wake_));
    return true;
}

void Transport::ws_close() {
    {
        const std::lock_guard lock(mutex_);
        socket_++;
        ws_wanted_ = false;
        frames_.clear();
    }
    curl_multi_wakeup(static_cast<CURLM*>(wake_));
}

void Transport::ws_loop() {
    for (;;) {
        std::string url;
        std::string authorization;
        std::uint64_t socket = 0;
        {
            std::unique_lock lock(mutex_);
            work_.wait(lock, [this] { return quit_ || ws_wanted_; });
            if (quit_) {
                return;
            }
            ws_wanted_ = false;
            url = ws_url_;
            authorization = ws_authorization_;
            socket = socket_;
        }
        const int status = ws_run(socket, url, authorization);
        post({Mail::Closed, socket, status, {}});
    }
}

namespace {

// A connection made by libcurl, with TLS if there is any. `ended` is asked while it waits.
class Stream {
public:
    Stream(CURL* curl, CURLM* wait, std::function<bool()> ended) : curl_(curl), wait_(wait), ended_(std::move(ended)) {
        curl_easy_getinfo(curl, CURLINFO_ACTIVESOCKET, &socket_);
    }

    bool send(std::string_view data) {
        while (!data.empty()) {
            std::size_t sent = 0;
            const CURLcode code = curl_easy_send(curl_, data.data(), data.size(), &sent);
            if (code == CURLE_AGAIN) {
                wait(CURL_WAIT_POLLOUT);
            } else if (code != CURLE_OK) {
                return false;
            }
            data.remove_prefix(sent);
            if (ended_()) {
                return false;
            }
        }
        return true;
    }

    // Appends what there is, after at most a moment of waiting. False: the connection is over.
    bool receive(std::string& to) {
        char data[4096];
        std::size_t size = 0;
        CURLcode code = curl_easy_recv(curl_, data, sizeof data, &size);
        if (code == CURLE_AGAIN) {
            wait(CURL_WAIT_POLLIN);
            code = curl_easy_recv(curl_, data, sizeof data, &size);
        }
        if (code == CURLE_AGAIN) {
            return true;
        }
        to.append(data, size);
        return code == CURLE_OK && size > 0;
    }

private:
    void wait(short what) {
        curl_waitfd fd{socket_, what, 0};
        curl_multi_poll(wait_, &fd, 1, 500, nullptr);
    }

    CURL* curl_;
    CURLM* wait_;
    std::function<bool()> ended_;
    curl_socket_t socket_ = CURL_SOCKET_BAD;
};

std::string frame(int opcode, std::string_view text) {
    std::uint8_t mask[4];
    random(mask, sizeof mask);
    std::string out(1, static_cast<char>(0x80 | opcode));
    if (text.size() < 126) {
        out += static_cast<char>(0x80 | text.size());
    } else { // nothing longer than the 4 KiB the server takes
        out += static_cast<char>(0x80 | 126);
        out += static_cast<char>(text.size() >> 8);
        out += static_cast<char>(text.size() & 0xff);
    }
    out.append(reinterpret_cast<const char*>(mask), sizeof mask);
    for (std::size_t i = 0; i < text.size(); i++) {
        out += static_cast<char>(text[i] ^ mask[i % 4]);
    }
    return out;
}

// The value of a header, whose name is given in lower case.
std::string header(const std::string& head, std::string_view name) {
    std::size_t at = head.find("\r\n");
    while (at != std::string::npos && at + 2 < head.size()) {
        const std::size_t start = at + 2;
        at = head.find("\r\n", start);
        const std::string line = head.substr(start, at - start);
        const std::size_t colon = line.find(':');
        if (colon != name.size()) {
            continue;
        }
        bool same = true;
        for (std::size_t i = 0; i < colon; i++) {
            const char c = line[i];
            same = same && (c >= 'A' && c <= 'Z' ? c + 32 : c) == name[i];
        }
        const std::size_t value = line.find_first_not_of(" \t", colon + 1);
        if (same && value != std::string::npos) {
            return line.substr(value, line.find_last_not_of(" \t") + 1 - value);
        }
    }
    return {};
}

} // namespace

// Until the connection is over. Returns the status of a refused upgrade, or 0.
int Transport::ws_run(std::uint64_t socket, const std::string& url, const std::string& authorization) {
    const std::size_t scheme = url.find("://") + 3;
    const std::size_t slash = url.find('/', scheme);
    const std::string host = url.substr(scheme, slash - scheme);
    const std::string http = (url.starts_with("wss") ? "https://" : "http://") + host;

    struct Ended {
        const Transport* self;
        std::uint64_t socket;
    } ended{this, socket};
    const Owned<CURL> curl(curl_easy_init());
    common_options(curl.get());
    curl_easy_setopt(curl.get(), CURLOPT_URL, http.c_str());
    curl_easy_setopt(curl.get(), CURLOPT_CONNECT_ONLY, 1L);
    curl_easy_setopt(curl.get(), CURLOPT_HTTP_VERSION, static_cast<long>(CURL_HTTP_VERSION_1_1));
    curl_easy_setopt(curl.get(), CURLOPT_NOPROGRESS, 0L);
    curl_easy_setopt(curl.get(), CURLOPT_XFERINFODATA, &ended);
    curl_easy_setopt(curl.get(), CURLOPT_XFERINFOFUNCTION,
                     +[](void* data, curl_off_t, curl_off_t, curl_off_t, curl_off_t) -> int {
                         const auto& e = *static_cast<const Ended*>(data);
                         return e.self->ws_ended(e.socket);
                     });
    if (curl_easy_perform(curl.get()) != CURLE_OK) {
        return 0;
    }
    Stream stream(curl.get(), static_cast<CURLM*>(wake_), [this, socket] { return ws_ended(socket); });

    std::uint8_t random_key[16];
    random(random_key, sizeof random_key);
    const std::string key = base64(random_key);
    if (!stream.send("GET " + url.substr(slash) + " HTTP/1.1\r\nHost: " + host +
                     "\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n"
                     "Sec-WebSocket-Key: " +
                     key + "\r\nAuthorization: " + authorization + "\r\n\r\n")) {
        return 0;
    }

    std::string in;
    auto heard = std::chrono::steady_clock::now();
    std::size_t end = std::string::npos;
    while ((end = in.find("\r\n\r\n")) == std::string::npos) {
        if (ws_ended(socket) || in.size() > 16384 || std::chrono::steady_clock::now() - heard > SILENCE ||
            !stream.receive(in)) {
            return 0;
        }
    }
    const std::string head = in.substr(0, end + 2);
    in.erase(0, end + 4);
    const int status = head.size() > 12 && head.starts_with("HTTP/1.1 ") ? std::atoi(head.c_str() + 9) : 0;
    if (status != 101) {
        return status;
    }
    if (header(head, "sec-websocket-accept") != base64(sha1(key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"))) {
        return 0;
    }

    std::string message;
    while (!ws_ended(socket)) {
        // Whole frames that are there.
        while (in.size() >= 2) {
            const auto byte = [&in](std::size_t i) { return static_cast<std::uint8_t>(in[i]); };
            const int opcode = byte(0) & 15;
            std::size_t size = byte(1) & 127;
            std::size_t start = 2;
            if (byte(1) & 128) { // a server does not mask
                return 0;
            }
            if (size >= 126) {
                const std::size_t more = size == 126 ? 2 : 8;
                start += more;
                if (in.size() < start) {
                    break;
                }
                size = 0;
                for (std::size_t i = 2; i < start; i++) {
                    size = size << 8 | byte(i);
                }
            }
            if (size > FRAME_MAX || message.size() + size > FRAME_MAX) {
                return 0;
            }
            if (in.size() < start + size) {
                break;
            }
            const std::string text = in.substr(start, size);
            const bool last = (byte(0) & 128) != 0;
            in.erase(0, start + size);
            if (opcode == 8) {
                stream.send(frame(8, std::string_view(text).substr(0, 2)));
                return 0;
            }
            if (opcode == 9 && !stream.send(frame(10, std::string_view(text).substr(0, 125)))) {
                return 0;
            }
            if (opcode <= 2) {
                message += text;
                if (last) {
                    post({Mail::Text, socket, 0, std::move(message)});
                    message.clear();
                }
            }
        }

        std::deque<std::string> out;
        {
            const std::lock_guard lock(mutex_);
            if (!ws_ended(socket)) {
                out.swap(frames_);
            }
        }
        for (const std::string& text : out) {
            if (!stream.send(frame(1, text))) {
                return 0;
            }
        }
        const std::size_t before = in.size();
        const bool alive = stream.receive(in);
        const auto now = std::chrono::steady_clock::now();
        if (in.size() > before) {
            heard = now;
        }
        if (!alive || now - heard > SILENCE) {
            return 0;
        }
    }
    stream.send(frame(8, "\x03\xe8")); // not sent when this is the end of the program: the server notices
    return 0;
}

} // namespace example
