// The tests of the SDK: a transport that notes what it is asked for and answers what the test says.
#include "xenon_live_xam.hpp"

#include <cstdio>
#include <deque>

namespace {

int failures = 0;

void check(bool good, const char* what, int line) {
    if (!good) {
        failures++;
        std::printf("  line %d: %s\n", line, what);
    }
}
#define CHECK(condition) check((condition), #condition, __LINE__)

template <class A, class B>
void check_equal(const A& a, const B& b, const char* what, int line) {
    if (!(a == b)) {
        failures++;
        std::printf("  line %d: %s\n", line, what);
        if constexpr (std::is_convertible_v<A, std::string>) {
            std::printf("    is        %s\n    should be %s\n", std::string(a).c_str(), std::string(b).c_str());
        } else if constexpr (std::is_integral_v<A>) {
            std::printf("    is        %lld\n    should be %lld\n", static_cast<long long>(a),
                        static_cast<long long>(b));
        }
    }
}
#define EQUAL(a, b) check_equal((a), (b), #a " == " #b, __LINE__)

// The generator of P-256: a valid public key whose identifiers were computed apart from this code.
constexpr const char* KEY = "046b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296"
                            "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5";
constexpr std::uint64_t KEY_XUID = 0x0009698bea63dc44;
constexpr const char* KEY_XUID_TEXT = "0009698bea63dc44";
constexpr std::uint32_t TITLE = 0x58455042;
constexpr const char* SIGNED_IN = R"({"token":"v1.t1","expires_in_s":1000,"new":false,)"
                                  R"("xuid":"0009698bea63dc44","gamertag":"Alpha","friend_code":"RXCD-NVX5"})";

struct Request {
    std::uint32_t id;
    std::string method, url, authorization, body;
};

// ---- the C interface ----

struct Fake {
    std::uint64_t now = 1800000000000;
    std::deque<Request> requests;
    std::vector<std::string> frames, sockets, events, signed_messages;
    std::vector<std::uint8_t> queue;
    bool can_send = true;
    bool can_sign = true;
    int closed = 0;
    xl_client* client = nullptr;

    Fake() { create(); }
    ~Fake() { xl_client_destroy(client); }
    Fake(const Fake&) = delete;
    Fake& operator=(const Fake&) = delete;

    static Fake& of(void* user) { return *static_cast<Fake*>(user); }

    void create() {
        xl_transport transport{};
        transport.user = this;
        transport.http_send = [](void* user, xl_client*, std::uint32_t id, const xl_http_request* r) {
            if (!of(user).can_send) {
                return false;
            }
            of(user).requests.push_back({id, r->method, r->url, r->authorization ? r->authorization : "",
                                         r->body ? std::string(r->body, r->body_size) : ""});
            return true;
        };
        transport.ws_open = [](void* user, xl_client*, const char* url, const char* authorization) {
            of(user).sockets.push_back(std::string(url) + " " + authorization);
            return true;
        };
        transport.ws_send = [](void* user, const char* text, std::size_t size) {
            of(user).frames.emplace_back(text, size);
            return true;
        };
        transport.ws_close = [](void* user) { of(user).closed++; };
        transport.sign = [](void* user, const void* message, std::size_t size, std::uint8_t* signature,
                            std::size_t* signature_size) {
            of(user).signed_messages.emplace_back(static_cast<const char*>(message), size);
            std::memset(signature, 0xab, 64);
            *signature_size = 64;
            return of(user).can_sign;
        };
        transport.now_ms = [](void* user) { return of(user).now; };
        transport.queue_save = [](void* user, const void* data, std::size_t size) {
            const auto* bytes = static_cast<const std::uint8_t*>(data);
            of(user).queue.assign(bytes, bytes + size);
        };
        transport.queue_load = [](void* user, void* data, std::size_t capacity) {
            const std::size_t size = std::min(capacity, of(user).queue.size());
            if (size != 0) {
                std::memcpy(data, of(user).queue.data(), size);
            }
            return size;
        };
        xl_config config{};
        config.url = "https://example.org/social/";
        config.audience = "social.test";
        xl_unhex(KEY, config.public_key, sizeof config.public_key);
        config.on_event = [](void* user, const xl_event* event) {
            static const char* const names[] = {
                "signed_in",      "sign_in_failed", "connected",  "disconnected",      "presence",         "friend_request",
                "friend_added",   "friend_removed", "invite",     "party",             "party_left",       "achievement",
                "message",        "server_error",   "other",      "unlocks_delivered", "unlocks_refused", "lobby_lost"};
            of(user).events.push_back(std::string(names[event->type]) + (event->code[0] ? ":" : "") + event->code +
                                      (event->final ? "!" : ""));
        };
        config.event_user = this;
        EQUAL(static_cast<int>(xl_client_create(&config, &transport, &client)), static_cast<int>(XL_OK));
    }

    // Answers the oldest request, which it returns.
    Request answer(int status, const std::string& body = "") {
        if (requests.empty()) {
            check(false, "a request to answer", __LINE__);
            return {};
        }
        Request request = requests.front();
        requests.pop_front();
        xl_http_complete(client, request.id, status, body.data(), body.size());
        return request;
    }

    void sign_in() {
        xl_client_start(client);
        answer(200, R"({"nonce":"n1","expires_in_s":60})");
        answer(200, SIGNED_IN);
    }

    void frame(const std::string& text) { xl_ws_message(client, text.data(), text.size()); }

    void wait(std::uint64_t ms) {
        now += ms;
        xl_client_poll(client);
    }
};

// What a callback was told, e.g. "ok 200" or "refused 404 not_found".
struct Heard {
    std::vector<std::string> answers;
    static void hear(void* user, const xl_response* response) {
        static_cast<Heard*>(user)->answers.push_back(std::string(xl_result_name(response->result)) + " " +
                                                     std::to_string(response->status) + " " + response->code);
    }
};

std::string told(xl_result result, int status = 0, const char* code = "") {
    return std::string(xl_result_name(result)) + " " + std::to_string(status) + " " + code;
}

const std::string REFUSED = R"({"error":{"code":"nope","message":"No."}})";

xl_json json(const char* text) {
    return xl_json_check(text, std::strlen(text));
}

void json_is_read_strictly() {
    for (const char* bad : {"", "{", "[1,]", "{\"a\" 1}", "01", "1.", "+1", "\"\x01\"", "\"\\q\"", "nul", "{} {}", "[1 2]",
                            "\"\\u12g4\"", "-", "1e", "{a:1}", "\"open"}) {
        if (json(bad).data != nullptr) {
            std::printf("  accepted: %s\n", bad);
            failures++;
        }
    }
    CHECK(json(std::string(32, '[').append(std::string(32, ']')).c_str()).data != nullptr);
    CHECK(json(std::string(5000, '[').append(std::string(5000, ']')).c_str()).data == nullptr);

    const xl_json value = json(R"( {"a":{"b":2},"b":[1, -2.5e1 ,"x"],"n":null,"t":true,"s":"\u00e9\ud83d\ude00\n\"",)"
                               R"("big":9223372036854775807,"low":-9223372036854775808,"over":9223372036854775808} )");
    EQUAL(xl_json_int(xl_json_get(xl_json_get(value, "a"), "b"), 0), 2);
    std::size_t at = 0;
    xl_json element;
    double sum = 0;
    int count = 0;
    while (xl_json_next(xl_json_get(value, "b"), &at, &element)) {
        sum += xl_json_number(element, 100);
        count++;
    }
    EQUAL(count, 3);
    CHECK(sum == 76); // 1 - 25 + the default for "x"
    CHECK(xl_json_is_null(xl_json_get(value, "n")) && xl_json_is_null(xl_json_get(value, "absent")));
    CHECK(xl_json_bool(xl_json_get(value, "t"), false));
    EQUAL(xl_json_int(xl_json_get(value, "big"), 0), INT64_MAX);
    EQUAL(xl_json_int(xl_json_get(value, "low"), 0), INT64_MIN);
    EQUAL(xl_json_int(xl_json_get(value, "over"), 7), 7);

    char text[16];
    CHECK(xl_json_text(xl_json_get(value, "s"), text, sizeof text));
    EQUAL(std::string(text), std::string("\xc3\xa9\xf0\x9f\x98\x80\n\""));
    CHECK(!xl_json_text(xl_json_get(value, "s"), text, 5)); // only the first character fits whole
    EQUAL(std::string(text), std::string("\xc3\xa9"));
}

void identifiers_are_those_of_the_server() {
    std::uint8_t key[XL_PUBLIC_KEY_SIZE];
    CHECK(xl_unhex(KEY, key, sizeof key));
    EQUAL(xl_xuid_of_key(key), KEY_XUID);
    char code[XL_CODE_TEXT];
    xl_friend_code_of_key(key, 0, code);
    EQUAL(std::string(code), std::string("RXCD-NVX5"));
    xl_friend_code_of_key(key, 1, code);
    EQUAL(std::string(code), std::string("M7MM-JJVM"));
    CHECK(xl_code_normalize(" rxcd nvx5", code));
    EQUAL(std::string(code), std::string("RXCD-NVX5"));
    CHECK(xl_code_normalize("oil0-0000", code));
    EQUAL(std::string(code), std::string("0110-0000"));
    CHECK(!xl_code_normalize("RXCD-NVX", code) && !xl_code_normalize("RXCD-NVX55", code) &&
          !xl_code_normalize("RXCU-NVX5", code));
    std::uint64_t xuid = 0;
    CHECK(xl_xuid_parse(KEY_XUID_TEXT, &xuid) && xuid == KEY_XUID);
    CHECK(!xl_xuid_parse("0009698bea63dc4", &xuid) && !xl_xuid_parse("0009698bea63dc4g", &xuid));

    // FIPS 180-2, and a length whose padding needs a second block.
    std::uint8_t hash[32];
    char hex[65];
    xl_sha256("abc", 3, hash);
    xl_hex(hash, 32, hex);
    EQUAL(std::string(hex), std::string("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
    xl_sha256("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq", 56, hash);
    xl_hex(hash, 32, hex);
    EQUAL(std::string(hex), std::string("248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"));
}

void a_client_signs_in_and_sends_what_waited() {
    Heard heard;
    Fake fake;
    CHECK(xl_get_friends(fake.client, Heard::hear, &heard) == XL_OK);
    CHECK(fake.requests.empty());
    xl_client_start(fake.client);
    EQUAL(fake.requests.size(), 1u);
    EQUAL(fake.answer(200, R"({"nonce":"n1","expires_in_s":60})").url,
          std::string("https://example.org/social/v1/auth/challenge"));
    EQUAL(fake.signed_messages.at(0), std::string("xenon-live-auth-v1\nsocial.test\nn1\n0009698bea63dc44"));
    const Request verify = fake.answer(200, SIGNED_IN);
    EQUAL(verify.url, std::string("https://example.org/social/v1/auth/verify"));
    const xl_json body = json(verify.body.c_str());
    CHECK(xl_json_is(xl_json_get(body, "public_key"), KEY) && xl_json_is(xl_json_get(body, "nonce"), "n1"));
    CHECK(verify.authorization.empty());
    CHECK(xl_client_signed_in(fake.client));
    EQUAL(xl_client_xuid(fake.client), KEY_XUID);
    EQUAL(std::string(xl_client_gamertag(fake.client)), std::string("Alpha"));
    EQUAL(fake.sockets.at(0), std::string("wss://example.org/social/v1/ws Bearer v1.t1"));
    const Request friends = fake.answer(200, R"({"friends":[]})");
    EQUAL(friends.authorization, std::string("Bearer v1.t1"));
    EQUAL(heard.answers.size(), 1u);
    EQUAL(heard.answers.at(0), told(XL_OK, 200));
    EQUAL(fake.events.at(0), std::string("signed_in"));
}

void sign_in_is_tried_again_only_if_that_can_help() {
    Heard heard;
    Fake fake;
    xl_get_friends(fake.client, Heard::hear, &heard);
    xl_client_start(fake.client);
    fake.answer(0);
    EQUAL(fake.events.back(), std::string("sign_in_failed"));
    EQUAL(heard.answers.at(0), told(XL_ERR_TRANSPORT));
    fake.wait(100);
    CHECK(fake.requests.empty());
    fake.wait(1300);
    EQUAL(fake.requests.size(), 1u);
    fake.answer(200, R"({"nonce":"n2"})");
    fake.answer(409, R"({"error":{"code":"xuid_taken","message":"Taken."}})");
    EQUAL(fake.events.back(), std::string("sign_in_failed:xuid_taken!"));
    fake.wait(3600000);
    CHECK(fake.requests.empty());

    fake.can_sign = false;
    xl_client_start(fake.client);
    fake.answer(200, R"({"nonce":"n3"})");
    CHECK(!xl_client_signed_in(fake.client));
    CHECK(fake.requests.empty());
}

void a_token_is_renewed_before_it_ends_and_when_it_is_refused() {
    Heard heard;
    Fake fake;
    fake.sign_in();
    fake.wait(899000);
    CHECK(fake.requests.empty());
    fake.wait(2000); // 90% of the 1000 s
    EQUAL(fake.requests.size(), 1u);
    fake.answer(200, R"({"nonce":"n2"})");
    fake.answer(200, SIGNED_IN);

    xl_get_friends(fake.client, Heard::hear, &heard);
    fake.answer(401, REFUSED);
    CHECK(heard.answers.empty());
    fake.answer(200, R"({"nonce":"n3"})");
    fake.answer(200, R"({"token":"v1.t2","expires_in_s":1000,"xuid":"0009698bea63dc44"})");
    const Request again = fake.answer(401, REFUSED); // twice is the answer
    EQUAL(again.authorization, std::string("Bearer v1.t2"));
    EQUAL(heard.answers.at(0), told(XL_ERR_REFUSED, 401, "nope"));
}

void every_request_is_answered_once() {
    Heard heard;
    Fake fake;
    fake.sign_in();
    fake.can_send = false;
    CHECK(xl_get_friends(fake.client, Heard::hear, &heard) == XL_OK);
    EQUAL(heard.answers.at(0), told(XL_ERR_TRANSPORT));
    fake.can_send = true;
    heard.answers.clear();

    for (int i = 0; i < XL_PENDING_MAX; i++) {
        CHECK(xl_get_friends(fake.client, Heard::hear, &heard) == XL_OK);
    }
    CHECK(xl_get_friends(fake.client, Heard::hear, &heard) == XL_ERR_BUSY);
    const Request first = fake.answer(200, "{}");
    xl_http_complete(fake.client, first.id, 200, "{}", 2); // twice, by mistake
    fake.answer(200, "<html>");
    fake.answer(502, "<html>");
    EQUAL(heard.answers.size(), 3u);
    EQUAL(heard.answers.at(1), told(XL_ERR_PROTOCOL, 200));
    EQUAL(heard.answers.at(2), told(XL_ERR_REFUSED, 502));

    xl_client_stop(fake.client);
    EQUAL(heard.answers.size(), static_cast<std::size_t>(XL_PENDING_MAX));
    EQUAL(heard.answers.back(), told(XL_ERR_CANCELED));
    while (!fake.requests.empty()) {
        fake.answer(200, "{}"); // too late
    }
    EQUAL(heard.answers.size(), static_cast<std::size_t>(XL_PENDING_MAX));
    EQUAL(fake.closed, 1);

    fake.sign_in();
    xl_get_friends(fake.client, Heard::hear, &heard);
    xl_client_destroy(fake.client);
    fake.client = nullptr;
    EQUAL(heard.answers.size(), static_cast<std::size_t>(XL_PENDING_MAX) + 1);
}

void presence_is_sent_again_after_a_reconnect() {
    Fake fake;
    xl_presence presence{};
    presence.title_id = TITLE;
    presence.network_version = 3;
    presence.state = "menus";
    presence.rich_presence = "In the \"pits\"";
    CHECK(xl_set_presence(fake.client, &presence) == XL_OK);
    presence.joinable = true;
    CHECK(xl_set_presence(fake.client, &presence) == XL_ERR_ARGUMENT);
    fake.sign_in();
    CHECK(fake.frames.empty());
    fake.frame(R"({"type":"hello","friends":[]})");
    CHECK(xl_client_connected(fake.client));
    EQUAL(fake.frames.size(), 1u);
    const xl_json sent = json(fake.frames.at(0).c_str());
    CHECK(xl_json_is(xl_json_get(sent, "title_id"), "58455042"));
    CHECK(xl_json_is(xl_json_get(sent, "rich_presence"), "In the \"pits\""));
    fake.frame(R"({"type":"tomorrow"})");
    fake.frame("not json");
    EQUAL(fake.events.back(), std::string("other"));

    xl_ws_closed(fake.client, 0);
    EQUAL(fake.events.back(), std::string("disconnected"));
    EQUAL(fake.sockets.size(), 1u);
    fake.wait(1300);
    EQUAL(fake.sockets.size(), 2u);
    fake.frame(R"({"type":"hello"})");
    EQUAL(fake.frames.size(), 2u);

    xl_ws_closed(fake.client, 0);
    fake.wait(1300);
    xl_ws_closed(fake.client, 401); // the token is no good: a new one first
    fake.wait(5000);
    EQUAL(fake.requests.size(), 1u);
    EQUAL(fake.sockets.size(), 3u);
}

void unlocks_survive_being_offline_and_a_restart() {
    Fake fake;
    CHECK(xl_unlock(fake.client, TITLE, 1, 10) == XL_OK);
    CHECK(xl_unlock(fake.client, TITLE, 1, 10) == XL_OK);
    CHECK(xl_unlock(fake.client, 0, 1, 10) == XL_ERR_ARGUMENT);
    for (std::uint32_t id = 2; id <= 40; id++) {
        CHECK(xl_unlock(fake.client, TITLE, id, 5) == XL_OK);
    }
    EQUAL(xl_unlocks_waiting(fake.client), 40u);

    xl_client_destroy(fake.client);
    std::vector<std::uint8_t> kept = fake.queue;
    fake.queue[20] ^= 1; // damaged: rather nothing than nonsense
    fake.create();
    EQUAL(xl_unlocks_waiting(fake.client), 0u);
    xl_client_destroy(fake.client);
    fake.queue = kept;
    fake.create();
    EQUAL(xl_unlocks_waiting(fake.client), 40u);

    const std::uint64_t unlocked_at = fake.now / 1000;
    fake.now += 86400000;
    fake.sign_in();
    CHECK(fake.requests.empty()); // the toasts come over the WebSocket, which is not open yet
    xl_ws_closed(fake.client, 0); // it does without
    fake.answer(503, REFUSED);
    EQUAL(xl_unlocks_waiting(fake.client), 40u);
    fake.wait(1300);
    CHECK(fake.requests.empty());
    fake.frame(R"({"type":"hello"})");
    const Request sent = fake.answer(200, R"({"results":[],"gamerscore":0})");
    EQUAL(sent.url, std::string("https://example.org/social/v1/achievements/unlock"));
    std::size_t at = 0, count = 0;
    xl_json element;
    while (xl_json_next(json(sent.body.c_str()), &at, &element)) {
        count++;
        EQUAL(xl_json_int(xl_json_get(element, "unlocked_at"), 0), static_cast<std::int64_t>(unlocked_at));
    }
    EQUAL(count, static_cast<std::size_t>(XL_BATCH_MAX));
    EQUAL(xl_unlocks_waiting(fake.client), 8u);
    fake.answer(400, REFUSED);
    EQUAL(fake.events.back(), std::string("unlocks_refused:nope!"));
    EQUAL(xl_unlocks_waiting(fake.client), 0u);

    xl_client_stop(fake.client);
    for (std::uint32_t id = 0; id < XL_UNLOCK_QUEUE_MAX; id++) {
        xl_unlock(fake.client, TITLE, id, 0);
    }
    CHECK(xl_unlock(fake.client, TITLE, 999, 0) == XL_ERR_BUSY);
}

void a_lobby_is_kept_alive() {
    Heard heard;
    Fake fake;
    fake.sign_in();
    xl_lobby_options options{};
    options.title_id = TITLE;
    options.network_version = 3;
    options.mode = "race";
    options.players = 1;
    options.max_players = 8;
    options.join_token = "relay:42";
    CHECK(xl_close_lobby(fake.client, Heard::hear, &heard) == XL_ERR_ARGUMENT);
    CHECK(xl_open_lobby(fake.client, &options, Heard::hear, &heard) == XL_OK);
    CHECK(xl_open_lobby(fake.client, &options, Heard::hear, &heard) == XL_ERR_BUSY);
    const Request opened = fake.answer(201, R"({"lobby_id":"abc","lobby_code":"QQQQ-QQQQ"})");
    EQUAL(opened.url, std::string("https://example.org/social/v1/lobbies"));
    CHECK(xl_json_is(xl_json_get(json(opened.body.c_str()), "join_token"), "relay:42"));
    EQUAL(std::string(xl_client_lobby(fake.client)), std::string("abc"));

    options.players = 2;
    CHECK(xl_update_lobby(fake.client, &options, Heard::hear, &heard) == XL_OK);
    const Request updated = fake.answer(200, "{}");
    EQUAL(updated.method + " " + updated.url, std::string("PATCH https://example.org/social/v1/lobbies/abc"));
    CHECK(xl_json_get(json(updated.body.c_str()), "title_id").data == nullptr);
    fake.wait(16000);
    EQUAL(fake.answer(200, "{}").body, std::string("{}"));
    fake.wait(16000);
    fake.answer(404, REFUSED);
    EQUAL(fake.events.back(), std::string("lobby_lost"));
    fake.wait(60000);
    CHECK(fake.requests.empty());

    xl_lobby_filter filter{};
    filter.network_version = -1;
    filter.mode = "a b&c";
    CHECK(xl_find_lobbies(fake.client, &filter, Heard::hear, &heard) == XL_OK);
    CHECK(fake.answer(200, "{}").url.ends_with("mode=a%20b%26c"));
}

void a_device_is_linked_with_the_account_of_another() {
    Heard heard;
    Fake fake;
    CHECK(xl_claim_device(fake.client, "ABCD", "Handheld", Heard::hear, &heard) == XL_ERR_ARGUMENT);
    CHECK(xl_claim_device(fake.client, "abcd-2345", "Handheld", Heard::hear, &heard) == XL_OK);
    fake.answer(200, R"({"nonce":"n1"})");
    EQUAL(fake.signed_messages.at(0),
          std::string("xenon-live-link-v1\nsocial.test\nn1\n0009698bea63dc44\nABCD-2345"));
    const Request claim =
        fake.answer(200, R"({"token":"v2.t","expires_in_s":1000,"xuid":"0009000000000001","gamertag":"Beta"})");
    EQUAL(claim.url, std::string("https://example.org/social/v1/devices/claim"));
    CHECK(xl_json_is(xl_json_get(json(claim.body.c_str()), "device_label"), "Handheld"));
    EQUAL(heard.answers.at(0), told(XL_OK, 200));
    EQUAL(xl_client_xuid(fake.client), 0x0009000000000001u);
    EQUAL(fake.sockets.size(), 1u);
}

void what_goes_into_a_path_or_a_body_is_escaped() {
    Heard heard;
    Fake fake;
    fake.sign_in();
    xl_get_profile(fake.client, "../me?x", Heard::hear, &heard);
    CHECK(!fake.requests.empty() && fake.requests.back().url.find("/..%2fme%3fx") != std::string::npos);
    fake.requests.clear();
    const std::string text = "\"}\n\\ \xc3\xa9\x01";
    xl_send_message(fake.client, KEY_XUID, text.c_str(), Heard::hear, &heard);
    char back[64];
    CHECK(xl_json_text(xl_json_get(json(fake.answer(200, "{}").body.c_str()), "text"), back, sizeof back));
    EQUAL(std::string(back), text);
    CHECK(xl_request(fake.client, "GET", "/v2/x", nullptr, Heard::hear, &heard) == XL_ERR_ARGUMENT);
    CHECK(xl_submit_score(fake.client, TITLE, "lap.harbor", 1, nullptr, "{broken", Heard::hear, &heard) ==
          XL_ERR_ARGUMENT);
}

void a_save_comes_back_as_it_went() {
    Heard heard;
    Fake fake;
    fake.sign_in();
    std::vector<std::uint8_t> data(1000);
    for (std::size_t i = 0; i < data.size(); i++) {
        data[i] = static_cast<std::uint8_t>(i * 7);
    }
    const std::uint8_t nonce[12] = {1, 2, 3};
    CHECK(xl_put_save(fake.client, TITLE, "slot1", data.data(), data.size(), nonce, 5, -1, Heard::hear, &heard) ==
          XL_ERR_ARGUMENT);
    CHECK(xl_put_save(fake.client, TITLE, "slot1", data.data(), data.size(), nonce, sizeof nonce, 0, Heard::hear,
                      &heard) == XL_OK);
    const Request put = fake.answer(200, "{}");
    EQUAL(put.method + " " + put.url, std::string("PUT https://example.org/social/v1/saves/58455042/slot1"));
    EQUAL(xl_json_int(xl_json_get(json(put.body.c_str()), "if_version"), -5), 0);

    // The server's answer: what was sent, and what it knows about it.
    const std::string got = put.body.substr(0, put.body.size() - 1) +
                            R"(,"title_id":"58455042","title_name":"X","slot":"slot1","version":1,"size":1000,)"
                            R"("updated_at":1800000000})";
    xl_save save;
    CHECK(xl_read_save(json(got.c_str()), &save));
    EQUAL(save.size, data.size());
    EQUAL(save.nonce_size, sizeof nonce);
    std::vector<std::uint8_t> back(1000);
    std::size_t size = back.size();
    CHECK(xl_read_save_data(json(got.c_str()), back.data(), &size) && size == 1000 && back == data);
    size = 999;
    CHECK(!xl_read_save_data(json(got.c_str()), back.data(), &size));
    std::string damaged = got;
    char& digit = damaged[damaged.find("\"data\":\"") + 20];
    digit = digit == 'A' ? 'B' : 'A';
    size = back.size();
    CHECK(!xl_read_save_data(json(damaged.c_str()), back.data(), &size));
}

void players_and_lobbies_are_read() {
    const std::string session(120, 'a');
    const std::string text = R"({"xuid":"0009698bea63dc44","friend_code":"RXCD-NVX5","gamertag":"Alpha",)"
                             R"("online":true,"status":"busy","avatar_id":7,"presence":{"title_id":"58455042",)"
                             R"("network_version":3,"state":"in_match","rich_presence":"Lap 2","joinable":true,)"
                             R"("xsession_info":")" + session + R"("}})";
    xl_player player;
    CHECK(xl_read_player(json(text.c_str()), &player));
    CHECK(player.playing && player.joinable && player.title_id == TITLE && player.session[59] == 0xaa);
    EQUAL(std::string(player.status), std::string("busy"));
    CHECK(!xl_read_player(json("{}"), &player));
    CHECK(xl_read_player(json(R"({"xuid":"0009698bea63dc44","friend_code":"RXCD-NVX5","gamertag":"Alpha",)"
                              R"("presence":null})"),
                         &player));
    CHECK(!player.playing && !player.online);

    xl_achievement achievement;
    CHECK(xl_read_achievement(json(R"({"id":4,"name":null,"description":null,"gamerscore":25,"secret":true,)"
                                   R"("rarity_pct":12.5,"unlocked":false,"unlocked_at":null})"),
                              &achievement));
    CHECK(achievement.secret && achievement.name[0] == 0 && achievement.rarity == 12.5 && achievement.unlocked_at == 0);
}

// ---- the C++ interface and the bridge ----

struct Port final : xenon_live::Transport {
    std::deque<Request> requests;
    bool http_send(xenon_live::Client&, std::uint32_t id, const xl_http_request& r) override {
        requests.push_back({id, r.method, r.url, "", r.body ? std::string(r.body, r.body_size) : ""});
        return true;
    }
    bool sign(std::span<const std::uint8_t>, std::uint8_t (&signature)[XL_SIGNATURE_MAX], std::size_t& size) override {
        std::memset(signature, 1, 64);
        size = 64;
        return true;
    }
    bool ws_open(xenon_live::Client&, const char*, const char*) override { return true; }
    bool ws_send(std::string_view) override { return true; }
    void ws_close() override {}
};

xenon_live::Config config() {
    xenon_live::Config config{"http://127.0.0.1:3078", "social.test", {}};
    xl_unhex(KEY, config.public_key.data(), config.public_key.size());
    return config;
}

struct Console {
    static constexpr std::uint32_t OVERLAPPED = 0x100, BUFFER = 0x1000, ARGUMENTS = 0x800;
    std::vector<std::uint8_t> memory = std::vector<std::uint8_t>(0x10000, 0xcc);
    Port port;
    xenon_live::Client client{config(), port};
    std::vector<std::string> kernel;
    std::string next_answer; // for calls that wait
    std::optional<xenon_live::XamBridge> bridge;

    Console() {
        xenon_live::XamConfig c;
        c.base = memory.data();
        c.title_id = TITLE;
        c.network_version = 3;
        c.set_event = [this](std::uint32_t handle, bool signaled) {
            kernel.push_back("event " + std::to_string(handle) + (signaled ? " set" : " reset"));
        };
        c.current_thread = [] { return 7u; };
        c.queue_apc = [this](std::uint32_t thread, std::uint32_t routine, std::uint32_t error, std::uint32_t length,
                             std::uint32_t overlapped) {
            kernel.push_back("apc " + std::to_string(thread) + " " + std::to_string(routine) + " " +
                             std::to_string(error) + " " + std::to_string(length) + " " + std::to_string(overlapped));
        };
        c.pump = [this] {
            if (!next_answer.empty() && !port.requests.empty()) {
                answer(200, next_answer);
            }
        };
        c.patience = std::chrono::milliseconds(50);
        c.current_session = [] {
            xenon_live::Session session;
            session.fill(0x5a);
            return session;
        };
        c.show_gamer_card = [this](std::uint64_t xuid) { kernel.push_back("card " + xenon_live::xuid_text(xuid)); };
        bridge.emplace(client, std::move(c));
    }

    void sign_in() {
        client.start();
        answer(200, R"({"nonce":"n1"})");
        answer(200, SIGNED_IN);
    }

    Request answer(int status, const std::string& body) {
        if (port.requests.empty()) {
            check(false, "a request to answer", __LINE__);
            return {};
        }
        Request request = port.requests.front();
        port.requests.pop_front();
        client.http_complete(request.id, status, body);
        return request;
    }

    std::uint64_t load(std::uint32_t address, int size) const {
        std::uint64_t value = 0;
        for (int i = 0; i < size; i++) {
            value = value << 8 | memory[address + static_cast<std::uint32_t>(i)];
        }
        return value;
    }
    std::uint32_t word(std::uint32_t address) const { return static_cast<std::uint32_t>(load(address, 4)); }
    void store(std::uint32_t address, std::uint64_t value, int size = 4) {
        for (int i = size - 1; i >= 0; i--, value >>= 8) {
            memory[address + static_cast<std::uint32_t>(i)] = static_cast<std::uint8_t>(value);
        }
    }
    std::string wide(std::uint32_t address) const {
        std::string text;
        for (; load(address, 2) != 0; address += 2) {
            text += static_cast<char>(load(address, 2));
        }
        return text;
    }
    std::uint32_t overlapped() {
        std::memset(&memory[OVERLAPPED], 0, 28);
        store(OVERLAPPED + 12, 11);
        store(OVERLAPPED + 16, 22);
        return OVERLAPPED;
    }
};

using Bridge = xenon_live::XamBridge;

void the_game_sees_who_plays() {
    Console console;
    Bridge& bridge = *console.bridge;
    EQUAL(bridge.XamUserGetXUID(0, 2, 0x200), Bridge::E_NO_USER);
    console.sign_in();
    EQUAL(bridge.XamUserGetXUID(0, 2, 0x200), Bridge::SUCCESS);
    EQUAL(console.load(0x200, 8), KEY_XUID);
    EQUAL(bridge.XamUserGetXUID(1, 2, 0x200), Bridge::E_NO_USER);
    EQUAL(bridge.XamUserGetXUID(4, 2, 0x200), Bridge::E_INVALID_ARGUMENT);
    EQUAL(bridge.XamUserGetName(0, 0x200, 4), Bridge::SUCCESS);
    EQUAL(std::string(reinterpret_cast<const char*>(&console.memory[0x200])), std::string("Alp"));
    EQUAL(static_cast<int>(console.memory[0x204]), 0xea); // what was there

    EQUAL(bridge.XamShowGamerCardUI(0, KEY_XUID), Bridge::SUCCESS);
    EQUAL(console.kernel.back(), std::string("card 0009698bea63dc44"));
    EQUAL(bridge.XamShowFriendsUI(0), Bridge::FUNCTION_FAILED);
}

void the_game_unlocks_achievements_offline() {
    Console console;
    console.store(Console::ARGUMENTS, 0);
    console.store(Console::ARGUMENTS + 4, 3);
    EQUAL(console.bridge->XUserWriteAchievements(1, Console::ARGUMENTS, console.overlapped()), Bridge::IO_PENDING);
    EQUAL(console.word(Console::OVERLAPPED), Bridge::SUCCESS);
    EQUAL(console.client.unlocks_waiting(), 1u);
    EQUAL(console.kernel.at(0), std::string("event 11 reset"));
    EQUAL(console.kernel.at(1), std::string("event 11 set"));
    EQUAL(console.kernel.at(2), std::string("apc 7 22 0 0 256"));
}

void the_game_enumerates_achievements() {
    Console console;
    Bridge& bridge = *console.bridge;
    console.sign_in();
    EQUAL(bridge.XUserCreateAchievementEnumerator(0, 0, 0, 0xffffffff, 0, 2, 0x200, 0x204), Bridge::SUCCESS);
    EQUAL(console.word(0x200), 1000u);
    const std::uint32_t handle = console.word(0x204);
    CHECK(bridge.owns(handle) && !bridge.owns(handle + 4));
    EQUAL(bridge.XamEnumerate(handle, 0, Console::BUFFER, 999, 0, 0), Bridge::INSUFFICIENT_BUFFER);
    EQUAL(bridge.XamEnumerate(handle, 0, Console::BUFFER, 1000, 0, console.overlapped()), Bridge::IO_PENDING);
    EQUAL(console.word(Console::OVERLAPPED), Bridge::IO_PENDING);
    console.answer(200, R"({"title_id":"58455042","achievements":[)"
                        R"({"id":1,"name":"Green Light","description":"Finish.","gamerscore":10,"unlocked_at":1800000000},)"
                        R"({"id":2,"name":"Clean Sheet","description":"d2","gamerscore":40,"unlocked_at":null},)"
                        R"({"id":3,"name":"World Tour","description":"d3","gamerscore":100,"unlocked_at":null}]})");
    EQUAL(console.word(Console::OVERLAPPED), Bridge::SUCCESS);
    EQUAL(console.word(Console::OVERLAPPED + 4), 2u);
    const std::uint32_t second = Console::BUFFER + 36;
    EQUAL(console.wide(console.word(Console::BUFFER + 4)), std::string("Green Light"));
    EQUAL(console.wide(console.word(Console::BUFFER + 8)), std::string("Finish."));
    EQUAL(console.word(Console::BUFFER + 20), 10u);
    const std::uint64_t filetime = std::uint64_t{console.word(Console::BUFFER + 28)} << 32 | console.word(Console::BUFFER + 24);
    EQUAL(filetime, (1800000000ull + 11644473600ull) * 10000000ull);
    EQUAL(console.word(Console::BUFFER + 32), 0x30000u);
    EQUAL(console.wide(console.word(second + 4)), std::string("Clean Sheet"));
    EQUAL(console.word(second + 32), 0u);
    EQUAL(static_cast<int>(console.memory[Console::BUFFER + 1000]), 0xcc);

    EQUAL(bridge.XamEnumerate(handle, 0, Console::BUFFER, 1000, 0x208, 0), Bridge::SUCCESS);
    EQUAL(console.word(0x208), 1u);
    EQUAL(bridge.XamEnumerate(handle, 0, Console::BUFFER, 1000, 0x208, 0), Bridge::NO_MORE_FILES);
    CHECK(bridge.CloseHandle(handle) && !bridge.CloseHandle(handle));
    EQUAL(bridge.XamEnumerate(handle, 0, Console::BUFFER, 1000, 0, 0), Bridge::INVALID_HANDLE);
}

void the_game_writes_and_reads_stats() {
    Console console;
    Bridge& bridge = *console.bridge;
    console.sign_in();
    // One view with a relative score, a double and a text.
    const std::uint32_t view = Console::ARGUMENTS, properties = view + 0x20;
    console.store(view, 5);
    console.store(view + 4, 3);
    console.store(view + 8, properties);
    console.store(properties, 0x10000001);
    console.memory[properties + 8] = 1;
    console.store(properties + 16, static_cast<std::uint32_t>(-12));
    console.store(properties + 24, 0x30000002);
    console.memory[properties + 32] = 3;
    console.store(properties + 40, 0x3ff8000000000001, 8); // 1.5 and a bit
    console.store(properties + 48, 0x40000003);
    console.memory[properties + 56] = 4;
    EQUAL(bridge.XSessionWriteStats(1, KEY_XUID, 1, view, console.overlapped()), Bridge::IO_PENDING);
    const Request written = console.answer(200, R"({"updated":true,"score":-12,"rank":1,"total_entries":1})");
    EQUAL(written.url, std::string("http://127.0.0.1:3078/v1/leaderboards/58455042/view.00000005"));
    const xl_json body = json(written.body.c_str());
    EQUAL(xl_json_int(xl_json_get(body, "score"), 0), -12);
    EQUAL(console.word(Console::OVERLAPPED), Bridge::SUCCESS);
    const xl_json stats = xl_json_get(body, "stats");
    const std::string kept(stats.data, stats.size);
    EQUAL(bridge.XSessionWriteStats(1, KEY_XUID + 1, 1, view, 0), Bridge::SUCCESS); // another's: not ours to write
    CHECK(console.port.requests.empty());

    // Two players and the columns 1, 2 and 9.
    const std::uint32_t xuids = 0x700, spec = 0x740, size = 0x6f0;
    console.store(xuids, KEY_XUID, 8);
    console.store(xuids + 8, KEY_XUID + 1, 8);
    console.store(spec, 5);
    console.store(spec + 4, 3);
    console.store(spec + 8, 1, 2);
    console.store(spec + 10, 2, 2);
    console.store(spec + 12, 9, 2);
    console.store(size, 0);
    const std::uint32_t needed = 8 + 16 + 2 * (48 + 3 * 24);
    EQUAL(bridge.XUserReadStats(0, 2, xuids, 1, spec, size, 0, 0), Bridge::INSUFFICIENT_BUFFER);
    EQUAL(console.word(size), needed);
    console.next_answer = R"({"mode":"best_high","total_entries":40,"entries":[{"rank":3,"xuid":"0009698bea63dc44",)"
                          R"("gamertag":"Alpha","friend_code":"RXCD-NVX5","score":-12,"updated_at":1,"stats":)" +
                          kept + "}]}";
    EQUAL(bridge.XUserReadStats(0, 2, xuids, 1, spec, size, Console::BUFFER, 0), Bridge::SUCCESS);
    EQUAL(console.word(Console::BUFFER), 1u);
    const std::uint32_t head = console.word(Console::BUFFER + 4);
    EQUAL(console.word(head), 5u);
    EQUAL(console.word(head + 4), 40u);
    EQUAL(console.word(head + 8), 2u);
    const std::uint32_t row = console.word(head + 12);
    EQUAL(console.load(row, 8), KEY_XUID);
    EQUAL(console.word(row + 8), 3u);
    EQUAL(static_cast<std::int64_t>(console.load(row + 16, 8)), -12);
    const std::uint32_t columns = console.word(row + 44);
    EQUAL(static_cast<int>(console.memory[columns + 8]), 1);
    EQUAL(static_cast<std::int32_t>(console.word(columns + 16)), -12);
    EQUAL(static_cast<int>(console.memory[columns + 24 + 8]), 3);
    EQUAL(console.load(columns + 24 + 16, 8), 0x3ff8000000000001u);
    EQUAL(static_cast<int>(console.memory[columns + 48 + 8]), 0xff);
    EQUAL(console.word(row + 48 + 8), 0u); // the other is not on it
    EQUAL(static_cast<int>(console.memory[Console::BUFFER + needed]), 0xcc);
}

void the_game_searches_sessions_and_invites() {
    Console console;
    Bridge& bridge = *console.bridge;
    console.sign_in();
    const std::uint32_t size = 0x6f0;
    console.store(size, 0x1000);
    CHECK(bridge.XSessionSearchEx(0, 0, 2, 2, 0, 0, 0, 0, size, Console::BUFFER, console.overlapped()) ==
          Bridge::IO_PENDING);
    const auto lobby = [](const char* host, int players, const char* join) {
        return std::string(R"({"lobby_id":"a","lobby_code":"QQQQ-QQQQ","host":{"xuid":")") + host +
               R"(","gamertag":"H","friend_code":"RXCD-NVX5"},"title_id":"58455042","network_version":3,"players":)" +
               std::to_string(players) + R"(,"max_players":8,"joinable":true,)" + join + "}";
    };
    const std::string session = "\"xsession_info\":\"" + std::string(120, '7') + "\"";
    const Request search = console.answer(
        200, R"({"lobbies":[)" + lobby("0009000000000001", 7, session.c_str()) + "," + // no room for two
                 lobby(KEY_XUID_TEXT, 1, session.c_str()) + "," +                      // one's own
                 lobby("0009000000000002", 1, R"("join_token":"x")") + "," +           // not one of the console's
                 lobby("0009000000000003", 3, session.c_str()) + "]}");
    CHECK(search.url.find("title_id=58455042") != std::string::npos);
    CHECK(search.url.find("network_version=3") != std::string::npos);
    EQUAL(console.word(Console::OVERLAPPED), Bridge::SUCCESS);
    EQUAL(console.word(Console::BUFFER), 1u);
    const std::uint32_t result = console.word(Console::BUFFER + 4);
    EQUAL(static_cast<int>(console.memory[result + 59]), 0x77);
    EQUAL(console.word(result + 60), 5u);
    EQUAL(console.word(result + 68), 3u);

    console.store(0x700, KEY_XUID + 1, 8);
    console.next_answer = R"({"sent":[],"refused":[]})";
    EQUAL(bridge.XInviteSend(0, 1, 0x700, 0, 0), Bridge::SUCCESS);
    console.next_answer.clear();
    EQUAL(bridge.XInviteSend(0, 1, 0x700, 0, 0), Bridge::FUNCTION_FAILED); // no answer in time
}

void what_is_read_back_from_the_server() {
    // A code that is typed loosely, with the letters that go astray.
    char code[XL_CODE_TEXT];
    CHECK(xl_code_normalize("oIL0-00O0", code));
    EQUAL(std::string(code), std::string("0110-0000"));
    // Whitespace is of no moment, and what is said twice.
    CHECK(xl_code_normalize("  rxcd -  nvx5 ", code));
    EQUAL(std::string(code), std::string("RXCD-NVX5"));
    CHECK(xl_code_normalize("RXCD-NVX5", code));
    EQUAL(std::string(code), std::string("RXCD-NVX5"));
    // What is too short, too long, or of a letter that is not there.
    CHECK(!xl_code_normalize("", code) && !xl_code_normalize("A", code) &&
          !xl_code_normalize("RXCD NVX5 RXCD NVX5", code));

    // A depth of thirty-two is read: of many more there is no reading.
    CHECK(json(std::string(32, '[').append(std::string(32, ']')).c_str()).data != nullptr);
    CHECK(json(std::string(5000, '[').append(std::string(5000, ']')).c_str()).data == nullptr);

    // A score that is read back whole, and one that is cut off in the middle.
    const std::string whole =
        R"({"xuid":"0009698bea63dc44","gamertag":"Alpha","friend_code":"RXCD-NVX5","avatar_id":7,)"
        R"("score":9000,"updated_at":1800000000,"rank":2,"stats":"{\"drift_best\":1234}"})";
    xl_score score;
    CHECK(xl_read_score(json(whole.c_str()), &score));
    EQUAL(score.score, 9000);
    EQUAL(score.rank, 2);
    CHECK(std::string(score.stats) == R"("{\"drift_best\":1234}")");
    CHECK(std::string(score.friend_code) == std::string("RXCD-NVX5"));
    // What a server tells of a score with no number is not read at all.
    CHECK(!xl_read_score(json(R"({"xuid":"0009698bea63dc44","score":"many"})"), &score));
    CHECK(!xl_read_score(json(R"({"score":9000})"), &score));
    // A gamertag that is longer than the field is put out of it: the rest of
    // the score is still read.
    std::string long_tag = R"({"xuid":"0009698bea63dc44","gamertag":")" + std::string(15, 'x') + R"(",)"
                           R"("friend_code":"RXCD-NVX5","score":1})";
    CHECK(xl_read_score(json(long_tag.c_str()), &score));
    EQUAL(std::string(score.gamertag), std::string(15, 'x'));
    long_tag = R"({"xuid":"0009698bea63dc44","gamertag":")" + std::string(16, 'x') + R"(",)"
               R"("friend_code":"RXCD-NVX5","score":1})";
    CHECK(xl_read_score(json(long_tag.c_str()), &score));
    CHECK(std::strlen(score.gamertag) < 16);
}

void a_late_answer_leaves_the_guest_alone() {
    Console console;
    console.sign_in();
    console.store(0x6f0, 0x1000);
    EQUAL(console.bridge->XSessionSearchEx(0, 0, 2, 1, 0, 0, 0, 0, 0x6f0, Console::BUFFER, 0), Bridge::FUNCTION_FAILED);
    CHECK(console.bridge->XSessionSearchEx(0, 0, 2, 1, 0, 0, 0, 0, 0x6f0, Console::BUFFER, console.overlapped()) ==
          Bridge::IO_PENDING);
    console.bridge.reset();
    const std::vector<std::uint8_t> before = console.memory;
    console.answer(200, R"({"lobbies":[]})");
    console.answer(200, R"({"lobbies":[]})");
    CHECK(console.memory == before);
}

} // namespace

int main() {
    const struct {
        const char* name;
        void (*run)();
    } tests[] = {
#define TEST(name) {#name, name}
        TEST(json_is_read_strictly),
        TEST(identifiers_are_those_of_the_server),
        TEST(a_client_signs_in_and_sends_what_waited),
        TEST(sign_in_is_tried_again_only_if_that_can_help),
        TEST(a_token_is_renewed_before_it_ends_and_when_it_is_refused),
        TEST(every_request_is_answered_once),
        TEST(presence_is_sent_again_after_a_reconnect),
        TEST(unlocks_survive_being_offline_and_a_restart),
        TEST(a_lobby_is_kept_alive),
        TEST(a_device_is_linked_with_the_account_of_another),
        TEST(what_goes_into_a_path_or_a_body_is_escaped),
        TEST(a_save_comes_back_as_it_went),
        TEST(players_and_lobbies_are_read),
        TEST(what_is_read_back_from_the_server),
        TEST(the_game_sees_who_plays),
        TEST(the_game_unlocks_achievements_offline),
        TEST(the_game_enumerates_achievements),
        TEST(the_game_writes_and_reads_stats),
        TEST(the_game_searches_sessions_and_invites),
        TEST(a_late_answer_leaves_the_guest_alone),
    };
    int failed = 0;
    for (const auto& test : tests) {
        const int before = failures;
        test.run();
        std::printf("%s %s\n", failures == before ? "ok    " : "FAILED", test.name);
        failed += failures != before;
    }
    std::printf("%zu passed, %d failed\n", std::size(tests) - static_cast<std::size_t>(failed), failed);
    return failed == 0 ? 0 : 1;
}
