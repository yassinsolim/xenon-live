import CryptoKit
import Foundation
import Security

/// What is kept in the keychain, on this device only.
enum Keychain {
    private static func item(_ account: String) -> [CFString: Any] {
        [kSecClass: kSecClassGenericPassword, kSecAttrService: "xenon-live", kSecAttrAccount: account]
    }

    /// nil only if there is none. Any other failure is thrown, and must not lead to a new key: that would be another
    /// account.
    static func read(_ account: String) throws -> Data? {
        var query = item(account)
        query[kSecReturnData] = true
        var found: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &found)
        if status == errSecSuccess, let data = found as? Data {
            return data
        }
        guard status == errSecItemNotFound else {
            throw XenonLiveError.keychain(status)
        }
        return nil
    }

    static func add(_ account: String, _ data: Data) throws {
        var new = item(account)
        new[kSecAttrAccessible] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        new[kSecValueData] = data
        let status = SecItemAdd(new as CFDictionary, nil)
        guard status == errSecSuccess else {
            throw XenonLiveError.keychain(status)
        }
    }
}

/// The player's P-256 key, which is their account. In the Secure Enclave it cannot be read by anyone; what the
/// keychain holds then is only good on this device. The simulator has none.
public enum PlayerKey {
    case enclave(SecureEnclave.P256.Signing.PrivateKey)
    case software(P256.Signing.PrivateKey)

    /// The one in the keychain, made on first use.
    public static func load() throws -> PlayerKey {
        if let data = try Keychain.read("player") {
            return SecureEnclave.isAvailable
                ? .enclave(try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: data))
                : .software(try P256.Signing.PrivateKey(rawRepresentation: data))
        }
        let key: PlayerKey = SecureEnclave.isAvailable
            ? .enclave(try SecureEnclave.P256.Signing.PrivateKey())
            : .software(P256.Signing.PrivateKey())
        try Keychain.add("player", key.stored)
        return key
    }

    private var stored: Data {
        switch self {
        case .enclave(let key): return key.dataRepresentation
        case .software(let key): return key.rawRepresentation
        }
    }

    /// 04, X, Y.
    var publicKey: Data {
        switch self {
        case .enclave(let key): return key.publicKey.x963Representation
        case .software(let key): return key.publicKey.x963Representation
        }
    }

    /// r and s, 64 bytes.
    func sign(_ message: Data) throws -> Data {
        switch self {
        case .enclave(let key): return try key.signature(for: message).rawRepresentation
        case .software(let key): return try key.signature(for: message).rawRepresentation
        }
    }
}

/// Encrypts saves before they leave the device: AES-256-GCM with the tag after the text, as the other SDKs do.
///
/// The server never gets the key. For saves on two devices the player has to take `keyData` to the other one, for
/// example as a QR code.
public struct SaveCipher {
    private let key: SymmetricKey

    public init(keyData: Data) throws {
        guard keyData.count == 32 else {
            throw XenonLiveError.saveKey
        }
        key = SymmetricKey(data: keyData)
    }

    /// The one in the keychain, made on first use.
    public static func load() throws -> SaveCipher {
        if let data = try Keychain.read("saves") {
            return try SaveCipher(keyData: data)
        }
        let made = SaveCipher()
        try Keychain.add("saves", made.keyData)
        return made
    }

    /// A new key.
    public init() {
        key = SymmetricKey(size: .bits256)
    }

    public var keyData: Data {
        key.withUnsafeBytes { Data($0) }
    }

    func encrypt(_ save: Data) throws -> (data: Data, nonce: Data) {
        let box = try AES.GCM.seal(save, using: key)
        return (box.ciphertext + box.tag, Data(box.nonce))
    }

    func decrypt(_ data: Data, nonce: Data) throws -> Data {
        guard nonce.count == 12, data.count >= 16 else {
            throw XenonLiveError.saveKey
        }
        return try AES.GCM.open(AES.GCM.SealedBox(combined: nonce + data), using: key)
    }
}
