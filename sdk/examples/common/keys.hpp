// What the curl transport needs of a cryptographic library: keys_openssl.cpp on a PC, keys_mbedtls.cpp of sdk/switch on a Switch.
#pragma once

#include "xenon_live.hpp"

#include <filesystem>

namespace example {

// The player's identity: a P-256 key in a file only the player can read. Losing it is losing the account,
// unless another device is linked with it.
class PlayerKey {
public:
    explicit PlayerKey(const std::filesystem::path& file); // made if there is none
    ~PlayerKey();
    PlayerKey(const PlayerKey&) = delete;
    PlayerKey& operator=(const PlayerKey&) = delete;

    xenon_live::PublicKey public_key() const;
    bool sign(std::span<const std::uint8_t> message, std::uint8_t (&signature)[XL_SIGNATURE_MAX],
              std::size_t& size) const;

private:
    void* key_; // the library's
};

// AES-256-GCM, the tag after the text. The key never goes to the server; to have the saves on two devices, the
// player takes it there.
using SaveKey = std::array<std::uint8_t, 32>;
using SaveNonce = std::array<std::uint8_t, 12>;
SaveKey save_key(const std::filesystem::path& file); // made if there is none
std::vector<std::uint8_t> encrypt(const SaveKey& key, SaveNonce& nonce, std::span<const std::uint8_t> save);
std::optional<std::vector<std::uint8_t>> decrypt(const SaveKey& key, std::span<const std::uint8_t> nonce,
                                                 std::span<const std::uint8_t> data);

void random(std::uint8_t* out, std::size_t size);
std::array<std::uint8_t, 20> sha1(std::string_view text); // only for the handshake of the WebSocket

// "" if there is no such file.
std::string read_file(const std::filesystem::path& file);
// Written next to it and moved, so that a crash leaves the old one or the new one.
void write_file(const std::filesystem::path& file, std::string_view data);

} // namespace example
