//! The hub of the web sockets: what is shown of a player, the party view and
//! the invitations it keeps.

use std::{collections::HashMap, time::Duration};

use xenon_live::{
    db::Party,
    models::{Appearance, InviteTo, PartySession, SESSION_SIZE, SessionInfo, SessionKind, TitleId, User, Xuid},
    ws::{Hub, Look, PARTY_MAX},
};

fn user(n: u64) -> User {
    User { xuid: Xuid(Xuid::PREFIX | n), gamertag: format!("Player{n}"), friend_code: format!("0000-{n:04}") }
}

fn socket_id(who: u64) -> Xuid {
    Xuid(Xuid::PREFIX | who)
}

fn party(id: &str, leader: u64, open: bool, members: &[u64]) -> Party {
    Party {
        id: id.to_string(),
        leader: Xuid(Xuid::PREFIX | leader),
        open,
        revision: 7,
        session: None,
        members: members.iter().map(|n| user(*n)).collect(),
    }
}

fn session() -> PartySession {
    let mut info = [0u8; SESSION_SIZE];
    info[0] = 0x80;
    PartySession {
        title_id: TitleId(1),
        network_version: 1,
        kind: SessionKind::FindGame,
        xsession_info: SessionInfo(info),
    }
}

#[test]
fn a_hub_holds_it() {
    let mut hub = Hub::new(Duration::from_secs(60), HashMap::new());
    let me = socket_id(1);
    hub.set_look(me, Look { avatar_id: 5, appearance: Appearance::AppearOffline });
    assert_eq!(hub.look(me).avatar_id, 5);
    assert!(hub.hides(me));
    assert!(!hub.is_online(me));
    hub.set_look(socket_id(2), Look { avatar_id: 1, appearance: Appearance::Away });
    assert!(!hub.hides(socket_id(2)), "away is not hidden");
}

#[test]
fn a_party_view_says_what_it_is_and_holds() {
    let hub = Hub::new(Duration::from_secs(60), HashMap::new());
    let view = hub.party(&party("p1", 1, true, &[1, 2]));
    assert_eq!(view.id, "p1");
    assert_eq!(view.leader, Xuid(Xuid::PREFIX | 1));
    assert!(view.open);
    assert_eq!(view.max_members, PARTY_MAX);
    assert_eq!(view.revision, 7);
    assert_eq!(view.members.len(), 2);
    assert!(view.session.is_none());
}

#[test]
fn a_party_view_carries_the_session() {
    let mut p = party("p1", 1, false, &[1]);
    p.session = Some(session());
    let hub = Hub::new(Duration::from_secs(60), HashMap::new());
    assert!(hub.party(&p).session.is_some());
}

#[test]
fn a_second_invitation_of_a_kind_replaces_the_first() {
    let mut hub = Hub::new(Duration::from_secs(60), HashMap::new());
    let me = Xuid(Xuid::PREFIX | 1);
    let game = |n: u32| InviteTo::Game {
        title_id: TitleId(n),
        network_version: 1,
        xsession_info: SessionInfo([0u8; SESSION_SIZE]),
    };
    hub.invite(me, user(9), game(0xA));
    hub.invite(me, user(9), game(0xB));
    hub.invite(me, user(8), game(0xC));
    let kept = hub.invites(me);
    assert_eq!(kept.len(), 2, "one of each sender: the second from 9 took the first's place");
    assert_eq!(kept[0].from.xuid, Xuid(Xuid::PREFIX | 9), "in the order they arrived");
    assert_eq!(kept[1].from.xuid, Xuid(Xuid::PREFIX | 8));
    assert_eq!(
        kept[1].to,
        InviteTo::Game { title_id: TitleId(0xC), network_version: 1, xsession_info: SessionInfo([0u8; SESSION_SIZE]) }
    );
    hub.dismiss(me, &kept[0].id);
    assert_eq!(hub.invites(me).len(), 1);
}

#[test]
fn party_invites_are_dropped_by_party() {
    let mut hub = Hub::new(Duration::from_secs(60), HashMap::new());
    let me = Xuid(Xuid::PREFIX | 1);
    hub.invite(me, user(9), InviteTo::Party { party_id: "p1".into() });
    hub.invite(me, user(9), InviteTo::Party { party_id: "p2".into() });
    hub.drop_party_invites(me, "p1");
    let kept = hub.invites(me);
    assert_eq!(kept.len(), 1);
    assert!(!hub.invited_to(me, "p1"));
    assert!(hub.invited_to(me, "p2"));
    hub.drop_invites_from(me, Xuid(Xuid::PREFIX | 9));
    assert!(hub.invites(me).is_empty());
}
