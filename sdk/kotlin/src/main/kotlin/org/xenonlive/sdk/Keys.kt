package org.xenonlive.sdk

import java.io.File
import java.math.BigInteger
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.MessageDigest
import java.security.PrivateKey
import java.security.SecureRandom
import java.security.Signature
import java.security.interfaces.ECPublicKey
import java.security.spec.ECGenParameterSpec
import java.security.spec.PKCS8EncodedKeySpec
import java.security.spec.X509EncodedKeySpec
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/** The player's P-256 key, which is their account. On Android use [KeystoreKey], which cannot be copied. */
interface PlayerKey {
    /** 04, X, Y. */
    val publicKey: ByteArray

    /** ECDSA with SHA-256, as DER. */
    fun sign(message: ByteArray): ByteArray
}

/** A key in a file, for a PC and for tests. Made if there is none. */
class FileKey(file: File) : PlayerKey {
    private val private: PrivateKey
    override val publicKey: ByteArray

    init {
        if (!file.exists()) {
            val pair = KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }
                .generateKeyPair()
            writeWhole(file, "${hex(pair.private.encoded)}\n${hex(pair.public.encoded)}\n".toByteArray())
        }
        // A file that cannot be read is an error, never a new key: that would be another account.
        val (secret, public) = file.readLines().map { unhex(it) }
        val factory = KeyFactory.getInstance("EC")
        private = factory.generatePrivate(PKCS8EncodedKeySpec(secret))
        publicKey = point(factory.generatePublic(X509EncodedKeySpec(public)) as ECPublicKey)
    }

    override fun sign(message: ByteArray): ByteArray = Signature.getInstance("SHA256withECDSA").run {
        initSign(private)
        update(message)
        sign()
    }
}

/**
 * Encrypts saves before they leave the device: AES-256-GCM with the tag after the text, as the other SDKs do.
 *
 * The server never gets the key. For saves on two devices the player has to take it to the other one, for example as a
 * QR code.
 */
class SaveCipher(key: ByteArray) {
    private val secret = SecretKeySpec(key.also { require(it.size == 32) { "a save key has 32 bytes" } }, "AES")

    class Encrypted(val data: ByteArray, val nonce: ByteArray)

    fun encrypt(save: ByteArray): Encrypted {
        val nonce = ByteArray(12).also { SecureRandom().nextBytes(it) }
        return Encrypted(cipher(Cipher.ENCRYPT_MODE, nonce).doFinal(save), nonce)
    }

    /** Throws [java.security.GeneralSecurityException] if this is not its key, or the data was changed. */
    fun decrypt(data: ByteArray, nonce: ByteArray): ByteArray = cipher(Cipher.DECRYPT_MODE, nonce).doFinal(data)

    private fun cipher(mode: Int, nonce: ByteArray): Cipher =
        Cipher.getInstance("AES/GCM/NoPadding").apply { init(mode, secret, GCMParameterSpec(128, nonce)) }

    companion object {
        /** The key in `file`, made if there is none. Keep it in the app's internal storage, and out of its backup. */
        fun load(file: File): SaveCipher {
            if (!file.exists()) {
                writeWhole(file, ByteArray(32).also { SecureRandom().nextBytes(it) })
            }
            return SaveCipher(file.readBytes())
        }
    }
}

internal fun point(key: ECPublicKey): ByteArray = byteArrayOf(4) + bytes32(key.w.affineX) + bytes32(key.w.affineY)

/** 32 bytes, big-endian: a BigInteger has a sign byte too many or leading zeros too few. */
private fun bytes32(number: BigInteger): ByteArray {
    val bytes = number.toByteArray().takeLast(32).toByteArray()
    return ByteArray(32 - bytes.size) + bytes
}

internal fun sha256(data: ByteArray): ByteArray = MessageDigest.getInstance("SHA-256").digest(data)

internal fun hex(data: ByteArray): String = data.joinToString("") { "%02x".format(it.toInt() and 255) }

internal fun unhex(text: String): ByteArray {
    require(text.length % 2 == 0) { "not hexadecimal" }
    return ByteArray(text.length / 2) { text.substring(it * 2, it * 2 + 2).toInt(16).toByte() }
}

/** Written next to it and moved, so that a crash leaves the old one or the new one. */
internal fun writeWhole(file: File, data: ByteArray) {
    file.absoluteFile.parentFile.mkdirs()
    val fresh = File(file.path + ".new")
    fresh.writeBytes(data)
    Files.move(fresh.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE)
}
