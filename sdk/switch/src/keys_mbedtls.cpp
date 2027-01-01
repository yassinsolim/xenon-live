#include "keys.hpp"

#define MBEDTLS_ALLOW_PRIVATE_ACCESS // the group and the point of a key, in mbedTLS 3
#include <mbedtls/ecdsa.h>
#include <mbedtls/ecp.h>
#include <mbedtls/gcm.h>
#include <mbedtls/pk.h>
#include <mbedtls/sha1.h>
#include <mbedtls/sha256.h>
#include <mbedtls/version.h>
#include <switch.h>

namespace example {

namespace {

int console_random(void*, unsigned char* out, std::size_t size) {
    randomGet(out, size);
    return 0;
}

mbedtls_pk_context* pk(void* key) {
    return static_cast<mbedtls_pk_context*>(key);
}

// devkitPro has mbedTLS 2.28, others have 3.
#if MBEDTLS_VERSION_MAJOR >= 3
int parse_key(mbedtls_pk_context* key, const std::uint8_t* pem, std::size_t size) {
    return mbedtls_pk_parse_key(key, pem, size, nullptr, 0, console_random, nullptr);
}

int sign_hash(mbedtls_pk_context* key, const std::uint8_t (&hash)[32], std::uint8_t (&der)[MBEDTLS_ECDSA_MAX_LEN],
              std::size_t& size) {
    return mbedtls_pk_sign(key, MBEDTLS_MD_SHA256, hash, sizeof hash, der, sizeof der, &size, console_random, nullptr);
}

constexpr auto sha256_of = mbedtls_sha256;
constexpr auto sha1_of = mbedtls_sha1;
#else
int parse_key(mbedtls_pk_context* key, const std::uint8_t* pem, std::size_t size) {
    return mbedtls_pk_parse_key(key, pem, size, nullptr, 0);
}

int sign_hash(mbedtls_pk_context* key, const std::uint8_t (&hash)[32], std::uint8_t (&der)[MBEDTLS_ECDSA_MAX_LEN],
              std::size_t& size) {
    return mbedtls_pk_sign(key, MBEDTLS_MD_SHA256, hash, sizeof hash, der, &size, console_random, nullptr);
}

constexpr auto sha256_of = mbedtls_sha256_ret;
constexpr auto sha1_of = mbedtls_sha1_ret;
#endif

struct Gcm {
    explicit Gcm(const SaveKey& key) {
        mbedtls_gcm_init(&context);
        if (mbedtls_gcm_setkey(&context, MBEDTLS_CIPHER_ID_AES, key.data(), 256) != 0) {
            throw std::runtime_error("no AES");
        }
    }
    ~Gcm() { mbedtls_gcm_free(&context); }
    mbedtls_gcm_context context;
};

} // namespace

PlayerKey::PlayerKey(const std::filesystem::path& file) : key_(new mbedtls_pk_context) {
    mbedtls_pk_init(pk(key_));
    if (const std::string pem = read_file(file); !pem.empty()) {
        // The size counts the terminating zero.
        if (parse_key(pk(key_), reinterpret_cast<const std::uint8_t*>(pem.c_str()), pem.size() + 1) != 0) {
            // Not replaced by a new one: that would be another account.
            throw std::runtime_error("not a key: " + file.string());
        }
        return;
    }
    char pem[512];
    if (mbedtls_pk_setup(pk(key_), mbedtls_pk_info_from_type(MBEDTLS_PK_ECKEY)) != 0 ||
        mbedtls_ecp_gen_key(MBEDTLS_ECP_DP_SECP256R1, mbedtls_pk_ec(*pk(key_)), console_random, nullptr) != 0 ||
        mbedtls_pk_write_key_pem(pk(key_), reinterpret_cast<std::uint8_t*>(pem), sizeof pem) != 0) {
        throw std::runtime_error("cannot make a key");
    }
    write_file(file, pem);
}

PlayerKey::~PlayerKey() {
    mbedtls_pk_free(pk(key_));
    delete pk(key_);
}

xenon_live::PublicKey PlayerKey::public_key() const {
    xenon_live::PublicKey out{};
    std::size_t size = 0;
    const mbedtls_ecp_keypair* pair = mbedtls_pk_ec(*pk(key_));
    if (mbedtls_ecp_point_write_binary(&pair->grp, &pair->Q, MBEDTLS_ECP_PF_UNCOMPRESSED, &size, out.data(),
                                       out.size()) != 0 ||
        size != out.size()) {
        throw std::runtime_error("not a P-256 key");
    }
    return out;
}

bool PlayerKey::sign(std::span<const std::uint8_t> message, std::uint8_t (&signature)[XL_SIGNATURE_MAX],
                     std::size_t& size) const {
    std::uint8_t hash[32];
    std::uint8_t der[MBEDTLS_ECDSA_MAX_LEN];
    if (sha256_of(message.data(), message.size(), hash, 0) != 0 || sign_hash(pk(key_), hash, der, size) != 0 ||
        size > sizeof signature) {
        return false;
    }
    std::memcpy(signature, der, size);
    return true;
}

std::vector<std::uint8_t> encrypt(const SaveKey& key, SaveNonce& nonce, std::span<const std::uint8_t> save) {
    random(nonce.data(), nonce.size());
    std::vector<std::uint8_t> out(save.size() + 16);
    Gcm gcm(key);
    if (mbedtls_gcm_crypt_and_tag(&gcm.context, MBEDTLS_GCM_ENCRYPT, save.size(), nonce.data(), nonce.size(), nullptr,
                                  0, save.data(), out.data(), 16, out.data() + save.size()) != 0) {
        throw std::runtime_error("cannot encrypt");
    }
    return out;
}

std::optional<std::vector<std::uint8_t>> decrypt(const SaveKey& key, std::span<const std::uint8_t> nonce,
                                                 std::span<const std::uint8_t> data) {
    if (nonce.size() != SaveNonce{}.size() || data.size() < 16) {
        return std::nullopt;
    }
    const std::size_t size = data.size() - 16;
    std::vector<std::uint8_t> out(data.size()); // as long as the ciphertext, so that data() is never null
    Gcm gcm(key);
    if (mbedtls_gcm_auth_decrypt(&gcm.context, size, nonce.data(), nonce.size(), nullptr, 0, data.data() + size, 16,
                                 data.data(), out.data()) != 0) {
        return std::nullopt;
    }
    out.resize(size);
    return out;
}

void random(std::uint8_t* out, std::size_t size) {
    randomGet(out, size);
}

std::array<std::uint8_t, 20> sha1(std::string_view text) {
    std::array<std::uint8_t, 20> out{};
    if (sha1_of(reinterpret_cast<const std::uint8_t*>(text.data()), text.size(), out.data()) != 0) {
        throw std::runtime_error("no SHA-1");
    }
    return out;
}

} // namespace example
