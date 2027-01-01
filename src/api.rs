//! The HTTP half: everything a player does that is not their live presence.

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
};

use axum::{
    Json,
    extract::{ConnectInfo, FromRequest, FromRequestParts, Path, Query, Request, State},
    http::{StatusCode, request::Parts},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    ApiError, App, Core,
    auth::{self, Caller, PublicKey},
    db::{Party, Requested},
    models::{
        FriendsView, InviteRequest, InviteTo, InviteWhat, LeftReason, LookupQuery, PartyEvent, PartyRequest,
        PartySessionRequest, PartyView, ProfileRequest, Push, User, VerifyRequest, WhoRequest, Xuid, XuidRequest,
        check_gamertag,
    },
    ws::PARTY_MAX,
};

/// Xbox Live's classic friend-list cap.
const FRIENDS_MAX: usize = 100;
const OUTGOING_MAX: usize = 50;
const INCOMING_MAX: usize = 100;
/// The recipients one invitation may name.
const INVITE_MAX: usize = 32;

pub type Answer<T, E = ApiError> = Result<Json<T>, E>;

/// A JSON body, refused in the API's own form.
pub struct Body<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Body<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        match Json::from_request(request, state).await {
            Ok(Json(body)) => Ok(Self(body)),
            Err(error) => Err(ApiError::new(error.status(), "bad_request", error.body_text())),
        }
    }
}

/// A query string, refused in the API's own form.
pub struct Params<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for Params<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        match Query::from_request_parts(parts, state).await {
            Ok(Query(query)) => Ok(Self(query)),
            Err(error) => Err(ApiError::bad("bad_request", error.body_text())),
        }
    }
}

/// The client's address, for rate limits only: of an IPv6 address the /64, which
/// is what one client is given. The server listens on loopback behind a reverse
/// proxy (such as Caddy) that overwrites `X-Forwarded-For` with the peer address
/// it sees.
pub struct Client(pub IpAddr);

impl<S: Send + Sync> FromRequestParts<S> for Client {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let forwarded = parts
            .headers
            .get("x-forwarded-for")
            .and_then(|value| value.to_str().ok()?.rsplit(',').next()?.trim().parse().ok());
        let peer = || parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|info| info.0.ip());
        let address: IpAddr = forwarded.or_else(peer).unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        Ok(Self(match address.to_canonical() {
            IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() & (u128::MAX << 64))),
            v4 => v4,
        }))
    }
}

pub async fn health(State(app): State<Arc<App>>) -> Answer<Value> {
    let core = app.core();
    core.db.users()?;
    Ok(Json(json!({ "status": "ok", "online": core.hub.online() })))
}

// ---- signing in ----

pub async fn challenge(State(app): State<Arc<App>>, Client(address): Client) -> Answer<Value> {
    app.limits.auth.take(address)?;
    let nonce = app.challenges().issue(app.config.challenge_ttl)?;
    Ok(Json(json!({ "nonce": nonce, "expires_in_s": app.config.challenge_ttl.as_secs() })))
}

#[derive(Serialize)]
pub struct SignedIn {
    token: String,
    expires_in_s: u64,
    new: bool,
    #[serde(flatten)]
    me: User,
}

impl SignedIn {
    /// `linked` is the ID of the key, when it is not the one the account was made with.
    pub fn new(app: &App, me: User, linked: Option<i64>, new: bool) -> Self {
        Self { token: app.tokens.issue(me.xuid, linked), expires_in_s: app.tokens.ttl.as_secs(), new, me }
    }
}

pub fn bad_signature() -> ApiError {
    ApiError::new(StatusCode::UNAUTHORIZED, "bad_signature", "the nonce or its signature is not good")
}

pub fn parse_key(text: &str) -> Result<PublicKey, ApiError> {
    PublicKey::parse(text)
        .ok_or_else(|| ApiError::bad("bad_key", "public_key is a P-256 point in SEC1 form, in hexadecimal"))
}

pub async fn verify(
    State(app): State<Arc<App>>,
    Client(address): Client,
    Body(request): Body<VerifyRequest>,
) -> Answer<SignedIn> {
    app.limits.auth.take(address)?;
    // The nonce is used up whatever comes of it.
    if !app.challenges().take(&request.nonce) {
        return Err(bad_signature());
    }
    let key = parse_key(&request.public_key)?;
    let xuid = key.xuid();
    let signed = |message: String| key.verify(message.as_bytes(), &request.signature);
    let audience = &app.config.audience;
    if !signed(auth::message(audience, &request.nonce, xuid))
        && !(app.config.mw2_auth && signed(auth::mw2_message(audience, &request.nonce, xuid)))
    {
        return Err(bad_signature());
    }
    let mut core = app.core();
    if let Some((owner, linked)) = core.db.key_owner(&key.bytes)? {
        return Ok(Json(SignedIn::new(&app, known(&core, owner)?, linked, false)));
    }
    match core.db.public_key(xuid)? {
        // The account was made with it, and it was taken off the account since.
        Some(first) if first == key.bytes => {
            Err(ApiError::forbidden("device_revoked", "this device was removed from its account"))
        }
        // An XUID is 48 bits of the hash: another key can be made to match it, given enough work.
        Some(_) => Err(ApiError::conflict("xuid_taken", "another key has this XUID")),
        None => {
            app.limits.register.take(address)?;
            let me = register(&mut core, &key, app.config.max_users)?;
            Ok(Json(SignedIn::new(&app, me, None, true)))
        }
    }
}

fn register(core: &mut Core, key: &PublicKey, max_users: u64) -> Result<User, ApiError> {
    if core.db.users()? >= max_users {
        return Err(ApiError::busy());
    }
    for attempt in 0..16 {
        let friend_code = key.friend_code(attempt);
        if core.db.user_by_code(&friend_code)?.is_none() {
            let user = User { xuid: key.xuid(), gamertag: format!("Player {}", &friend_code[5..]), friend_code };
            core.db.add_user(&user, &key.bytes)?;
            return Ok(user);
        }
    }
    Err(ApiError::busy())
}

// ---- profile ----

#[derive(Serialize)]
pub struct Me {
    #[serde(flatten)]
    me: User,
    party_id: Option<String>,
}

fn me_view(core: &Core, who: Xuid) -> Answer<Me> {
    let me = core.db.user(who)?.ok_or_else(ApiError::unauthorized)?;
    Ok(Json(Me { me, party_id: core.db.party_of(who)?.map(|party| party.id) }))
}

pub async fn me(State(app): State<Arc<App>>, Caller(who): Caller) -> Answer<Me> {
    me_view(&app.core(), who)
}

pub async fn set_profile(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Body(request): Body<ProfileRequest>,
) -> Answer<Me> {
    check_gamertag(&request.gamertag)?;
    let mut core = app.core();
    core.db.set_gamertag(who, &request.gamertag)?;
    core.announce(who)?;
    me_view(&core, who)
}

pub fn by_code(core: &Core, typed: &str) -> Result<User, ApiError> {
    let code = auth::normal_code(typed)
        .ok_or_else(|| ApiError::bad("bad_code", "a friend code is 8 letters and digits, as XXXX-YYYY"))?;
    core.db.user_by_code(&code)?.ok_or_else(|| ApiError::not_found("nobody has this friend code"))
}

pub async fn lookup(
    State(app): State<Arc<App>>,
    Caller(_): Caller,
    Params(query): Params<LookupQuery>,
) -> Answer<User> {
    by_code(&app.core(), &query.code).map(Json)
}

// ---- friends ----

pub async fn friends(State(app): State<Arc<App>>, Caller(who): Caller) -> Answer<FriendsView> {
    app.core().friends_view(who).map(Json)
}

pub fn known(core: &Core, who: Xuid) -> Result<User, ApiError> {
    core.db.user(who)?.ok_or_else(|| ApiError::not_found("no such player"))
}

fn room_for_friend(core: &Core, a: Xuid, b: Xuid) -> Result<(), ApiError> {
    for who in [a, b] {
        if core.db.friends(who)?.len() >= FRIENDS_MAX {
            return Err(ApiError::conflict("friends_full", "one of the two has 100 friends already"));
        }
    }
    Ok(())
}

fn tell_of_friendship(core: &mut Core, a: User, b: User) {
    let (first, second) = (a.xuid, b.xuid);
    let (a, b) = (core.hub.player(a), core.hub.player(b));
    core.hub.send(first, &Push::FriendAdded { friend: b });
    core.hub.send(second, &Push::FriendAdded { friend: a });
}

pub async fn request_friend(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Body(request): Body<WhoRequest>,
) -> Answer<Value> {
    let mut core = app.core();
    let other = match request {
        WhoRequest::Xuid { xuid } => known(&core, xuid)?,
        WhoRequest::Code { code } => by_code(&core, &code)?,
    };
    if other.xuid == who {
        return Err(ApiError::bad("yourself", "that is you"));
    }
    if core.db.are_friends(who, other.xuid)? {
        return Ok(Json(json!({ "status": "friends", "player": other })));
    }
    if core.db.has_blocked(who, other.xuid)? {
        return Err(ApiError::conflict("blocked", "you have blocked this player"));
    }
    room_for_friend(&core, who, other.xuid)?;
    if core.db.outgoing(who)?.len() >= OUTGOING_MAX || core.db.incoming(other.xuid)?.len() >= INCOMING_MAX {
        return Err(ApiError::conflict("requests_full", "too many friend requests are waiting for an answer"));
    }
    let me = known(&core, who)?;
    let status = match core.db.request(who, other.xuid)? {
        Requested::Friends => {
            tell_of_friendship(&mut core, me, other.clone());
            "friends"
        }
        Requested::Sent => {
            core.hub.send(other.xuid, &Push::FriendRequest { from: me });
            "sent"
        }
        // The same answer, so that a player cannot tell that they are blocked.
        Requested::Silent => "sent",
    };
    Ok(Json(json!({ "status": status, "player": other })))
}

pub async fn accept_friend(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Body(request): Body<XuidRequest>,
) -> Answer<FriendsView> {
    let mut core = app.core();
    if !core.db.has_request(request.xuid, who)? || core.db.has_blocked(who, request.xuid)? {
        return Err(ApiError::not_found("this player has not asked"));
    }
    room_for_friend(&core, who, request.xuid)?;
    core.db.befriend(who, request.xuid)?;
    let (me, other) = (known(&core, who)?, known(&core, request.xuid)?);
    tell_of_friendship(&mut core, me, other);
    core.friends_view(who).map(Json)
}

/// The sender is not told: their request stays unanswered until their next start.
pub async fn decline_friend(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Body(request): Body<XuidRequest>,
) -> Result<StatusCode, ApiError> {
    if app.core().db.decline(who, request.xuid)? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found("this player has not asked"))
    }
}

/// To both: the other player, and this one's other devices.
fn tell_of_parting(core: &mut Core, who: Xuid, other: Xuid) {
    core.hub.drop_invites_from(who, other);
    core.hub.drop_invites_from(other, who);
    core.hub.send(who, &Push::FriendRemoved { xuid: other });
    core.hub.send(other, &Push::FriendRemoved { xuid: who });
}

pub async fn remove_friend(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path(other): Path<String>,
) -> Result<StatusCode, ApiError> {
    let gone = || ApiError::not_found("neither a friend nor asked");
    let other = Xuid::parse(&other).ok_or_else(gone)?;
    let mut core = app.core();
    if !core.db.unfriend(who, other)? {
        return Err(gone());
    }
    tell_of_parting(&mut core, who, other);
    Ok(StatusCode::NO_CONTENT)
}

pub async fn block(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Body(request): Body<XuidRequest>,
) -> Result<StatusCode, ApiError> {
    let mut core = app.core();
    let other = known(&core, request.xuid)?.xuid;
    if other == who {
        return Err(ApiError::bad("yourself", "that is you"));
    }
    if core.db.block(who, other)? {
        tell_of_parting(&mut core, who, other);
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn unblock(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Body(request): Body<XuidRequest>,
) -> Result<StatusCode, ApiError> {
    if app.core().db.unblock(who, request.xuid)? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found("this player is not blocked"))
    }
}

// ---- parties ----

fn no_party() -> ApiError {
    ApiError::not_found("no such party, or not yours to see")
}

/// The party `id`, for one of its members. Anyone else learns nothing of it.
fn own_party(core: &Core, id: &str, who: Xuid) -> Result<Party, ApiError> {
    core.db.party(id)?.filter(|party| party.members.iter().any(|m| m.xuid == who)).ok_or_else(no_party)
}

fn led_party(core: &Core, id: &str, who: Xuid) -> Result<Party, ApiError> {
    let party = own_party(core, id, who)?;
    if party.leader != who {
        return Err(ApiError::forbidden("not_leader", "only the party's leader can do this"));
    }
    Ok(party)
}

/// The leader's own word about another member.
fn led_member(core: &Core, id: &str, who: Xuid, other: Xuid) -> Result<(), ApiError> {
    let party = led_party(core, id, who)?;
    if other == who {
        return Err(ApiError::bad("yourself", "that is you"));
    }
    if !party.members.iter().any(|m| m.xuid == other) {
        return Err(ApiError::not_found("not in the party"));
    }
    Ok(())
}

fn may_join(core: &Core, party: &Party, who: Xuid) -> Result<bool, ApiError> {
    Ok(core.hub.invited_to(who, &party.id) || (party.open && core.db.are_friends(party.leader, who)?))
}

/// Tells the party of a change, and answers with it.
fn changed(core: &mut Core, id: &str, event: PartyEvent, about: Xuid) -> Answer<PartyView> {
    let party = core.db.party(id)?.ok_or_else(no_party)?;
    core.hub.send_party(&party, event, about);
    Ok(Json(core.hub.party(&party)))
}

pub async fn create_party(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Body(request): Body<PartyRequest>,
) -> Answer<PartyView> {
    let mut core = app.core();
    if core.db.party_of(who)?.is_some() {
        return Err(ApiError::conflict("in_party", "leave your party first"));
    }
    let id = hex::encode(crate::random::<16>());
    core.db.create_party(&id, who, request.open)?;
    core.hub.seen(who);
    changed(&mut core, &id, PartyEvent::Joined, who)
}

pub async fn party(State(app): State<Arc<App>>, Caller(who): Caller, Path(id): Path<String>) -> Answer<PartyView> {
    let core = app.core();
    let party = core.db.party(&id)?.ok_or_else(no_party)?;
    if !party.members.iter().any(|m| m.xuid == who) && !may_join(&core, &party, who)? {
        return Err(no_party());
    }
    Ok(Json(core.hub.party(&party)))
}

pub async fn set_party(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path(id): Path<String>,
    Body(request): Body<PartyRequest>,
) -> Answer<PartyView> {
    let mut core = app.core();
    led_party(&core, &id, who)?;
    core.db.set_party_open(&id, request.open)?;
    changed(&mut core, &id, PartyEvent::Settings, who)
}

/// Joins, leaving the party the player is in: that is what accepting an
/// invitation means.
pub async fn join_party(State(app): State<Arc<App>>, Caller(who): Caller, Path(id): Path<String>) -> Answer<PartyView> {
    let mut core = app.core();
    let party = core.db.party(&id)?.ok_or_else(no_party)?;
    if party.members.iter().any(|m| m.xuid == who) {
        return Ok(Json(core.hub.party(&party)));
    }
    if !may_join(&core, &party, who)? {
        return Err(no_party());
    }
    if party.members.len() >= PARTY_MAX {
        return Err(ApiError::conflict("party_full", "the party is full"));
    }
    core.leave(who, LeftReason::Left)?;
    core.db.add_member(&id, who)?;
    core.hub.drop_party_invites(who, &id);
    core.hub.seen(who);
    changed(&mut core, &id, PartyEvent::Joined, who)
}

pub async fn leave_party(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let mut core = app.core();
    own_party(&core, &id, who)?;
    core.leave(who, LeftReason::Left)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn kick(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path(id): Path<String>,
    Body(request): Body<XuidRequest>,
) -> Answer<PartyView> {
    let mut core = app.core();
    led_member(&core, &id, who, request.xuid)?;
    core.leave(request.xuid, LeftReason::Kicked)?;
    core.hub.drop_party_invites(request.xuid, &id);
    let party = own_party(&core, &id, who)?;
    Ok(Json(core.hub.party(&party)))
}

pub async fn promote(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path(id): Path<String>,
    Body(request): Body<XuidRequest>,
) -> Answer<PartyView> {
    let mut core = app.core();
    led_member(&core, &id, who, request.xuid)?;
    core.db.promote(&id, request.xuid)?;
    changed(&mut core, &id, PartyEvent::Promoted, request.xuid)
}

/// The leader's game, for every member's client to follow them into.
pub async fn set_party_session(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path(id): Path<String>,
    Body(request): Body<PartySessionRequest>,
) -> Answer<PartyView> {
    let mut core = app.core();
    let party = led_party(&core, &id, who)?;
    if let Some(session) = &request.session {
        session.xsession_info.check()?;
    }
    if party.session == request.session {
        return Ok(Json(core.hub.party(&party)));
    }
    core.db.set_party_session(&id, request.session.as_ref())?;
    changed(&mut core, &id, PartyEvent::Session, who)
}

// ---- invitations ----

#[derive(Serialize)]
pub struct Invited {
    sent: Vec<Value>,
    /// Neither a friend nor, for a game, in the sender's party.
    refused: Vec<Xuid>,
}

pub async fn invite(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Body(request): Body<InviteRequest>,
) -> Answer<Invited> {
    let mut recipients = Vec::with_capacity(request.to.len().min(INVITE_MAX));
    for to in request.to {
        if !recipients.contains(&to) {
            recipients.push(to);
        }
        if recipients.len() > INVITE_MAX {
            return Err(ApiError::bad("too_many_recipients", "an invitation goes to at most 32 players"));
        }
    }
    let mut core = app.core();
    let party = core.db.party_of(who)?;
    let in_party = |other: Xuid| party.as_ref().is_some_and(|p| p.members.iter().any(|m| m.xuid == other));
    let to_party = matches!(request.what, InviteWhat::Party);
    let to = match request.what {
        InviteWhat::Game { title_id, network_version, xsession_info } => {
            xsession_info.check()?;
            InviteTo::Game { title_id, network_version, xsession_info }
        }
        InviteWhat::Party => match &party {
            Some(party) => InviteTo::Party { party_id: party.id.clone() },
            None => return Err(ApiError::conflict("no_party", "you are not in a party")),
        },
    };
    let me = known(&core, who)?;
    let mut answer = Invited { sent: Vec::new(), refused: Vec::new() };
    for other in recipients {
        let member = in_party(other);
        // A party's members are asked to its game; to the party itself they need no invitation.
        let allowed = other != who && if member { !to_party } else { core.db.are_friends(who, other)? };
        if !allowed {
            answer.refused.push(other);
            continue;
        }
        // Blocked by another member of the party: they are not told.
        let id = if core.db.has_blocked(other, who)? {
            hex::encode(crate::random::<16>())
        } else {
            core.hub.invite(other, me.clone(), to.clone())
        };
        answer.sent.push(json!({ "to": other, "id": id, "online": core.hub.is_online(other) }));
    }
    if answer.sent.is_empty() {
        return Err(ApiError::forbidden("not_friends", "none of these players can be invited"));
    }
    Ok(Json(answer))
}

/// Used or refused: the title has it, or the player said no.
pub async fn dismiss_invite(
    State(app): State<Arc<App>>,
    Caller(who): Caller,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if app.core().hub.dismiss(who, &id) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found("no such invitation"))
    }
}
