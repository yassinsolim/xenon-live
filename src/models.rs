//! What goes over the wire. IDs are hexadecimal text: a 64-bit XUID does not
//! survive a JSON number in every client.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

use crate::ApiError;

/// The size of an Xbox 360 `XSESSION_INFO` in bytes.
pub const SESSION_SIZE: usize = 60;
/// The most a rich presence line may hold, in characters.
const RICH_PRESENCE_MAX: usize = 64;

/// An online XUID: `0x0009` over 48 bits of the hash of the player's public key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Xuid(pub u64);

impl Xuid {
    pub const PREFIX: u64 = 0x0009_0000_0000_0000;

    pub fn parse(text: &str) -> Option<Self> {
        let value = fixed_hex::<8>(text).map(u64::from_be_bytes)?;
        (value >> 48 == Self::PREFIX >> 48).then_some(Self(value))
    }
}

impl fmt::Display for Xuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

/// An Xbox 360 title ID (32-bit big-endian, serialized as 8 hexadecimal digits).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TitleId(pub u32);

impl fmt::Display for TitleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:08x}", self.0)
    }
}

/// An Xbox 360 `XSESSION_INFO`, byte for byte: `XNKID` session ID (8 bytes),
/// host `XNADDR` (36 bytes), and `XNKEY` key exchange key (16 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionInfo(pub [u8; SESSION_SIZE]);

impl SessionInfo {
    /// `XNKID sessionID` within `XSESSION_INFO`.
    const SESSION_ID: std::ops::Range<usize> = 0..8;
    /// `XNADDR hostAddress` within `XSESSION_INFO`.
    const HOST_ADDR: std::ops::Range<usize> = 8..44;

    /// Structural check for a 60-byte `XSESSION_INFO`: neither the session ID
    /// nor the host `XNADDR` may be all zeroes. Transport-specific checks
    /// (relay peer IDs, direct IP/port, etc.) are up to the client runtime.
    pub fn check(&self) -> Result<(), ApiError> {
        let empty_id = self.0[Self::SESSION_ID].iter().all(|&b| b == 0);
        let empty_host = self.0[Self::HOST_ADDR].iter().all(|&b| b == 0);
        if empty_id || empty_host {
            return Err(ApiError::bad("bad_session", "xsession_info has an empty session id or host address"));
        }
        Ok(())
    }
}

/// Exactly `N` bytes of hexadecimal text.
pub fn fixed_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    hex::decode_to_slice(text, &mut bytes).ok()?;
    Some(bytes)
}

macro_rules! as_text {
    ($type:ty, $write:expr, $read:expr, $expected:literal) => {
        impl Serialize for $type {
            fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
                to.serialize_str(&$write(self))
            }
        }
        impl<'de> Deserialize<'de> for $type {
            fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
                let text = String::deserialize(from)?;
                $read(&text).ok_or_else(|| D::Error::custom(concat!("expected ", $expected)))
            }
        }
    };
}
as_text!(Xuid, Xuid::to_string, Xuid::parse, "an online XUID as 16 hexadecimal digits");
as_text!(
    TitleId,
    TitleId::to_string,
    |text: &str| fixed_hex(text).map(|b| TitleId(u32::from_be_bytes(b))),
    "a title id as 8 hexadecimal digits"
);
as_text!(
    SessionInfo,
    |s: &SessionInfo| hex::encode(s.0),
    |text: &str| fixed_hex(text).map(SessionInfo),
    "an XSESSION_INFO as 120 hexadecimal digits"
);

/// A player as others see them.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct User {
    pub xuid: Xuid,
    pub gamertag: String,
    pub friend_code: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayState {
    Menus,
    Lobby,
    InMatch,
}

/// What a player is doing, as their client reports it over the WebSocket.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Presence {
    pub title_id: TitleId,
    /// Protocol or build compatibility version for the title; clients should
    /// only join sessions whose version matches their own.
    pub network_version: u32,
    pub state: PlayState,
    #[serde(default)]
    pub rich_presence: String,
    #[serde(default)]
    pub joinable: bool,
    #[serde(default)]
    pub xsession_info: Option<SessionInfo>,
}

impl Presence {
    /// Checks a client's presence and drops a session nobody may join, so it
    /// is neither kept nor shown.
    pub fn checked(mut self) -> Result<Self, ApiError> {
        if self.rich_presence.chars().count() > RICH_PRESENCE_MAX || self.rich_presence.chars().any(char::is_control) {
            return Err(ApiError::bad("bad_presence", "rich_presence is at most 64 printable characters"));
        }
        if !self.joinable {
            self.xsession_info = None;
            return Ok(self);
        }
        match &self.xsession_info {
            Some(session) => session.check()?,
            None => return Err(ApiError::bad("bad_presence", "joinable needs an xsession_info")),
        }
        Ok(self)
    }
}

/// A player with whether they are online, and in what.
#[derive(Clone, Debug, Serialize)]
pub struct Player {
    #[serde(flatten)]
    pub user: User,
    pub online: bool,
    pub presence: Option<Presence>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    PrivateMatch,
    FindGame,
}

/// The game a party's leader is in, for its members to follow.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PartySession {
    pub title_id: TitleId,
    pub network_version: u32,
    pub kind: SessionKind,
    pub xsession_info: SessionInfo,
}

#[derive(Clone, Debug, Serialize)]
pub struct PartyView {
    pub id: String,
    pub leader: Xuid,
    /// The leader's friends may join without an invitation.
    pub open: bool,
    pub max_members: usize,
    /// Grows with every change: a client ignores a party older than its own.
    pub revision: i64,
    /// In the order they joined.
    pub members: Vec<Player>,
    pub session: Option<PartySession>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PartyEvent {
    Joined,
    Left,
    Kicked,
    Promoted,
    Session,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LeftReason {
    Left,
    Kicked,
    TimedOut,
}

/// What an invitation is to.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InviteTo {
    Game { title_id: TitleId, network_version: u32, xsession_info: SessionInfo },
    Party { party_id: String },
}

#[derive(Clone, Debug, Serialize)]
pub struct InviteView {
    pub id: String,
    pub from: User,
    #[serde(flatten)]
    pub to: InviteTo,
    pub expires_in_s: u64,
}

/// `GET /v1/friends`, and part of the WebSocket's `hello`.
#[derive(Clone, Debug, Serialize)]
pub struct FriendsView {
    pub friends: Vec<Player>,
    pub incoming: Vec<User>,
    pub outgoing: Vec<User>,
    pub blocked: Vec<User>,
}

/// What the server sends over the WebSocket.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Push {
    /// The first message: everything the client needs to draw its screens.
    Hello {
        me: User,
        #[serde(flatten)]
        friends: FriendsView,
        party: Option<PartyView>,
        invites: Vec<InviteView>,
    },
    /// A friend or a member of the party came, went or is doing something else.
    Presence {
        player: Player,
    },
    FriendRequest {
        from: User,
    },
    FriendAdded {
        friend: Player,
    },
    /// Neither a friend nor a request any more.
    FriendRemoved {
        xuid: Xuid,
    },
    Invite {
        invite: InviteView,
    },
    Party {
        event: PartyEvent,
        xuid: Xuid,
        party: PartyView,
    },
    PartyLeft {
        party_id: String,
        reason: LeftReason,
    },
    Error {
        code: &'static str,
        message: String,
    },
}

/// What a client sends over the WebSocket.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromClient {
    Presence(Presence),
}

// ---- requests ----

#[derive(Debug, Deserialize)]
pub struct VerifyRequest {
    pub nonce: String,
    pub public_key: String,
    pub signature: String,
}

#[derive(Debug, Deserialize)]
pub struct ProfileRequest {
    pub gamertag: String,
}

/// A player named by either of their IDs.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum WhoRequest {
    Xuid { xuid: Xuid },
    Code { code: String },
}

#[derive(Debug, Deserialize)]
pub struct XuidRequest {
    pub xuid: Xuid,
}

#[derive(Debug, Deserialize)]
pub struct LookupQuery {
    pub code: String,
}

#[derive(Debug, Deserialize)]
pub struct PartyRequest {
    #[serde(default)]
    pub open: bool,
}

#[derive(Debug, Deserialize)]
pub struct PartySessionRequest {
    /// Null when the leader has left the game.
    pub session: Option<PartySession>,
}

#[derive(Debug, Deserialize)]
pub struct InviteRequest {
    pub to: Vec<Xuid>,
    #[serde(flatten)]
    pub what: InviteWhat,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InviteWhat {
    Game {
        title_id: TitleId,
        network_version: u32,
        xsession_info: SessionInfo,
    },
    /// To the party the sender is in.
    Party,
}

/// An Xbox Live-style gamertag: 3 to 15 ASCII characters, starting with a letter.
pub fn check_gamertag(name: &str) -> Result<(), ApiError> {
    let spaced = name.ends_with(' ') || name.contains("  ");
    let first = name.bytes().next().is_some_and(|c| c.is_ascii_alphabetic());
    let known = name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b' ' | b'-' | b'_'));
    if !(3..=15).contains(&name.len()) || !first || !known || spaced {
        return Err(ApiError::bad(
            "bad_gamertag",
            "a gamertag is 3 to 15 letters, digits, single spaces, - or _, and starts with a letter",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gamertags() {
        for good in ["Alice", "Player 7K3Q", "a-b_c", "ABCDEFGHIJKLMNO"] {
            assert!(check_gamertag(good).is_ok(), "{good}");
        }
        for bad in ["", "ab", "ABCDEFGHIJKLMNOP", "1abc", " abc", "abc ", "a  b", "ab\nc", "naïve", "^1red"] {
            assert!(check_gamertag(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_local_xuid_is_not_an_online_one() {
        assert_eq!(Xuid::parse("00090123456789ab"), Some(Xuid(0x0009_0123_4567_89AB)));
        assert_eq!(Xuid::parse("e0000123456789ab"), None);
        assert_eq!(Xuid::parse("90123456789ab"), None);
        assert_eq!(Xuid::parse("+0090123456789ab"), None);
    }

    #[test]
    fn session_info_rejects_empty_id_or_host() {
        let mut valid = [0u8; SESSION_SIZE];
        valid[0] = 0x80;
        valid[8] = 1;
        assert!(SessionInfo(valid).check().is_ok());

        let mut no_id = [0u8; SESSION_SIZE];
        no_id[8] = 1;
        assert_eq!(SessionInfo(no_id).check().unwrap_err().code, "bad_session");

        let mut no_host = [0u8; SESSION_SIZE];
        no_host[0] = 0x80;
        assert_eq!(SessionInfo(no_host).check().unwrap_err().code, "bad_session");
    }
}
