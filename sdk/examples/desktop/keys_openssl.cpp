#include "keys.hpp"

#include <openssl/core_names.h>
#include <openssl/evp.h>
#include <openssl/pem.h>
#include <openssl/rand.h>

namespace example {

namespace {

struct Free {
    void operator()(EVP_PKEY* p) const { EVP_PKEY_free(p); }
    void operator()(EVP_MD_CTX* p) const { EVP_MD_CTX_free(p); }
    void operator()(EVP_CIPHER_CTX* p) const { EVP_CIPHER_CTX_free(p); }
    void operator()(BIO* p) const { BIO_free(p); }
};
template <class T>
using Owned = std::unique_ptr<T, Free>;

} // namespace

PlayerKey::PlayerKey(const std::filesystem::path& file) : key_(nullptr) {
    if (const std::string pem = read_file(file); !pem.empty()) {
        const Owned<BIO> bio(BIO_new_mem_buf(pem.data(), static_cast<int>(pem.size())));
        key_ = PEM_read_bio_PrivateKey(bio.get(), nullptr, nullptr, nullptr);
        if (key_ == nullptr) { // not replaced by a new one: that would be another account
            throw std::runtime_error("not a key: " + file.string());
        }
        return;
    }
    Owned<EVP_PKEY> key(EVP_EC_gen("P-256"));
    const Owned<BIO> bio(BIO_new(BIO_s_mem()));
    if (!key || PEM_write_bio_PrivateKey(bio.get(), key.get(), nullptr, nullptr, 0, nullptr, nullptr) != 1) {
        throw std::runtime_error("cannot make a key");
    }
    char* pem = nullptr;
    const long size = BIO_get_mem_data(bio.get(), &pem);
    write_file(file, {pem, static_cast<std::size_t>(size)});
    key_ = key.release();
}

PlayerKey::~PlayerKey() {
    EVP_PKEY_free(static_cast<EVP_PKEY*>(key_));
}

xenon_live::PublicKey PlayerKey::public_key() const {
    xenon_live::PublicKey out{};
    std::size_t size = 0;
    if (EVP_PKEY_get_octet_string_param(static_cast<EVP_PKEY*>(key_), OSSL_PKEY_PARAM_PUB_KEY, out.data(), out.size(),
                                        &size) != 1 ||
        size != out.size()) {
        throw std::runtime_error("not a P-256 key");
    }
    return out;
}

bool PlayerKey::sign(std::span<const std::uint8_t> message, std::uint8_t (&signature)[XL_SIGNATURE_MAX],
                     std::size_t& size) const {
    const Owned<EVP_MD_CTX> context(EVP_MD_CTX_new());
    size = sizeof signature;
    return EVP_DigestSignInit(context.get(), nullptr, EVP_sha256(), nullptr, static_cast<EVP_PKEY*>(key_)) == 1 &&
           EVP_DigestSign(context.get(), signature, &size, message.data(), message.size()) == 1;
}

std::vector<std::uint8_t> encrypt(const SaveKey& key, SaveNonce& nonce, std::span<const std::uint8_t> save) {
    random(nonce.data(), nonce.size());
    std::vector<std::uint8_t> out(save.size() + 16);
    const Owned<EVP_CIPHER_CTX> context(EVP_CIPHER_CTX_new());
    int size = 0;
    int rest = 0;
    if (EVP_EncryptInit_ex(context.get(), EVP_aes_256_gcm(), nullptr, key.data(), nonce.data()) != 1 ||
        EVP_EncryptUpdate(context.get(), out.data(), &size, save.data(), static_cast<int>(save.size())) != 1 ||
        EVP_EncryptFinal_ex(context.get(), out.data() + size, &rest) != 1 ||
        EVP_CIPHER_CTX_ctrl(context.get(), EVP_CTRL_GCM_GET_TAG, 16, out.data() + save.size()) != 1) {
        throw std::runtime_error("cannot encrypt");
    }
    return out;
}

std::optional<std::vector<std::uint8_t>> decrypt(const SaveKey& key, std::span<const std::uint8_t> nonce,
                                                 std::span<const std::uint8_t> data) {
    if (nonce.size() != SaveNonce{}.size() || data.size() < 16) {
        return std::nullopt;
    }
    std::vector<std::uint8_t> out(data.size()); // as long as the ciphertext, so that data() is never null
    std::array<std::uint8_t, 16> tag;
    std::memcpy(tag.data(), data.data() + data.size() - 16, 16);
    const Owned<EVP_CIPHER_CTX> context(EVP_CIPHER_CTX_new());
    int size = 0;
    int rest = 0;
    if (EVP_DecryptInit_ex(context.get(), EVP_aes_256_gcm(), nullptr, key.data(), nonce.data()) != 1 ||
        EVP_DecryptUpdate(context.get(), out.data(), &size, data.data(), static_cast<int>(data.size() - 16)) != 1 ||
        EVP_CIPHER_CTX_ctrl(context.get(), EVP_CTRL_GCM_SET_TAG, 16, tag.data()) != 1 ||
        EVP_DecryptFinal_ex(context.get(), out.data() + size, &rest) != 1) {
        return std::nullopt;
    }
    out.resize(data.size() - 16);
    return out;
}

void random(std::uint8_t* out, std::size_t size) {
    if (RAND_bytes(out, static_cast<int>(size)) != 1) {
        throw std::runtime_error("no random numbers");
    }
}

std::array<std::uint8_t, 20> sha1(std::string_view text) {
    std::array<std::uint8_t, 20> out{};
    if (EVP_Digest(text.data(), text.size(), out.data(), nullptr, EVP_sha1(), nullptr) != 1) {
        throw std::runtime_error("no SHA-1");
    }
    return out;
}

} // namespace example
