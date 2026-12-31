// What Android lends to android_transport.cpp: a key in the Keystore, and HTTP and a WebSocket with
// OkHttp 4 (implementation "com.squareup.okhttp3:okhttp:4.12.0"). Needs android.permission.INTERNET.
package org.xenonlive.sdk

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import okhttp3.Call
import okhttp3.Callback
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import java.io.IOException
import java.math.BigInteger
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.PrivateKey
import java.security.Signature
import java.security.interfaces.ECPublicKey
import java.security.spec.ECGenParameterSpec
import java.util.concurrent.TimeUnit

/** Give it to the constructor of `xenon_live::AndroidTransport`, which calls the functions below. */
class XenonLivePlatform {
    private val http = OkHttpClient.Builder()
        .followRedirects(false)
        .callTimeout(30, TimeUnit.SECONDS)
        .build()

    // A socket whose ping is not answered is closed: how a phone notices that it changed networks.
    private val sockets = http.newBuilder()
        .callTimeout(0, TimeUnit.SECONDS)
        .readTimeout(0, TimeUnit.SECONDS)
        .pingInterval(30, TimeUnit.SECONDS)
        .build()

    // The C++ object. 0 once it is gone: OkHttp's threads may still have something to say then.
    private var transport = 0L
    private var socket: WebSocket? = null

    private external fun nativeAnswer(transport: Long, id: Int, status: Int, body: ByteArray)
    private external fun nativeText(transport: Long, socket: Long, text: ByteArray)
    private external fun nativeClosed(transport: Long, socket: Long, status: Int)

    // ---- called by android_transport.cpp ----

    @Synchronized
    fun attach(transport: Long) {
        this.transport = transport
    }

    @Synchronized
    fun detach() {
        transport = 0
        socket?.close(1000, null)
        socket = null
        http.dispatcher.cancelAll()
    }

    /** The uncompressed point of the player's key, made on first use. It never leaves the Keystore. */
    fun publicKey(): ByteArray {
        val store = keyStore()
        if (!store.containsAlias(ALIAS)) {
            val generator = KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, STORE)
            generator.initialize(
                KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_SIGN)
                    .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
                    .setDigests(KeyProperties.DIGEST_SHA256)
                    .build(),
            )
            generator.generateKeyPair()
        }
        val point = (store.getCertificate(ALIAS).publicKey as ECPublicKey).w
        return byteArrayOf(4) + bytes32(point.affineX) + bytes32(point.affineY)
    }

    fun sign(message: ByteArray): ByteArray = Signature.getInstance("SHA256withECDSA").run {
        initSign(keyStore().getKey(ALIAS, null) as PrivateKey)
        update(message)
        sign() // DER, which the server takes as well
    }

    fun send(id: Int, method: String, url: String, authorization: String?, body: ByteArray?) {
        val content = body?.toRequestBody(JSON) ?: if (method in NEEDS_BODY) ByteArray(0).toRequestBody() else null
        val request = Request.Builder().url(url).method(method, content)
        authorization?.let { request.header("Authorization", it) }
        http.newCall(request.build()).enqueue(object : Callback {
            override fun onFailure(call: Call, e: IOException) = answer(id, 0, ByteArray(0))

            override fun onResponse(call: Call, response: Response) {
                val received = try {
                    response.use { it.body?.bytes() ?: ByteArray(0) }
                } catch (_: IOException) {
                    null
                }
                answer(id, if (received == null) 0 else response.code, received ?: ByteArray(0))
            }
        })
    }

    @Synchronized
    fun openSocket(number: Long, url: String, authorization: String) {
        val request = Request.Builder().url(url).header("Authorization", authorization).build()
        socket = sockets.newWebSocket(request, object : WebSocketListener() {
            override fun onMessage(webSocket: WebSocket, text: String) = text(number, text)

            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                webSocket.close(1000, null)
                closed(number, 0)
            }

            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) =
                closed(number, response?.code?.takeIf { it != 101 } ?: 0)
        })
    }

    @Synchronized
    fun sendText(text: ByteArray): Boolean = socket?.send(String(text, Charsets.UTF_8)) ?: false

    @Synchronized
    fun closeSocket() {
        socket?.close(1000, null)
        socket = null
    }

    // ---- to C++, which only puts it in a list ----

    @Synchronized
    private fun answer(id: Int, status: Int, body: ByteArray) {
        if (transport != 0L) nativeAnswer(transport, id, status, body)
    }

    @Synchronized
    private fun text(number: Long, text: String) {
        if (transport != 0L) nativeText(transport, number, text.toByteArray(Charsets.UTF_8))
    }

    @Synchronized
    private fun closed(number: Long, status: Int) {
        if (transport != 0L) nativeClosed(transport, number, status)
    }

    private companion object {
        const val STORE = "AndroidKeyStore"
        const val ALIAS = "xenon-live"
        val JSON = "application/json".toMediaType()
        val NEEDS_BODY = setOf("POST", "PUT", "PATCH")

        fun keyStore(): KeyStore = KeyStore.getInstance(STORE).apply { load(null) }

        /** 32 bytes, big-endian: a BigInteger has a sign byte too many or leading zeros too few. */
        fun bytes32(number: BigInteger): ByteArray {
            val bytes = number.toByteArray().takeLast(32).toByteArray()
            return ByteArray(32 - bytes.size) + bytes
        }
    }
}
