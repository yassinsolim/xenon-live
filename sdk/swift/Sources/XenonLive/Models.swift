// The objects of PROTOCOL.md. XUIDs and title IDs are its hexadecimal texts, times are Unix seconds.
import Foundation

public struct User: Codable, Equatable {
    public let xuid: String
    public let gamertag: String
    public let friendCode: String
}

public struct Presence: Codable, Equatable {
    public let titleId: String
    public let networkVersion: UInt32
    public let state: String
    public let richPresence: String?
    public let joinable: Bool
    public let xsessionInfo: String?
}

public struct Player: Codable, Equatable {
    public let xuid: String
    public let gamertag: String
    public let friendCode: String
    public let online: Bool
    /// "online", "away", "busy" or "offline".
    public let status: String
    public let avatarId: Int
    public let presence: Presence?
}

public struct Friends: Codable {
    public let friends: [Player]
    public let incoming: [User]
    public let outgoing: [User]
    public let blocked: [User]
}

public struct RecentGame: Codable {
    public let titleId: String
    public let titleName: String?
    public let lastPlayedAt: Int64?
    public let unlockedCount: Int
    public let gamerscore: Int64
}

public struct GamerCard: Codable {
    public let xuid: String
    public let gamertag: String
    public let friendCode: String
    public let online: Bool
    public let status: String
    public let avatarId: Int
    public let presence: Presence?
    public let motto: String
    public let bio: String
    /// "recreation", "pro", "underground" or "family".
    public let zone: String
    /// Only on the player's own.
    public let appearance: String?
    public let createdAt: Int64?
    public let gamerscore: Int64
    public let isFriend: Bool
    public let recentGames: [RecentGame]
}

/// What is nil stays as it is.
public struct ProfileChange {
    public var gamertag: String?
    public var motto: String?
    public var bio: String?
    public var zone: String?
    public var appearance: String?
    public var avatarId: UInt8?
    public init() {}
}

public struct Achievement: Codable, Identifiable {
    public let id: UInt32
    /// nil for a secret one, and where the server has no manifest of the title.
    public let name: String?
    public let description: String?
    public let gamerscore: Int?
    public let secret: Bool
    public let rarityPct: Double
    public let unlocked: Bool
    public let unlockedAt: Int64?
}

public struct Achievements: Codable {
    public let titleId: String
    public let titleName: String?
    public let unlockedCount: Int
    public let totalCount: Int?
    public let gamerscore: Int64
    public let totalGamerscore: Int64?
    public let achievements: [Achievement]
}

/// What a toast is made of.
public struct UnlockedAchievement: Codable, Equatable {
    public let titleId: String
    public let titleName: String?
    public let id: UInt32
    public let name: String?
    public let description: String?
    public let gamerscore: Int
    public let unlockedAt: Int64
    public let rarityPct: Double
}

public struct Unlocks: Codable {
    public let unlocked: [UnlockedAchievement]
    /// The player's new total.
    public let gamerscore: Int64
}

public struct ScoreResult: Codable {
    public let updated: Bool
    public let score: Int64
    public let rank: Int64
    public let totalEntries: Int64
}

public struct Leaderboard: Codable {
    public struct Entry: Codable {
        public let rank: Int64
        public let xuid: String
        public let gamertag: String
        public let friendCode: String
        public let avatarId: Int
        public let score: Int64
        public let updatedAt: Int64
    }

    public let titleId: String
    public let titleName: String?
    public let boardId: String
    public let mode: String
    public let totalEntries: Int64
    public let myRank: Int64?
    public let entries: [Entry]
}

public struct Lobby: Codable {
    public let lobbyId: String
    public let lobbyCode: String
    public let host: User
    public let hostAvatarId: Int
    public let titleId: String
    public let titleName: String?
    public let networkVersion: UInt32
    public let mode: String
    public let map: String
    public let region: String
    public let label: String
    public let players: Int
    public let maxPlayers: Int
    public let joinable: Bool
    public let `private`: Bool
    /// Another client's: check it before using it.
    public let xsessionInfo: String?
    public let joinToken: String?
}

struct Lobbies: Codable {
    let lobbies: [Lobby]
}

/// How other players get in.
public enum LobbyJoin {
    /// The 60 bytes of an XSESSION_INFO.
    case session([UInt8])
    /// Whatever the port's network layer joins with, up to 128 characters.
    case token(String)
}

public struct LobbyOptions {
    public var title: UInt32
    public var networkVersion: UInt32
    public var join: LobbyJoin
    public var players: UInt32
    public var maxPlayers: UInt32
    public var mode: String?
    public var map: String?
    public var region: String?
    public var label: String?
    /// Listed, but not to be joined.
    public var closed = false
    /// For those who have its code.
    public var unlisted = false

    public init(title: UInt32, networkVersion: UInt32, join: LobbyJoin, players: UInt32, maxPlayers: UInt32) {
        self.title = title
        self.networkVersion = networkVersion
        self.join = join
        self.players = players
        self.maxPlayers = maxPlayers
    }
}

public struct RecentPlayer: Codable {
    public let xuid: String
    public let gamertag: String
    public let friendCode: String
    public let online: Bool
    public let avatarId: Int
    public let gamerscore: Int64
    public let isFriend: Bool
    public let titleId: String
    public let titleName: String?
    public let metAt: Int64
}

struct RecentPlayers: Codable {
    let players: [RecentPlayer]
}

public struct Message: Codable {
    public let id: String
    public let from: User
    public let text: String
    public let sentAt: Int64
    public let read: Bool
}

public struct Inbox: Codable {
    public let unread: Int
    public let messages: [Message]
}

public struct Invite: Codable {
    public let id: String
    public let from: User
    /// "game" or "party".
    public let kind: String
    public let titleId: String?
    public let networkVersion: UInt32?
    public let xsessionInfo: String?
    public let partyId: String?
}

public struct Device: Codable {
    public let keyId: Int64
    public let label: String
    public let addedAt: Int64?
    public let current: Bool
}

struct Devices: Codable {
    let devices: [Device]
}

public struct LinkCode: Codable {
    public let code: String
    public let expiresInS: Int
}

public struct Save: Codable {
    public let titleId: String
    public let titleName: String?
    public let slot: String
    public let version: Int64
    public let size: Int
    public let updatedAt: Int64
}

public struct Saves: Codable {
    public let used: Int64
    public let quota: Int64
    public let maxSlots: Int
    public let saves: [Save]
}

struct SaveData: Codable {
    let version: Int64
    let nonce: String
    let sha256: String
    let data: Data
}
