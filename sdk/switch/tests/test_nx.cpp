// The Switch adapter on a PC: real files, real mbedTLS and curl, and a console that is played by host/switch.h.
#include "xenon_live_nx.hpp"

#include <cstdio>
#define MBEDTLS_ALLOW_PRIVATE_ACCESS // as in keys_mbedtls.cpp
#include <mbedtls/ecdsa.h>
#include <mbedtls/sha256.h>
#include <mbedtls/version.h>
#include <switch.h>

namespace {

int failed = 0;

#define CHECK(what)                                                                                                    \
    do {                                                                                                               \
        if (!(what)) {                                                                                                 \
            std::printf("%s:%d: %s\n", __FILE__, __LINE__, #what);                                                     \
            failed++;                                                                                                  \
        }                                                                                                              \
    } while (false)

struct Folder {
    Folder() : path(std::filesystem::temp_directory_path() / "xenon-live-test-nx") {
        std::filesystem::remove_all(path);
        std::filesystem::create_directories(path);
    }
    ~Folder() { std::filesystem::remove_all(path); }
    std::filesystem::path path;
};

#if MBEDTLS_VERSION_MAJOR >= 3
constexpr auto sha256_of = mbedtls_sha256;
#else
constexpr auto sha256_of = mbedtls_sha256_ret;
#endif

bool verifies(const xenon_live::PublicKey& key, std::string_view text, std::span<const std::uint8_t> signature) {
    std::uint8_t hash[32];
    mbedtls_ecdsa_context context;
    mbedtls_ecdsa_init(&context);
    const bool good =
        sha256_of(reinterpret_cast<const std::uint8_t*>(text.data()), text.size(), hash, 0) == 0 &&
        mbedtls_ecp_group_load(&context.grp, MBEDTLS_ECP_DP_SECP256R1) == 0 &&
        mbedtls_ecp_point_read_binary(&context.grp, &context.Q, key.data(), key.size()) == 0 &&
        mbedtls_ecdsa_read_signature(&context, hash, sizeof hash, signature.data(), signature.size()) == 0;
    mbedtls_ecdsa_free(&context);
    return good;
}

void test_key() {
    const Folder folder;
    const auto file = folder.path / "player.pem";
    const xenon_live::PublicKey first = example::PlayerKey(file).public_key();
    const example::PlayerKey again(file);
    CHECK(again.public_key() == first); // the same account after a restart

    const std::string_view text = "xenon-live-auth-v1";
    std::uint8_t signature[XL_SIGNATURE_MAX];
    std::size_t size = 0;
    CHECK(again.sign({reinterpret_cast<const std::uint8_t*>(text.data()), text.size()}, signature, size));
    CHECK(verifies(first, text, {signature, size}));
    CHECK(!verifies(first, "xenon-live-auth-v2", {signature, size}));

    example::write_file(file, "broken");
    bool thrown = false;
    try {
        const example::PlayerKey broken(file);
    } catch (const std::exception&) {
        thrown = true;
    }
    CHECK(thrown && example::read_file(file) == "broken"); // and no new account in its place
}

void test_saves() {
    // AES-256-GCM, test case 14 of the specification, which the Swift tests have as well.
    constexpr std::array<std::uint8_t, 32> KNOWN = {
        0xce, 0xa7, 0x40, 0x3d, 0x4d, 0x60, 0x6b, 0x6e, 0x07, 0x4e, 0xc5, 0xd3, 0xba, 0xf3, 0x9d, 0x18,
        0xd0, 0xd1, 0xc8, 0xa7, 0x99, 0x99, 0x6b, 0xf0, 0x26, 0x5b, 0x98, 0xb5, 0xd4, 0x8a, 0xb9, 0x19,
    };
    CHECK(example::decrypt({}, example::SaveNonce{}, KNOWN) == std::vector<std::uint8_t>(16));

    const Folder folder;
    const example::SaveKey key = example::save_key(folder.path / "saves.key");
    CHECK(example::save_key(folder.path / "saves.key") == key);
    const std::vector<std::uint8_t> save = {1, 2, 3};
    example::SaveNonce nonce;
    std::vector<std::uint8_t> data = example::encrypt(key, nonce, save);
    CHECK(example::decrypt(key, nonce, data) == save);
    data[0] ^= 1;
    CHECK(!example::decrypt(key, nonce, data));
}

void test_services() {
    {
        const xenon_live::nx::Services ours;
        CHECK(host::sockets == 1 && host::network == 1 && ours.online());
        host::airplane = true;
        CHECK(!ours.online());
        host::airplane = false;
    }
    CHECK(host::sockets == 0 && host::network == 0);

    CHECK(R_SUCCEEDED(socketInitializeDefault())); // the port's own
    { const xenon_live::nx::Services ours; }
    CHECK(host::sockets == 1);
    socketExit();
}

void test_airplane_mode() {
    const Folder folder;
    int failures = 0;
    const auto count = [&failures](const xl_event& event) { failures += event.type == XL_EVENT_SIGN_IN_FAILED; };
    // Nothing listens there, so that an attempt to sign in shows as a failure.
    const xenon_live::nx::Options options{"http://127.0.0.1:9", "social.test", folder.path / "new" / "folder"};
    const auto run = [](xenon_live::nx::Live& live, int& until) {
        for (int i = 0; i < 300 && until == 0; i++) {
            live.update();
            std::this_thread::sleep_for(std::chrono::milliseconds(10));
        }
    };
    {
        host::airplane = true;
        xenon_live::nx::Live live(options, count);
        CHECK(live.client().unlock(0x58455042, 1) == XL_OK);
        run(live, failures);
        CHECK(failures == 0);
        host::airplane = false;
        run(live, failures);
        CHECK(failures > 0);
    }
    xenon_live::nx::Live later(options);
    CHECK(later.client().unlocks_waiting() == 1); // over the restart
}

} // namespace

int main() {
    test_key();
    test_saves();
    test_services();
    test_airplane_mode();
    std::puts(failed == 0 ? "all passed" : "FAILED");
    return failed == 0 ? 0 : 1;
}
