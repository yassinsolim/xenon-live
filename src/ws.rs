//! Who is connected, what they are playing and what they are told.

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, Utf8Bytes, WebSocket},
    },
    response::Response,
};
use tokio::{
    sync::mpsc,
    time::{MissedTickBehavior, timeout},
};

use crate::{
    ApiError, App, Core,
    auth::Device,
    db::Party,
    limit::Bucket,
    models::{
        Appearance, FriendsView, FromClient, InviteTo, InviteView, LeftReason, PartyEvent, PartyView, Player, Presence,
        Push, Status, TitleId, User, Xuid,
    },
};

/// Xbox Live's party size.
pub const PARTY_MAX: usize = 8;
/// Multiple devices (e.g. PC and handheld), plus one stale socket during reconnect.
const SOCKETS_PER_USER: usize = 3;
/// What may wait for a client that does not read; past it they are cut off, and
/// get everything anew when they come back.
const QUEUE: usize = 64;
const MESSAGE_MAX: usize = 4096;
const INVITES_PER_USER: usize = 20;
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// The players the web pages may show as the last ones on a leaderboard.
const SCORED: usize = 32;

struct Socket {
    id: u64,
    /// The key of the device it is from.
    key: i64,
    /// None once cut off: its task ends when it sees the queue closed.
    queue: Option<mpsc::Sender<Utf8Bytes>>,
    /// With its place in the order of all updates: the newest is the player's.
    presence: Option<(u64, Presence)>,
}

struct Invite {
    id: String,
    from: User,
    to: InviteTo,
    expires: Instant,
}

/// What of a player's profile is shown wherever they are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Look {
    pub avatar_id: u8,
    pub appearance: Appearance,
}

/// A score that a leaderboard took, for the web pages to tell who played last.
#[derive(Clone, Copy, Debug)]
pub struct Scored {
    pub who: Xuid,
    pub title: TitleId,
    pub at: i64,
}

pub struct Hub {
    sockets: HashMap<Xuid, Vec<Socket>>,
    invites: HashMap<Xuid, Vec<Invite>>,
    /// When a player who may have a place in a party was last here.
    away: HashMap<Xuid, Instant>,
    /// Of every player who has changed theirs.
    looks: HashMap<Xuid, Look>,
    started: Instant,
    invite_ttl: Duration,
    order: u64,
    /// The last first, each player once. Nothing of it is stored.
    scored: VecDeque<Scored>,
}

impl Hub {
    pub fn new(invite_ttl: Duration, looks: HashMap<Xuid, Look>) -> Self {
        Self {
            sockets: HashMap::new(),
            invites: HashMap::new(),
            away: HashMap::new(),
            looks,
            started: Instant::now(),
            invite_ttl,
            order: 0,
            scored: VecDeque::new(),
        }
    }

    /// As others may know it.
    pub fn is_online(&self, who: Xuid) -> bool {
        self.sockets.contains_key(&who) && !self.hides(who)
    }

    pub fn look(&self, who: Xuid) -> Look {
        self.looks.get(&who).copied().unwrap_or_default()
    }

    pub fn set_look(&mut self, who: Xuid, look: Look) {
        self.looks.insert(who, look);
    }

    pub fn hides(&self, who: Xuid) -> bool {
        self.look(who).appearance == Appearance::AppearOffline
    }

    pub fn online(&self) -> usize {
        self.sockets.len()
    }

    /// Notes who a leaderboard took a score of: no more than it shows itself.
    pub fn scored(&mut self, one: Scored) {
        if !self.hides(one.who) {
            self.scored.retain(|other| other.who != one.who);
            self.scored.push_front(one);
            self.scored.truncate(SCORED);
        }
    }

    pub fn scorers(&self) -> impl Iterator<Item = &Scored> {
        self.scored.iter().filter(|one| !self.hides(one.who))
    }

    /// Makes a player of the showcase look connected.
    pub(crate) fn pretend(&mut self, who: Xuid) {
        let id = self.next();
        self.sockets.entry(who).or_default().push(Socket { id, key: 0, queue: None, presence: None });
    }

    fn next(&mut self) -> u64 {
        self.order += 1;
        self.order
    }

    // ---- sockets ----

    fn presence(&self, who: Xuid) -> Option<&Presence> {
        let newest =
            self.sockets.get(&who)?.iter().filter_map(|s| s.presence.as_ref()).max_by_key(|(order, _)| *order)?;
        Some(&newest.1)
    }

    pub fn player(&self, user: User) -> Player {
        let look = self.look(user.xuid);
        let status = match look.appearance {
            _ if !self.sockets.contains_key(&user.xuid) => Status::Offline,
            Appearance::Online => Status::Online,
            Appearance::Away => Status::Away,
            Appearance::Busy => Status::Busy,
            Appearance::AppearOffline => Status::Offline,
        };
        let online = status != Status::Offline;
        let presence = if online { self.presence(user.xuid).cloned() } else { None };
        Player { online, status, avatar_id: look.avatar_id, presence, user }
    }

    /// A player as one sees them who is not told what they are doing.
    pub fn stranger(&self, user: User) -> Player {
        let avatar_id = self.look(user.xuid).avatar_id;
        Player { online: false, status: Status::Offline, avatar_id, presence: None, user }
    }

    /// Cuts off a device that is no longer the player's.
    pub fn cut(&mut self, who: Xuid, key: i64) {
        for socket in self.sockets.get_mut(&who).into_iter().flatten().filter(|socket| socket.key == key) {
            socket.queue = None;
        }
    }

    pub fn party(&self, party: &Party) -> PartyView {
        PartyView {
            id: party.id.clone(),
            leader: party.leader,
            open: party.open,
            max_members: PARTY_MAX,
            revision: party.revision,
            members: party.members.iter().map(|user| self.player(user.clone())).collect(),
            session: party.session.clone(),
        }
    }

    fn text(push: &Push) -> Utf8Bytes {
        serde_json::to_string(push).expect("a push is plain data").into()
    }

    fn send_text(&mut self, who: Xuid, text: &Utf8Bytes) {
        for socket in self.sockets.get_mut(&who).into_iter().flatten() {
            if socket.queue.as_ref().is_some_and(|queue| queue.try_send(text.clone()).is_err()) {
                socket.queue = None;
            }
        }
    }

    pub fn send(&mut self, who: Xuid, push: &Push) {
        if self.sockets.contains_key(&who) {
            self.send_text(who, &Self::text(push));
        }
    }

    pub fn send_party(&mut self, party: &Party, event: PartyEvent, about: Xuid) {
        let text = Self::text(&Push::Party { event, xuid: about, party: self.party(party) });
        for member in &party.members {
            self.send_text(member.xuid, &text);
        }
    }

    /// Notes that a player took a place in a party, connected or not.
    pub fn seen(&mut self, who: Xuid) {
        if !self.sockets.contains_key(&who) {
            self.away.insert(who, Instant::now());
        }
    }

    // ---- invitations ----

    /// Keeps an invitation for ten minutes: the title it is to is often another
    /// executable that launches for it and connects afterwards.
    pub fn invite(&mut self, recipient: Xuid, from: User, to: InviteTo) -> String {
        let id = hex::encode(crate::random::<16>());
        let invite = Invite { id: id.clone(), from, to, expires: Instant::now() + self.invite_ttl };
        let push = Push::Invite { invite: invite.view() };
        let kept = self.invites.entry(recipient).or_default();
        // A second invitation from the same player takes the first's place.
        kept.retain(|old| {
            old.from.xuid != invite.from.xuid || std::mem::discriminant(&old.to) != std::mem::discriminant(&invite.to)
        });
        if kept.len() == INVITES_PER_USER {
            kept.remove(0);
        }
        kept.push(invite);
        self.send(recipient, &push);
        id
    }

    pub fn invites(&self, who: Xuid) -> Vec<InviteView> {
        let now = Instant::now();
        self.invites.get(&who).into_iter().flatten().filter(|i| i.expires > now).map(Invite::view).collect()
    }

    pub fn dismiss(&mut self, who: Xuid, id: &str) -> bool {
        self.drop_invites(who, |invite| invite.id == id)
    }

    pub fn invited_to(&self, who: Xuid, party: &str) -> bool {
        let now = Instant::now();
        self.invites.get(&who).is_some_and(|kept| kept.iter().any(|i| i.expires > now && i.to.is_party(party)))
    }

    pub fn drop_party_invites(&mut self, who: Xuid, party: &str) {
        self.drop_invites(who, |invite| invite.to.is_party(party));
    }

    pub fn drop_invites_from(&mut self, who: Xuid, from: Xuid) {
        self.drop_invites(who, |invite| invite.from.xuid == from);
    }

    fn drop_invites(&mut self, who: Xuid, which: impl Fn(&Invite) -> bool) -> bool {
        let Some(kept) = self.invites.get_mut(&who) else { return false };
        let before = kept.len();
        kept.retain(|invite| !which(invite));
        let dropped = kept.len() < before;
        if kept.is_empty() {
            self.invites.remove(&who);
        }
        dropped
    }
}

impl Invite {
    fn view(&self) -> InviteView {
        InviteView {
            id: self.id.clone(),
            from: self.from.clone(),
            to: self.to.clone(),
            expires_in_s: self.expires.saturating_duration_since(Instant::now()).as_secs(),
        }
    }
}

impl InviteTo {
    fn is_party(&self, id: &str) -> bool {
        matches!(self, Self::Party { party_id } if party_id == id)
    }
}

impl Core {
    pub fn friends_view(&self, who: Xuid) -> Result<FriendsView, ApiError> {
        Ok(FriendsView {
            friends: self.db.friends(who)?.into_iter().map(|user| self.hub.player(user)).collect(),
            incoming: self.db.incoming(who)?,
            outgoing: self.db.outgoing(who)?,
            blocked: self.db.blocked(who)?,
        })
    }

    /// Tells a player's friends and their party how they are now.
    pub fn announce(&mut self, who: Xuid) -> Result<(), ApiError> {
        let Some(user) = self.db.user(who)? else { return Ok(()) };
        let text = Hub::text(&Push::Presence { player: self.hub.player(user) });
        let mut told = self.db.friends(who)?;
        if let Some(party) = self.db.party_of(who)? {
            told.extend(party.members.into_iter().filter(|m| m.xuid != who));
        }
        told.sort_unstable_by_key(|user| user.xuid.0);
        told.dedup_by_key(|user| user.xuid);
        for user in told {
            self.hub.send_text(user.xuid, &text);
        }
        Ok(())
    }

    /// Announces what a player does. One who appears offline does nothing that
    /// others could notice, not even going offline again.
    fn moved(&mut self, who: Xuid) -> Result<(), ApiError> {
        if self.hub.hides(who) { Ok(()) } else { self.announce(who) }
    }

    /// Takes a player out of their party and tells everyone. False when they were in none.
    pub fn leave(&mut self, who: Xuid, reason: LeftReason) -> Result<bool, ApiError> {
        let Some(left) = self.db.remove_member(who)? else { return Ok(false) };
        // Before the next party's: a client that has moved on must not take this for that one.
        self.hub.send(who, &Push::PartyLeft { party_id: left.id, reason });
        if let Some(rest) = left.rest {
            let event = if reason == LeftReason::Kicked { PartyEvent::Kicked } else { PartyEvent::Left };
            self.hub.send_party(&rest, event, who);
        }
        Ok(true)
    }

    fn connect(&mut self, who: Xuid, key: i64) -> Result<(u64, mpsc::Receiver<Utf8Bytes>), ApiError> {
        // The device may have been revoked while the connection was being made.
        self.db.live_key(who, Some(key))?.ok_or_else(ApiError::unauthorized)?;
        let me = self.db.user(who)?.ok_or_else(ApiError::unauthorized)?;
        let friends = self.friends_view(who)?;
        let party = self.db.party_of(who)?;
        // Nothing below may fail: whoever is in the map has a task that takes them out again.
        let id = self.hub.next();
        let (queue, waiting) = mpsc::channel(QUEUE);
        let sockets = self.hub.sockets.entry(who).or_default();
        let first = sockets.is_empty();
        if sockets.iter().filter(|s| s.queue.is_some()).count() >= SOCKETS_PER_USER
            && let Some(oldest) = sockets.iter_mut().find(|s| s.queue.is_some())
        {
            oldest.queue = None;
        }
        sockets.push(Socket { id, key, queue: Some(queue.clone()), presence: None });
        self.hub.away.remove(&who);
        // First in the queue, so that every later push is about this state.
        let party = party.map(|party| self.hub.party(&party));
        let hello = Push::Hello { me, friends, party, invites: self.hub.invites(who) };
        _ = queue.try_send(Hub::text(&hello));
        if first {
            _ = self.moved(who);
        }
        Ok((id, waiting))
    }

    fn disconnect(&mut self, who: Xuid, id: u64) -> Result<(), ApiError> {
        let before = self.hub.presence(who).cloned();
        let Some(sockets) = self.hub.sockets.get_mut(&who) else { return Ok(()) };
        sockets.retain(|socket| socket.id != id);
        if sockets.is_empty() {
            self.hub.sockets.remove(&who);
            self.hub.seen(who);
            self.lobbies.close_of(who);
            self.moved(who)
        } else if self.hub.presence(who) != before.as_ref() {
            self.moved(who)
        } else {
            Ok(())
        }
    }

    fn set_presence(&mut self, who: Xuid, id: u64, presence: Presence) -> Result<(), ApiError> {
        let before = self.hub.presence(who).cloned();
        let order = self.hub.next();
        let socket = self.hub.sockets.get_mut(&who).and_then(|all| all.iter_mut().find(|s| s.id == id));
        let Some(socket) = socket else { return Ok(()) };
        let title = presence.title_id;
        socket.presence = Some((order, presence));
        // One who has played too many titles for another is still seen in it.
        self.played(who, title)?;
        if self.hub.presence(who) == before.as_ref() { Ok(()) } else { self.moved(who) }
    }

    /// Drops invitations, lobbies, pairing codes and messages that are over, and
    /// players who have been gone from their party for `grace`.
    pub fn sweep(&mut self, grace: Duration) -> Result<(), ApiError> {
        self.lobbies.sweep();
        self.links.sweep();
        self.db.drop_old_messages()?;
        let now = Instant::now();
        self.hub.invites.retain(|_, kept| {
            kept.retain(|invite| invite.expires > now);
            !kept.is_empty()
        });
        for who in self.db.party_members()? {
            // Nobody was seen before a restart: their time starts with the server's.
            let since = self.hub.away.get(&who).copied().unwrap_or(self.hub.started);
            if !self.hub.sockets.contains_key(&who) && now - since >= grace {
                self.leave(who, LeftReason::TimedOut)?;
            }
        }
        self.hub.away.retain(|_, since| now - *since < grace);
        Ok(())
    }
}

pub async fn upgrade(
    State(app): State<Arc<App>>,
    device: Device,
    socket: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    if app.core().hub.sockets.values().map(Vec::len).sum::<usize>() >= app.config.max_sockets {
        return Err(ApiError::busy());
    }
    Ok(socket
        .max_message_size(MESSAGE_MAX)
        .max_frame_size(MESSAGE_MAX)
        // 128 KiB each by default, which every idle player would hold on to.
        .read_buffer_size(MESSAGE_MAX)
        .write_buffer_size(MESSAGE_MAX)
        .on_upgrade(move |socket| serve(app, device, socket)))
}

async fn serve(app: Arc<App>, Device { who, key }: Device, mut socket: WebSocket) {
    let connected = app.core().connect(who, key);
    let Ok((id, mut waiting)) = connected else { return };
    let rate = app.config.socket_rate;
    let mut allowance = Bucket::full(rate);
    let mut heard = Instant::now();
    let mut ping = tokio::time::interval(app.config.ping_every);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let answer = tokio::select! {
            text = waiting.recv() => match text {
                Some(text) => Message::Text(text),
                None => break,
            },
            got = socket.recv() => {
                heard = Instant::now();
                match got {
                    Some(Ok(Message::Text(text))) => {
                        // Dropping a message would leave a wrong presence up: a client this fast is broken.
                        if !allowance.take(rate) {
                            break;
                        }
                        match received(&app, who, id, &text) {
                            Ok(()) => continue,
                            Err(error) => Message::Text(Hub::text(&Push::Error { code: error.code, message: error.message })),
                        }
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    // Closed, broken, too large or binary.
                    _ => break,
                }
            },
            _ = ping.tick() => {
                if heard.elapsed() > app.config.silence {
                    break;
                }
                Message::Ping(Default::default())
            },
        };
        if !matches!(timeout(SEND_TIMEOUT, socket.send(answer)).await, Ok(Ok(()))) {
            break;
        }
    }
    // A failure is in the log already (`ApiError`'s From), and there is nobody left to tell.
    _ = app.core().disconnect(who, id);
}

fn received(app: &App, who: Xuid, id: u64, text: &str) -> Result<(), ApiError> {
    let FromClient::Presence(presence) =
        serde_json::from_str(text).map_err(|error| ApiError::bad("bad_message", error.to_string()))?;
    app.core().set_presence(who, id, presence.checked()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{PlayState, TitleId};

    fn user(n: u64) -> User {
        User { xuid: Xuid(Xuid::PREFIX | n), gamertag: format!("Player {n}"), friend_code: format!("0000-{n:04}") }
    }

    #[test]
    fn a_player_keeps_the_newest_invitations_and_one_of_each_sender() {
        let mut hub = Hub::new(Duration::from_secs(60), HashMap::new());
        let me = user(1).xuid;
        let party = |n: u64| InviteTo::Party { party_id: format!("p{n}") };
        for n in 0..INVITES_PER_USER as u64 + 5 {
            hub.invite(me, user(100 + n), party(n));
        }
        let again = hub.invite(me, user(110), party(99));
        let kept = hub.invites(me);
        assert_eq!(kept.len(), INVITES_PER_USER);
        assert_eq!(kept[0].from, user(105));
        assert_eq!(kept.iter().filter(|i| i.from == user(110)).count(), 1);
        assert_eq!(kept.last().unwrap().id, again);
        assert!(hub.invited_to(me, "p99") && !hub.invited_to(me, "p10"));
    }

    #[test]
    fn a_client_that_does_not_read_is_cut_off() {
        let mut hub = Hub::new(Duration::from_secs(60), HashMap::new());
        let me = user(1).xuid;
        let (queue, mut waiting) = mpsc::channel(2);
        hub.sockets.insert(me, vec![Socket { id: 1, key: 1, queue: Some(queue), presence: None }]);
        for _ in 0..3 {
            hub.send(me, &Push::FriendRemoved { xuid: user(2).xuid });
        }
        assert!(waiting.try_recv().is_ok() && waiting.try_recv().is_ok());
        assert_eq!(waiting.try_recv(), Err(mpsc::error::TryRecvError::Disconnected));
    }

    #[test]
    fn the_newest_presence_is_the_players() {
        let mut hub = Hub::new(Duration::from_secs(60), HashMap::new());
        let me = user(1);
        let playing = |title: u32| Presence {
            title_id: TitleId(title),
            network_version: 1,
            state: PlayState::Menus,
            rich_presence: String::new(),
            joinable: false,
            xsession_info: None,
        };
        let socket = |id, order, title| Socket { id, key: 1, queue: None, presence: Some((order, playing(title))) };
        hub.sockets.insert(me.xuid, vec![socket(1, 9, 0xA), socket(2, 5, 0xB)]);
        assert_eq!(hub.player(me).presence, Some(playing(0xA)));
    }
}
