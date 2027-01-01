// swift test. With XENON_LIVE_TEST_URL and XENON_LIVE_TEST_AUDIENCE also against a server, which gets new players.
import CXenonLive
import Combine
import CryptoKit
import XCTest

@testable import XenonLive

final class XenonLiveTests: XCTestCase {
    private func event(_ type: xl_event_type, _ json: String) -> XenonLiveEvent {
        json.withCString { text in
            var event = xl_event()
            event.type = type
            event.json = xl_json(data: text, size: strlen(text))
            return XenonLiveEvent(event)
        }
    }

    func testUnlocksBecomeAToast() throws {
        let json = #"""
            {"type":"achievement","gamerscore":60,"unlocked":[{"title_id":"58455042","title_name":"Example Racer",
            "id":2,"name":"Clean \"Sheet\"","description":null,"gamerscore":40,"unlocked_at":1798600000,"rarity_pct":12.5},
            {"title_id":"58455042","title_name":null,"id":9,"name":null,"description":null,"gamerscore":0,
            "unlocked_at":1798600000,"rarity_pct":100.0}]}
            """#
        guard case .achievements(let unlocks) = event(XL_EVENT_ACHIEVEMENT, json) else {
            return XCTFail("not read as unlocks")
        }
        XCTAssertEqual(unlocks.gamerscore, 60)
        XCTAssertEqual(unlocks.unlocked.map(AchievementToast.line), ["40 G - Clean \"Sheet\"", "0 G - Achievement 9"])

        let toasts = AchievementToasts(seconds: 0.05)
        toasts.show(unlocks)
        XCTAssertEqual(toasts.current?.id, 2)
        let over = expectation(description: "both were shown")
        var shown: [UInt32?] = []
        let watch = toasts.$current.sink { current in
            shown.append(current?.id)
            if current == nil { over.fulfill() }
        }
        wait(for: [over], timeout: 5)
        watch.cancel()
        XCTAssertEqual(shown, [2, 9, nil])
    }

    func testAFrameOfALaterServerIsNotLost() {
        guard case .friendRemoved(let xuid) = event(XL_EVENT_FRIEND_REMOVED, #"{"xuid":"0009000000000001"}"#) else {
            return XCTFail("not read")
        }
        XCTAssertEqual(xuid, "0009000000000001")
        guard case .other(XL_EVENT_PRESENCE, let json) = event(XL_EVENT_PRESENCE, #"{"player":{"xuid":7}}"#) else {
            return XCTFail("made something of it")
        }
        XCTAssertEqual(String(decoding: json, as: UTF8.self), #"{"player":{"xuid":7}}"#)
    }

    func testSavesAreThoseOfTheOtherSDKs() throws {
        // AES-256-GCM, test case 14 of the specification: the text, then the tag.
        let cipher = try SaveCipher(keyData: Data(count: 32))
        let known = Data([
            0xce, 0xa7, 0x40, 0x3d, 0x4d, 0x60, 0x6b, 0x6e, 0x07, 0x4e, 0xc5, 0xd3, 0xba, 0xf3, 0x9d, 0x18,
            0xd0, 0xd1, 0xc8, 0xa7, 0x99, 0x99, 0x6b, 0xf0, 0x26, 0x5b, 0x98, 0xb5, 0xd4, 0x8a, 0xb9, 0x19,
        ])
        XCTAssertEqual(try cipher.decrypt(known, nonce: Data(count: 12)), Data(count: 16))

        let (data, nonce) = try cipher.encrypt(Data("lap 3".utf8))
        XCTAssertEqual(try cipher.decrypt(data, nonce: nonce), Data("lap 3".utf8))
        XCTAssertThrowsError(try SaveCipher().decrypt(data, nonce: nonce))
        XCTAssertThrowsError(try cipher.decrypt(data.dropLast(), nonce: nonce))
        XCTAssertThrowsError(try SaveCipher(keyData: Data(count: 31)))
    }

    @MainActor
    func testTwoPlayersOnAServer() async throws {
        let environment = ProcessInfo.processInfo.environment
        guard let url = environment["XENON_LIVE_TEST_URL"], let audience = environment["XENON_LIVE_TEST_AUDIENCE"] else {
            throw XCTSkip("no XENON_LIVE_TEST_URL")
        }
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: folder) }
        func player(_ name: String) throws -> XenonLiveClient {
            try XenonLiveClient(
                url: url, audience: audience, key: .software(P256.Signing.PrivateKey()),
                folder: folder.appendingPathComponent(name))
        }
        let (a, b) = (try player("a"), try player("b"))
        defer {
            a.close()
            b.close()
        }
        func until(_ what: String, _ done: () -> Bool) async throws {
            let end = Date() + 15
            while !done() {
                guard Date() < end else {
                    XCTFail("never: \(what)")
                    throw CancellationError()
                }
                try await Task.sleep(nanoseconds: 10_000_000)
            }
        }
        let polling = Task { @MainActor in
            while !Task.isCancelled {
                a.poll()
                b.poll()
                try? await Task.sleep(nanoseconds: 10_000_000)
            }
        }
        defer { polling.cancel() }

        var toast: UnlockedAchievement?
        var added: Player?
        var message: Message?
        a.onEvent = { event in
            switch event {
            case .achievements(let unlocks): toast = unlocks.unlocked.first
            case .friendAdded(let friend): added = friend
            case .message(let new): message = new
            default: break
            }
        }

        // Unlocked before there is a session: kept, then delivered.
        let title: UInt32 = 0x5845_5042
        try a.unlock(title: title, achievement: 1, gamerscore: 10)
        XCTAssertEqual(a.unlocksWaiting, 1)
        a.start()
        b.start()
        try await until("connected") { a.connected && b.connected }
        try await until("the toast") { toast != nil }
        XCTAssertEqual(toast?.id, 1)
        try await until("delivered") { a.unlocksWaiting == 0 }

        var change = ProfileChange()
        change.motto = "Seitwärts"
        change.avatarId = 7
        let card = try await a.changeProfile(change)
        XCTAssertEqual(card.motto, "Seitwärts")
        XCTAssertEqual(card.avatarId, 7)
        XCTAssertEqual(card.gamerscore, 10)
        let list = try await b.achievements(title: title, of: a.friendCode)
        XCTAssertEqual(list.achievements.first { $0.id == 1 }?.unlocked, true)

        try await b.requestFriend(a.friendCode)
        let friends = try await a.acceptFriend(b.xuid)
        XCTAssertEqual(friends.friends.map(\.friendCode), [b.friendCode])
        try await until("friends") { added != nil }
        try await b.sendMessage(to: a.xuid, "Another lap?")
        try await until("the message") { message != nil }
        XCTAssertEqual(message?.text, "Another lap?")

        let score = try await a.submitScore(title: title, board: "swift.test", score: -5, mode: "best_low")
        XCTAssertTrue(score.updated)
        let board = try await b.leaderboard(title: title, board: "swift.test", scope: "friends")
        XCTAssertEqual(board.entries.map(\.score), [-5])

        var options = LobbyOptions(title: title, networkVersion: 1, join: .token("relay-1"), players: 1, maxPlayers: 8)
        options.map = "harbor"
        let lobby = try await a.openLobby(options)
        let found = try await b.lobby(code: lobby.lobbyCode)
        XCTAssertEqual(found.joinToken, "relay-1")
        XCTAssertEqual(found.map, "harbor")
        let listed = try await b.lobbies(title: title, networkVersion: 1)
        XCTAssertTrue(listed.contains { $0.lobbyId == lobby.lobbyId })
        options.join = .session([1, 2, 3])
        do {
            _ = try await a.updateLobby(options)
            XCTFail("took a session of three bytes")
        } catch XenonLiveError.failed(let result, _) {
            XCTAssertEqual(result, XL_ERR_ARGUMENT)
        }
        try await a.closeLobby()

        let cipher = SaveCipher()
        let stored = try await a.putSave(title: title, slot: "slot1", Data("lap 3".utf8), after: 0, cipher: cipher)
        let back = try await a.save(title: title, slot: "slot1", cipher: cipher)
        XCTAssertEqual(back.save, Data("lap 3".utf8))
        XCTAssertEqual(back.version, stored.version)
        do {
            _ = try await a.putSave(title: title, slot: "slot1", Data("lap 1".utf8), after: 0, cipher: cipher)
            XCTFail("replaced a newer save")
        } catch XenonLiveError.failed(let result, let code) {
            XCTAssertEqual(result, XL_ERR_REFUSED)
            XCTAssertEqual(code, "version_conflict")
        }
    }
}
