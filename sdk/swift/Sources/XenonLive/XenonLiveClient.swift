// xenon-live for iOS 15 and macOS 12: the C client, with HTTP and the WebSocket of URLSession.
//
//     let live = try XenonLiveClient(url: "https://example.org/social", audience: "example.org")
//     live.onEvent = { event in … }
//     live.start()
//     try live.unlock(title: 0x58455042, achievement: 1)
//     // each frame, or from a timer: live.poll()
//
// Everything happens on the main thread, where URLSession delivers as well. The game's C++ may use the same client
// through `live.client` from there.
import CXenonLive
import CryptoKit
import Foundation

public enum XenonLiveError: Error {
    /// `code` is the server's, for example "version_conflict", or "" if it did not answer.
    case failed(xl_result, code: String)
    case keychain(OSStatus)
    /// Not a key for saves, or not the one the save was encrypted with.
    case saveKey
}

public enum XenonLiveEvent {
    case signedIn(User)
    /// `final`: it is no use to try again.
    case signInFailed(code: String, final: Bool)
    /// With everything that may have changed since the last time.
    case connected(Friends)
    case disconnected
    case presence(Player)
    case friendRequest(User)
    case friendAdded(Player)
    case friendRemoved(xuid: String)
    case invite(Invite)
    /// What the player just unlocked, on any of their devices.
    case achievements(Unlocks)
    case message(Message)
    case lobbyLost
    /// All others, as in xenon_live.h and PROTOCOL.md.
    case other(xl_event_type, json: Data)
}

extension xl_json {
    var bytes: Data {
        data.map { Data(bytes: $0, count: size) } ?? Data()
    }
}

func decode<T: Decodable>(_ json: Data) throws -> T {
    let decoder = JSONDecoder()
    decoder.keyDecodingStrategy = .convertFromSnakeCase
    return try decoder.decode(T.self, from: json)
}

extension XenonLiveEvent {
    init(_ event: xl_event) {
        func field<T: Decodable>(_ name: String) throws -> T { try decode(xl_json_get(event.json, name).bytes) }
        do {
            switch event.type {
            case XL_EVENT_SIGNED_IN: self = .signedIn(try decode(event.json.bytes))
            case XL_EVENT_SIGN_IN_FAILED:
                self = .signInFailed(code: String(cString: event.code), final: event.final)
            case XL_EVENT_CONNECTED: self = .connected(try decode(event.json.bytes))
            case XL_EVENT_DISCONNECTED: self = .disconnected
            case XL_EVENT_PRESENCE: self = .presence(try field("player"))
            case XL_EVENT_FRIEND_REQUEST: self = .friendRequest(try field("from"))
            case XL_EVENT_FRIEND_ADDED: self = .friendAdded(try field("friend"))
            case XL_EVENT_FRIEND_REMOVED: self = .friendRemoved(xuid: try field("xuid"))
            case XL_EVENT_INVITE: self = .invite(try field("invite"))
            case XL_EVENT_ACHIEVEMENT: self = .achievements(try decode(event.json.bytes))
            case XL_EVENT_MESSAGE: self = .message(try field("message"))
            case XL_EVENT_LOBBY_LOST: self = .lobbyLost
            default: self = .other(event.type, json: event.json.bytes)
            }
        } catch { // of a later server
            self = .other(event.type, json: event.json.bytes)
        }
    }
}

/// C texts that are good until `body` returns.
private func withCStrings<R>(_ texts: [String?], _ body: ([UnsafePointer<CChar>?]) throws -> R) rethrows -> R {
    let copies: [UnsafeMutablePointer<CChar>?] = texts.map { text in
        guard let text = text else { return nil }
        return strdup(text)
    }
    defer { copies.forEach { free($0) } }
    return try body(copies.map { copy in copy.map { UnsafePointer($0) } })
}

// ---- the client ----

public final class XenonLiveClient: NSObject {
    public var onEvent: ((XenonLiveEvent) -> Void)?

    /// For the functions of xenon_live.h that have none here.
    public private(set) var client: OpaquePointer!
    private let key: PlayerKey
    private var session: URLSession!
    private var socket: URLSessionWebSocketTask?
    private var nextPing = Date.distantFuture
    private var pongMissing = false

    private let queueFile: URL

    /// `folder` is where unlocked achievements wait for the server; without it, Application Support. Only give a `key`
    /// of your own if the keychain is not where it should be.
    public init(url: String, audience: String, key: PlayerKey? = nil, folder: URL? = nil) throws {
        self.key = try key ?? PlayerKey.load()
        queueFile = (folder ?? FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0])
            .appendingPathComponent("xenon-live-unlocks")
        super.init()
        let configuration = URLSessionConfiguration.ephemeral
        configuration.timeoutIntervalForRequest = 30
        session = URLSession(configuration: configuration, delegate: self, delegateQueue: .main)

        // Unretained: deinit destroys the client, so it never outlives this object.
        let me = Unmanaged.passUnretained(self).toOpaque()
        var transport = xl_transport()
        transport.user = me
        transport.http_send = { user, _, id, request in XenonLiveClient.of(user).send(id, request!.pointee) }
        transport.ws_open = { user, _, url, authorization in
            XenonLiveClient.of(user).openSocket(String(cString: url!), String(cString: authorization!))
        }
        transport.ws_send = { user, text, size in XenonLiveClient.of(user).sendText(Data(bytes: text!, count: size)) }
        transport.ws_close = { user in XenonLiveClient.of(user).closeSocket() }
        transport.sign = { user, message, size, signature, signatureSize in
            guard let made = try? XenonLiveClient.of(user).key.sign(Data(bytes: message!, count: size)) else {
                return false
            }
            made.copyBytes(to: signature!, count: made.count)
            signatureSize!.pointee = made.count
            return true
        }
        transport.queue_save = { user, data, size in
            let file = XenonLiveClient.of(user).queueFile
            try? FileManager.default.createDirectory(
                at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
            try? Data(bytes: data!, count: size).write(to: file, options: .atomic)
        }
        transport.queue_load = { user, data, capacity in
            guard let stored = try? Data(contentsOf: XenonLiveClient.of(user).queueFile), stored.count <= capacity else {
                return 0
            }
            stored.copyBytes(to: data!.assumingMemoryBound(to: UInt8.self), count: stored.count)
            return stored.count
        }

        var config = xl_config()
        let publicKey = self.key.publicKey
        withUnsafeMutableBytes(of: &config.public_key) { $0.copyBytes(from: publicKey) }
        config.event_user = me
        config.on_event = { user, event in
            let live = XenonLiveClient.of(user)
            live.onEvent?(XenonLiveEvent(event!.pointee))
        }
        let result: xl_result = url.withCString { url in
            audience.withCString { audience in
                config.url = url
                config.audience = audience
                return xl_client_create(&config, &transport, &client)
            }
        }
        try XenonLiveClient.check(result)
    }

    /// The session keeps its delegate, this object, until it is invalidated: call it when done with the client.
    public func close() {
        xl_client_stop(client)
        session.invalidateAndCancel()
    }

    deinit {
        xl_client_destroy(client)
    }

    // ---- for the game ----

    public func start() { xl_client_start(client) }
    public func stop() { xl_client_stop(client) }

    public func poll() {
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

    public var signedIn: Bool { xl_client_signed_in(client) }
    /// Whether friends see the player online.
    public var connected: Bool { xl_client_connected(client) }
    /// 0 until the first sign-in.
    public var xuid: UInt64 { xl_client_xuid(client) }
    public var gamertag: String { String(cString: xl_client_gamertag(client)) }
    /// What others add the player with: show it somewhere.
    public var friendCode: String { String(cString: xl_client_friend_code(client)) }

    public func setPresence(
        title: UInt32, networkVersion: UInt32, state: String, richPresence: String? = nil, session: [UInt8]? = nil
    ) throws {
        try XenonLiveClient.check(session: session)
        try withCStrings([state, richPresence]) { texts in
            try (session ?? []).withUnsafeBufferPointer { bytes in
                var presence = xl_presence()
                presence.title_id = title
                presence.network_version = networkVersion
                presence.state = texts[0]
                presence.rich_presence = texts[1]
                presence.joinable = session != nil
                presence.session = session == nil ? nil : bytes.baseAddress
                try XenonLiveClient.check(xl_set_presence(client, &presence))
            }
        }
    }

    // `who` is a XUID as 16 digits or a friend code; nil is the player.

    @MainActor
    public func gamerCard(of who: String? = nil) async throws -> GamerCard {
        try await ask { xl_get_profile(client, who, $0, $1) }
    }

    @MainActor
    public func changeProfile(_ change: ProfileChange) async throws -> GamerCard {
        try await ask { callback, user in
            withCStrings([change.gamertag, change.motto, change.bio, change.zone, change.appearance]) { texts in
                var c = xl_profile_change()
                c.gamertag = texts[0]
                c.motto = texts[1]
                c.bio = texts[2]
                c.zone = texts[3]
                c.appearance = texts[4]
                c.avatar_id = change.avatarId.map { Int32($0) } ?? -1
                return xl_change_profile(client, &c, callback, user)
            }
        }
    }

    // ---- achievements ----

    /// Kept until the server has it, also over a restart. `gamerscore` counts if the server has no manifest.
    public func unlock(title: UInt32, achievement: UInt32, gamerscore: UInt32 = 0) throws {
        try XenonLiveClient.check(xl_unlock(client, title, achievement, gamerscore))
    }

    public var unlocksWaiting: Int { xl_unlocks_waiting(client) }

    @MainActor
    public func achievements(title: UInt32, of who: String? = nil) async throws -> Achievements {
        try await ask { xl_get_achievements(client, title, who, $0, $1) }
    }

    // ---- friends ----

    @MainActor
    public func friends() async throws -> Friends {
        try await ask { xl_get_friends(client, $0, $1) }
    }

    @MainActor
    public func requestFriend(_ who: String) async throws {
        try await send { xl_request_friend(client, who, $0, $1) }
    }

    @MainActor
    public func acceptFriend(_ xuid: UInt64) async throws -> Friends {
        try await ask { xl_accept_friend(client, xuid, $0, $1) }
    }

    @MainActor
    public func removeFriend(_ xuid: UInt64) async throws {
        try await send { xl_remove_friend(client, xuid, $0, $1) }
    }

    @MainActor
    public func block(_ xuid: UInt64) async throws {
        try await send { xl_block(client, xuid, $0, $1) }
    }

    // ---- leaderboards ----

    /// `mode`: "best_high", "best_low", "replace" or "increment"; nil is the leaderboard's own.
    @MainActor
    public func submitScore(title: UInt32, board: String, score: Int64, mode: String? = nil) async throws -> ScoreResult {
        try await ask { xl_submit_score(client, title, board, score, mode, nil, $0, $1) }
    }

    /// `scope`: "global", "friends" or "around".
    @MainActor
    public func leaderboard(
        title: UInt32, board: String, scope: String = "global", limit: UInt32 = 25, offset: UInt32 = 0
    ) async throws -> Leaderboard {
        try await ask { xl_get_leaderboard(client, title, board, scope, limit, offset, $0, $1) }
    }

    // ---- lobbies ----

    /// In place of the one before, and kept alive until it is closed.
    @MainActor
    public func openLobby(_ options: LobbyOptions) async throws -> Lobby {
        try await lobby(options, xl_open_lobby)
    }

    @MainActor
    public func updateLobby(_ options: LobbyOptions) async throws -> Lobby {
        try await lobby(options, xl_update_lobby)
    }

    @MainActor
    public func closeLobby() async throws {
        try await send { xl_close_lobby(client, $0, $1) }
    }

    @MainActor
    public func lobbies(title: UInt32? = nil, networkVersion: UInt32? = nil) async throws -> [Lobby] {
        let found: Lobbies = try await ask { callback, user in
            var filter = xl_lobby_filter()
            filter.title_id = title ?? 0
            filter.network_version = networkVersion.map { Int64($0) } ?? -1
            return xl_find_lobbies(client, &filter, callback, user)
        }
        return found.lobbies
    }

    @MainActor
    public func lobby(code: String) async throws -> Lobby {
        try await ask { xl_get_lobby(client, code, $0, $1) }
    }

    private typealias LobbyCall = (
        OpaquePointer?, UnsafePointer<xl_lobby_options>?, xl_callback?, UnsafeMutableRawPointer?
    ) -> xl_result

    @MainActor
    private func lobby(_ options: LobbyOptions, _ call: LobbyCall) async throws -> Lobby {
        var session: [UInt8]?
        var token: String?
        switch options.join {
        case .session(let bytes): session = bytes
        case .token(let text): token = text
        }
        try XenonLiveClient.check(session: session)
        return try await ask { callback, user in
            withCStrings([options.mode, options.map, options.region, options.label, token]) { texts in
                (session ?? []).withUnsafeBufferPointer { bytes in
                    var o = xl_lobby_options()
                    o.title_id = options.title
                    o.network_version = options.networkVersion
                    o.mode = texts[0]
                    o.map = texts[1]
                    o.region = texts[2]
                    o.label = texts[3]
                    o.players = options.players
                    o.max_players = options.maxPlayers
                    o.closed = options.closed
                    o.unlisted = options.unlisted
                    o.session = session == nil ? nil : bytes.baseAddress
                    o.join_token = texts[4]
                    return call(client, &o, callback, user)
                }
            }
        }
    }

    // ---- recent players and messages ----

    @MainActor
    public func reportMet(title: UInt32, _ xuids: [UInt64]) async throws {
        try await send { xl_report_met(client, title, xuids, xuids.count, $0, $1) }
    }

    @MainActor
    public func recentPlayers() async throws -> [RecentPlayer] {
        let found: RecentPlayers = try await ask { xl_get_recent_players(client, $0, $1) }
        return found.players
    }

    @MainActor
    public func sendMessage(to xuid: UInt64, _ text: String) async throws {
        try await send { xl_send_message(client, xuid, text, $0, $1) }
    }

    @MainActor
    public func messages() async throws -> Inbox {
        try await ask { xl_get_messages(client, $0, $1) }
    }

    @MainActor
    public func markRead(message id: String) async throws {
        try await send { xl_read_message(client, id, $0, $1) }
    }

    // ---- devices ----

    /// For the player to type in on the new device.
    @MainActor
    public func linkCode() async throws -> LinkCode {
        try await ask { xl_get_link_code(client, $0, $1) }
    }

    /// Makes this device one of the account that showed `code`. Before `start`: a key that has signed in has an
    /// account of its own.
    @MainActor
    public func claimDevice(code: String, label: String) async throws {
        try await send { xl_claim_device(client, code, label, $0, $1) }
    }

    @MainActor
    public func devices() async throws -> [Device] {
        let found: Devices = try await ask { xl_get_devices(client, $0, $1) }
        return found.devices
    }

    // ---- saves ----

    /// `after`: the version this device last saw, 0 for a new slot, nil to overwrite whatever is there. If another
    /// device has stored a newer one, the error's code is "version_conflict": ask the player which one to keep.
    @MainActor
    public func putSave(
        title: UInt32, slot: String, _ save: Data, after version: Int64?, cipher: SaveCipher
    ) async throws -> Save {
        let (data, nonce) = try cipher.encrypt(save)
        return try await ask { callback, user in
            data.withUnsafeBytes { data in
                nonce.withUnsafeBytes { nonce in
                    xl_put_save(
                        client, title, slot, data.baseAddress, data.count,
                        nonce.bindMemory(to: UInt8.self).baseAddress, nonce.count, version ?? -1, callback, user)
                }
            }
        }
    }

    @MainActor
    public func save(title: UInt32, slot: String, cipher: SaveCipher) async throws -> (save: Data, version: Int64) {
        let found: SaveData = try await ask { xl_get_save(client, title, slot, $0, $1) }
        var nonce = Data(count: found.nonce.utf8.count / 2)
        let size = nonce.count
        guard nonce.withUnsafeMutableBytes({ xl_unhex(found.nonce, $0.baseAddress, size) }),
            SHA256.hash(data: found.data).map({ String(format: "%02x", $0) }).joined() == found.sha256
        else {
            throw XenonLiveError.failed(XL_ERR_PROTOCOL, code: "")
        }
        return (try cipher.decrypt(found.data, nonce: nonce), found.version)
    }

    @MainActor
    public func saves() async throws -> Saves {
        try await ask { xl_get_saves(client, $0, $1) }
    }

    @MainActor
    public func deleteSave(title: UInt32, slot: String) async throws {
        try await send { xl_delete_save(client, title, slot, $0, $1) }
    }

    // ---- everything else ----

    /// Any request of PROTOCOL.md: `try await live.request("GET", "/v1/friends")` is the JSON of the answer.
    @MainActor
    public func request(_ method: String, _ path: String, body: Data? = nil) async throws -> Data {
        let text = body.map { String(decoding: $0, as: UTF8.self) }
        return try await answer { xl_request(client, method, path, text, $0, $1) }
    }

    private typealias Start = (@escaping xl_callback, UnsafeMutableRawPointer) -> xl_result

    @MainActor
    private func ask<T: Decodable>(_ start: Start) async throws -> T {
        try decode(try await answer(start))
    }

    @MainActor
    private func send(_ start: Start) async throws {
        _ = try await answer(start)
    }

    /// Calls one of the functions of xenon_live.h that answer in a callback.
    @MainActor
    private func answer(_ start: Start) async throws -> Data {
        try await withCheckedThrowingContinuation { continuation in
            let answer = Unmanaged.passRetained(Answer(continuation))
            let result = start({ user, response in
                let continuation = Unmanaged<Answer>.fromOpaque(user!).takeRetainedValue().continuation
                let response = response!.pointee
                if response.result == XL_OK {
                    continuation.resume(returning: response.json.bytes)
                } else {
                    continuation.resume(
                        throwing: XenonLiveError.failed(response.result, code: String(cString: response.code)))
                }
            }, answer.toOpaque())
            if result != XL_OK { // then the callback is not called
                answer.release()
                continuation.resume(throwing: XenonLiveError.failed(result, code: ""))
            }
        }
    }

    private final class Answer {
        let continuation: CheckedContinuation<Data, Error>
        init(_ continuation: CheckedContinuation<Data, Error>) { self.continuation = continuation }
    }

    private static func of(_ user: UnsafeMutableRawPointer?) -> XenonLiveClient {
        Unmanaged<XenonLiveClient>.fromOpaque(user!).takeUnretainedValue()
    }

    private static func check(_ result: xl_result) throws {
        guard result == XL_OK else {
            throw XenonLiveError.failed(result, code: "")
        }
    }

    /// The C client reads 60 bytes, whatever it is given.
    private static func check(session: [UInt8]?) throws {
        guard session == nil || session!.count == Int(XL_SESSION_SIZE) else {
            throw XenonLiveError.failed(XL_ERR_ARGUMENT, code: "")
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

extension XenonLiveClient: URLSessionTaskDelegate {
    public func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void
    ) {
        completionHandler(nil)
    }
}
