#include "android_transport.hpp"

#include <fstream>
#include <iterator>

namespace xenon_live {

namespace {

// The environment of this thread, which is attached for the length of a call if it was not.
class Env {
public:
    explicit Env(JavaVM* vm) : vm_(vm) {
        if (vm->GetEnv(reinterpret_cast<void**>(&env_), JNI_VERSION_1_6) == JNI_EDETACHED) {
            attached_ = vm->AttachCurrentThread(&env_, nullptr) == JNI_OK;
            if (!attached_) {
                throw std::runtime_error("no JNI environment");
            }
        }
        env_->PushLocalFrame(16);
    }
    ~Env() {
        env_->PopLocalFrame(nullptr);
        if (attached_) {
            vm_->DetachCurrentThread();
        }
    }
    Env(const Env&) = delete;
    Env& operator=(const Env&) = delete;
    JNIEnv* operator->() const { return env_; }

    // True if the last call threw. No call may follow with an exception pending.
    bool threw() const {
        if (!env_->ExceptionCheck()) {
            return false;
        }
        env_->ExceptionDescribe();
        env_->ExceptionClear();
        return true;
    }

    jbyteArray bytes(const void* data, std::size_t size) const {
        jbyteArray array = env_->NewByteArray(static_cast<jsize>(size));
        if (array != nullptr) {
            env_->SetByteArrayRegion(array, 0, static_cast<jsize>(size), static_cast<const jbyte*>(data));
        }
        return array;
    }

private:
    JavaVM* vm_;
    JNIEnv* env_ = nullptr;
    bool attached_ = false;
};

std::string text_of(JNIEnv* env, jbyteArray array) {
    std::string out(static_cast<std::size_t>(env->GetArrayLength(array)), '\0');
    env->GetByteArrayRegion(array, 0, static_cast<jsize>(out.size()), reinterpret_cast<jbyte*>(out.data()));
    return out;
}

} // namespace

AndroidTransport::AndroidTransport(JNIEnv* env, jobject platform, std::filesystem::path folder)
    : folder_(std::move(folder)) {
    env->GetJavaVM(&vm_);
    const jclass type = env->GetObjectClass(platform); // FindClass does not know the app's classes on every thread
    const auto method = [&](const char* name, const char* signature) {
        const jmethodID id = env->GetMethodID(type, name, signature);
        if (id == nullptr) { // the exception stays for the caller in Java
            throw std::runtime_error(std::string("XenonLivePlatform has no ") + name);
        }
        return id;
    };
    attach_ = method("attach", "(J)V");
    detach_ = method("detach", "()V");
    public_key_ = method("publicKey", "()[B");
    sign_ = method("sign", "([B)[B");
    send_ = method("send", "(ILjava/lang/String;Ljava/lang/String;Ljava/lang/String;[B)V");
    open_socket_ = method("openSocket", "(JLjava/lang/String;Ljava/lang/String;)V");
    send_text_ = method("sendText", "([B)Z");
    close_socket_ = method("closeSocket", "()V");

    const JNINativeMethod natives[] = {
        {"nativeAnswer", "(JII[B)V", reinterpret_cast<void*>(&on_answer)},
        {"nativeText", "(JJ[B)V", reinterpret_cast<void*>(&on_text)},
        {"nativeClosed", "(JJI)V", reinterpret_cast<void*>(&on_closed)},
    };
    if (env->RegisterNatives(type, natives, static_cast<jint>(std::size(natives))) != JNI_OK) {
        throw std::runtime_error("XenonLivePlatform has other native methods");
    }
    env->DeleteLocalRef(type);
    platform_ = env->NewGlobalRef(platform);
    env->CallVoidMethod(platform_, attach_, reinterpret_cast<jlong>(this));
}

AndroidTransport::~AndroidTransport() {
    const Env env(vm_);
    env->CallVoidMethod(platform_, detach_); // after it nothing comes any more
    env.threw();
    env->DeleteGlobalRef(platform_);
}

PublicKey AndroidTransport::public_key() {
    const Env env(vm_);
    const auto key = static_cast<jbyteArray>(env->CallObjectMethod(platform_, public_key_));
    PublicKey out{};
    if (env.threw() || env->GetArrayLength(key) != static_cast<jsize>(out.size())) {
        throw std::runtime_error("no key");
    }
    env->GetByteArrayRegion(key, 0, static_cast<jsize>(out.size()), reinterpret_cast<jbyte*>(out.data()));
    return out;
}

bool AndroidTransport::sign(std::span<const std::uint8_t> message, std::uint8_t (&signature)[XL_SIGNATURE_MAX],
                            std::size_t& size) {
    const Env env(vm_);
    const auto made =
        static_cast<jbyteArray>(env->CallObjectMethod(platform_, sign_, env.bytes(message.data(), message.size())));
    if (env.threw() || env->GetArrayLength(made) > XL_SIGNATURE_MAX) {
        return false;
    }
    const jsize length = env->GetArrayLength(made);
    env->GetByteArrayRegion(made, 0, length, reinterpret_cast<jbyte*>(signature));
    size = static_cast<std::size_t>(length);
    return true;
}

bool AndroidTransport::http_send(Client&, std::uint32_t id, const xl_http_request& request) {
    const Env env(vm_);
    // What goes into a String here is ASCII; bodies are UTF-8, which NewStringUTF does not take.
    env->CallVoidMethod(platform_, send_, static_cast<jint>(id), env->NewStringUTF(request.method),
                        env->NewStringUTF(request.url),
                        request.authorization ? env->NewStringUTF(request.authorization) : nullptr,
                        request.body ? env.bytes(request.body, request.body_size) : nullptr);
    return !env.threw();
}

bool AndroidTransport::ws_open(Client&, const char* url, const char* authorization) {
    const Env env(vm_);
    env->CallVoidMethod(platform_, open_socket_, static_cast<jlong>(++socket_), env->NewStringUTF(url),
                        env->NewStringUTF(authorization));
    return !env.threw();
}

bool AndroidTransport::ws_send(std::string_view text) {
    const Env env(vm_);
    const jboolean sent = env->CallBooleanMethod(platform_, send_text_, env.bytes(text.data(), text.size()));
    return !env.threw() && sent == JNI_TRUE;
}

void AndroidTransport::ws_close() {
    ++socket_;
    const Env env(vm_);
    env->CallVoidMethod(platform_, close_socket_);
    env.threw();
}

// ---- what arrives, on threads of OkHttp ----

void AndroidTransport::post(Mail mail) {
    const std::lock_guard lock(mutex_);
    mail_.push_back(std::move(mail));
}

void AndroidTransport::on_answer(JNIEnv* env, jobject, jlong self, jint id, jint status, jbyteArray body) {
    reinterpret_cast<AndroidTransport*>(self)->post({Mail::Answer, id, status, text_of(env, body)});
}

void AndroidTransport::on_text(JNIEnv* env, jobject, jlong self, jlong socket, jbyteArray text) {
    reinterpret_cast<AndroidTransport*>(self)->post({Mail::Text, socket, 0, text_of(env, text)});
}

void AndroidTransport::on_closed(JNIEnv*, jobject, jlong self, jlong socket, jint status) {
    reinterpret_cast<AndroidTransport*>(self)->post({Mail::Closed, socket, status, {}});
}

void AndroidTransport::pump(Client& client) {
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

// ---- the unlock queue: a file of the app, which no other app can read ----

void AndroidTransport::save_queue(std::span<const std::uint8_t> data) {
    const std::filesystem::path fresh = folder_ / "xenon-live-unlocks.new";
    std::ofstream out(fresh, std::ios::binary | std::ios::trunc);
    out.write(reinterpret_cast<const char*>(data.data()), static_cast<std::streamsize>(data.size()));
    out.close();
    if (out) { // moved, so that a crash leaves the old one or the new one
        std::error_code ignored;
        std::filesystem::rename(fresh, folder_ / "xenon-live-unlocks", ignored);
    }
}

std::size_t AndroidTransport::load_queue(std::span<std::uint8_t> data) {
    std::ifstream in(folder_ / "xenon-live-unlocks", std::ios::binary);
    in.read(reinterpret_cast<char*>(data.data()), static_cast<std::streamsize>(data.size()));
    return static_cast<std::size_t>(in.gcount());
}

} // namespace xenon_live
