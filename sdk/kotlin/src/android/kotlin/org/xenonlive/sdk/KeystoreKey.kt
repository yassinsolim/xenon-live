package org.xenonlive.sdk

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.PrivateKey
import java.security.Signature
import java.security.interfaces.ECPublicKey
import java.security.spec.ECGenParameterSpec

/**
 * The player's key in the Android Keystore, made on first use. It never leaves the device and goes when the app is
 * uninstalled. It is the same key that XenonLivePlatform of sdk/examples/android uses, so both are one account.
 */
class KeystoreKey : PlayerKey {
    private val store: KeyStore = KeyStore.getInstance(STORE).apply { load(null) }
    override val publicKey: ByteArray

    init {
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
        publicKey = point(store.getCertificate(ALIAS).publicKey as ECPublicKey)
    }

    override fun sign(message: ByteArray): ByteArray = Signature.getInstance("SHA256withECDSA").run {
        initSign(store.getKey(ALIAS, null) as PrivateKey)
        update(message)
        sign()
    }

    private companion object {
        const val STORE = "AndroidKeyStore"
        const val ALIAS = "xenon-live"
    }
}
