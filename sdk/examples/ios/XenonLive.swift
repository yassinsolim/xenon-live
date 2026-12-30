// xenon-live for an iOS port (iOS 15): a key in the Secure Enclave, HTTP and the WebSocket with URLSession.
//
//     let live = try XenonLive(url: "https://example.org/social", audience: "example.org")
//     live.onEvent = { event in … }
//     live.start()
//     try live.unlock(title: 0x58455042, achievement: 1)
//     // each frame, or from a timer: live.poll()
//
// Everything happens on the main thread, where URLSession delivers as well. The game's C++ may use the same client
// through `live.client` from there.
import CryptoKit
import Foundation
import Security

import CXenonLive

enum XenonLiveError: Error {
    case result(xl_result, code: String)
    case keychain(OSStatus)
}

// ---- the key ----

/// The player's P-256 key. In the Secure Enclave it cannot be read by anyone; what the keychain holds then is only
/// good on this device. The simulator has none.
private enum PlayerKey {
    case enclave(SecureEnclave.P256.Signing.PrivateKey)
    case software(P256.Signing.PrivateKey)

    private static let item: [CFString: Any] = [
        kSecClass: kSecClassGenericPassword,
        kSecAttrService: "xenon-live",
        kSecAttrAccount: "player",
    ]

    static func load() throws -> PlayerKey {
        var query = item
        query[kSecReturnData] = true
        var found: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &found)
        if status == errSecSuccess, let data = found as? Data {
            return SecureEnclave.isAvailable
                ? .enclave(try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: data))
                : .software(try P256.Signing.PrivateKey(rawRepresentation: data))
        }
        guard status == errSecItemNotFound else { // not replaced by a new one: that would be another account
            throw XenonLiveError.keychain(status)
        }
        let key: PlayerKey = SecureEnclave.isAvailable
            ? .enclave(try SecureEnclave.P256.Signing.PrivateKey())
            : .software(P256.Signing.PrivateKey())
        var new = item
        new[kSecAttrAccessible] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        new[kSecValueData] = key.stored
        let added = SecItemAdd(new as CFDictionary, nil)
        guard added == errSecSuccess else {
            throw XenonLiveError.keychain(added)
        }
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

// ---- the client ----

final class XenonLive: NSObject {
    /// `event.json` is read with the functions of xenon_live.h and gone when this returns.
    var onEvent: ((xl_event) -> Void)?

    private(set) var client: OpaquePointer!
    private let key: PlayerKey
    private var session: URLSession!
    private var socket: URLSessionWebSocketTask?
    private var nextPing = Date.distantFuture
    private var pongMissing = false

    private static let queueFile = FileManager.default
        .urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent("xenon-live-unlocks")

    init(url: String, audience: String) throws {
        key = try PlayerKey.load()
        super.init()
        let configuration = URLSessionConfiguration.ephemeral
        configuration.timeoutIntervalForRequest = 30
        session = URLSession(configuration: configuration, delegate: self, delegateQueue: .main)

        // Unretained: deinit destroys the client, so it never outlives this object.
        let me = Unmanaged.passUnretained(self).toOpaque()
        var transport = xl_transport()
        transport.user = me
        transport.http_send = { user, _, id, request in XenonLive.of(user).send(id, request!.pointee) }
        transport.ws_open = { user, _, url, authorization in
            XenonLive.of(user).openSocket(String(cString: url!), String(cString: authorization!))
        }
        transport.ws_send = { user, text, size in XenonLive.of(user).sendText(Data(bytes: text!, count: size)) }
        transport.ws_close = { user in XenonLive.of(user).closeSocket() }
        transport.sign = { user, message, size, signature, signatureSize in
            guard let made = try? XenonLive.of(user).key.sign(Data(bytes: message!, count: size)) else {
                return false
            }
            made.copyBytes(to: signature!, count: made.count)
            signatureSize!.pointee = made.count
            return true
        }
        transport.queue_save = { _, data, size in
            let file = XenonLive.queueFile
            try? FileManager.default.createDirectory(
                at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
            try? Data(bytes: data!, count: size).write(to: file, options: .atomic)
        }
        transport.queue_load = { _, data, capacity in
            guard let stored = try? Data(contentsOf: XenonLive.queueFile), stored.count <= capacity else {
                return 0
            }
            stored.copyBytes(to: data!.assumingMemoryBound(to: UInt8.self), count: stored.count)
            return stored.count
        }

        var config = xl_config()
        let publicKey = key.publicKey
        withUnsafeMutableBytes(of: &config.public_key) { $0.copyBytes(from: publicKey) }
        config.event_user = me
        config.on_event = { user, event in
            let live = XenonLive.of(user)
            live.onEvent?(event!.pointee)
        }
        let result: xl_result = url.withCString { url in
            audience.withCString { audience in
                config.url = url
                config.audience = audience
                return xl_client_create(&config, &transport, &client)
            }
        }
        try XenonLive.check(result)
    }

    /// The session keeps its delegate, this object, until it is invalidated: call it when done with the client.
    func close() {
        xl_client_stop(client)
        session.invalidateAndCancel()
    }

    deinit {
        xl_client_destroy(client)
    }

    // ---- for the game; everything else is in xenon_live.h ----

    func start() { xl_client_start(client) }
    func stop() { xl_client_stop(client) }

    func poll() {
        xl_client_poll(client)
        // How a phone notices that it changed networks: a socket that does not answer is closed.
        if let socket = socket, Date() > nextPing {
            if pongMissing {
                closed(socket, status: 0)
                return
            }
            nextPing = Date() + 30
            pongMissing = true
            socket.sendPing { [weak self, weak socket] error in
                DispatchQueue.main.async {
                    if error == nil, let self = self, self.socket === socket {
                        self.pongMissing = false
                    }
                }
            }
        }
    }

    /// Kept until the server has it, also over a restart.
    func unlock(title: UInt32, achievement: UInt32, gamerscore: UInt32 = 0) throws {
        try XenonLive.check(xl_unlock(client, title, achievement, gamerscore))
    }

    func setPresence(title: UInt32, networkVersion: UInt32, state: String, richPresence: String) throws {
        try state.withCString { state in
            try richPresence.withCString { rich in
                var presence = xl_presence()
                presence.title_id = title
                presence.network_version = networkVersion
                presence.state = state
                presence.rich_presence = rich
                try XenonLive.check(xl_set_presence(client, &presence))
            }
        }
    }

    /// Any request of PROTOCOL.md: `try await live.request("GET", "/v1/friends")` is the JSON of the answer.
    @MainActor
    func request(_ method: String, _ path: String, body: Data? = nil) async throws -> Data {
        try await withCheckedThrowingContinuation { continuation in
            let answer = Unmanaged.passRetained(Answer(continuation))
            let text = body.map { String(decoding: $0, as: UTF8.self) }
            let result = xl_request(client, method, path, text, { user, response in
                let continuation = Unmanaged<Answer>.fromOpaque(user!).takeRetainedValue().continuation
                let response = response!.pointee
                if response.result == XL_OK {
                    let json = response.json
                    continuation.resume(returning: json.data.map { Data(bytes: $0, count: json.size) } ?? Data())
                } else {
                    continuation.resume(
                        throwing: XenonLiveError.result(response.result, code: String(cString: response.code)))
                }
            }, answer.toOpaque())
            if result != XL_OK { // then the callback is not called
                answer.release()
                continuation.resume(throwing: XenonLiveError.result(result, code: ""))
            }
        }
    }

    private final class Answer {
        let continuation: CheckedContinuation<Data, Error>
        init(_ continuation: CheckedContinuation<Data, Error>) { self.continuation = continuation }
    }

    private static func of(_ user: UnsafeMutableRawPointer?) -> XenonLive {
        Unmanaged<XenonLive>.fromOpaque(user!).takeUnretainedValue()
    }

    private static func check(_ result: xl_result) throws {
        guard result == XL_OK else {
            throw XenonLiveError.result(result, code: "")
        }
    }

    // ---- the transport ----

    private func send(_ id: UInt32, _ request: xl_http_request) -> Bool {
        guard let url = URL(string: String(cString: request.url)) else {
            return false
        }
        var http = URLRequest(url: url)
        http.httpMethod = String(cString: request.method)
        if let authorization = request.authorization {
            http.setValue(String(cString: authorization), forHTTPHeaderField: "Authorization")
        }
        if let body = request.body {
            http.httpBody = Data(bytes: body, count: request.body_size)
            http.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        session.dataTask(with: http) { [weak self] data, response, error in
            guard let self = self else { return }
            let status = error == nil ? (response as? HTTPURLResponse)?.statusCode ?? 0 : 0
            (data ?? Data()).withUnsafeBytes { body in
                xl_http_complete(
                    self.client, id, Int32(status), body.bindMemory(to: CChar.self).baseAddress, body.count)
            }
        }.resume()
        return true
    }

    private func openSocket(_ url: String, _ authorization: String) -> Bool {
        guard let url = URL(string: url) else {
            return false
        }
        var request = URLRequest(url: url)
        request.setValue(authorization, forHTTPHeaderField: "Authorization")
        let task = session.webSocketTask(with: request)
        socket = task
        nextPing = Date() + 30
        pongMissing = false
        receive(task)
        task.resume()
        return true
    }

    private func receive(_ task: URLSessionWebSocketTask) {
        task.receive { [weak self, weak task] result in
            DispatchQueue.main.async {
                // What a socket says that was closed since does not reach the client.
                guard let self = self, let task = task, self.socket === task else { return }
                switch result {
                case .success(let message):
                    if case .string(let text) = message {
                        var text = text
                        text.withUTF8 { bytes in
                            bytes.withMemoryRebound(to: CChar.self) {
                                xl_ws_message(self.client, $0.baseAddress, $0.count)
                            }
                        }
                    }
                    if self.socket === task {
                        self.receive(task)
                    }
                case .failure:
                    let status = (task.response as? HTTPURLResponse)?.statusCode ?? 0
                    self.closed(task, status: status == 101 ? 0 : status)
                }
            }
        }
    }

    private func closed(_ task: URLSessionWebSocketTask, status: Int) {
        task.cancel()
        socket = nil
        xl_ws_closed(client, Int32(status))
    }

    private func sendText(_ text: Data) -> Bool {
        guard let socket = socket else {
            return false
        }
        socket.send(.string(String(decoding: text, as: UTF8.self))) { _ in } // receive() hears of a failure as well
        return true
    }

    private func closeSocket() {
        socket?.cancel(with: .normalClosure, reason: nil)
        socket = nil
    }
}

extension XenonLive: URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask,
                    willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest,
                    completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}
