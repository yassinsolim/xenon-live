//! Who a player is: a P-256 key made on his device, and nothing else. He signs
//! a nonce with it and gets a token for a day.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    extract::FromRequestParts,
    http::{header::AUTHORIZATION, request::Parts},
};
use hmac::{Hmac, KeyInit, Mac};
use p256::ecdsa::{Signature, VerifyingKey, signature::Verifier};
use sha2::{Digest, Sha256};

use crate::{
    ApiError, App,
    models::{Xuid, fixed_hex},
    now,
};

/// Crockford's Base32 alphabet: no I, L, O or U.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// The most nonces out at once; the rate limits keep one address well under it.
const MAX_CHALLENGES: usize = 4096;

/// A player's public key as the uncompressed point (65 bytes), the one form
/// that is hashed and stored whichever form he sent.
pub struct PublicKey {
    key: VerifyingKey,
    pub bytes: [u8; 65],
}

impl PublicKey {
    /// From hexadecimal SEC1, compressed or not.
    pub fn parse(text: &str) -> Option<Self> {
        let key = VerifyingKey::from_sec1_bytes(&hex::decode(text).ok()?).ok()?;
        let bytes = key.to_sec1_point(false).as_bytes().try_into().ok()?;
        Some(Self { key, bytes })
    }

    /// `0x0009` over the first six bytes of the key's SHA-256.
    pub fn xuid(&self) -> Xuid {
        let hash = Sha256::digest(self.bytes);
        Xuid(hash[..6].iter().fold(Xuid::PREFIX >> 48, |id, byte| id << 8 | u64::from(*byte)))
    }

    /// 40 bits of another hash of the key. `attempt` makes the next code when
    /// an earlier one belongs to someone else.
    pub fn friend_code(&self, attempt: u32) -> String {
        let hash = Sha256::new()
            .chain_update(b"xenon-live-friend-code-v1")
            .chain_update(attempt.to_be_bytes())
            .chain_update(self.bytes)
            .finalize();
        write_code(hash[..5].iter().fold(0u64, |bits, byte| bits << 8 | u64::from(*byte)))
    }

    /// `signature` in hexadecimal: r and s of 32 bytes each, or ASN.1 DER
    /// (e.g. Android Keystore / platform crypto APIs).
    pub fn verify(&self, message: &[u8], signature: &str) -> bool {
        let Ok(bytes) = hex::decode(signature) else { return false };
        let signature = if bytes.len() == 64 { Signature::from_slice(&bytes) } else { Signature::from_der(&bytes) };
        signature.is_ok_and(|signature| self.key.verify(message, &signature).is_ok())
    }
}

/// What a client signs. `audience` is the host the client itself was set to
/// use: a server that passes on this one's nonce gets a signature for its own name.
pub fn message(audience: &str, nonce: &str, xuid: Xuid) -> String {
    format!("xenon-live-auth-v1\n{audience}\n{nonce}\n{xuid}")
}

/// What the clients of mw2-social sign, the server this one grew out of. Only
/// taken with [`crate::Config::mw2_auth`]: by a server that took over its players.
pub fn mw2_message(audience: &str, nonce: &str, xuid: Xuid) -> String {
    format!("mw2-social-auth-v1\n{audience}\n{nonce}\n{xuid}")
}

/// What a new device signs to be linked to an account. The pairing code is in
/// it, so the signature is good for that one account; `xuid` is still the one
/// made from the new device's own key.
pub fn link_message(audience: &str, nonce: &str, xuid: Xuid, code: &str) -> String {
    format!("xenon-live-link-v1\n{audience}\n{nonce}\n{xuid}\n{code}")
}

/// Eight random letters and digits in a friend code's form: a pairing code or a lobby code.
pub fn random_code() -> String {
    write_code(crate::random::<5>().iter().fold(0u64, |bits, byte| bits << 8 | u64::from(*byte)))
}

/// 40 bits as `XXXX-YYYY`.
fn write_code(bits: u64) -> String {
    let mut code = String::with_capacity(9);
    for place in (0..8).rev() {
        if place == 3 {
            code.push('-');
        }
        code.push(char::from(ALPHABET[(bits >> (5 * place) & 31) as usize]));
    }
    code
}

/// A friend code as typed: any case, with or without the dash, and with the
/// letters Crockford's alphabet leaves out read as the digits they look like.
pub fn normal_code(typed: &str) -> Option<String> {
    let mut code = String::with_capacity(9);
    for c in typed.chars().filter(|c| !matches!(c, '-' | ' ')) {
        let c = match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        };
        if !c.is_ascii() || !ALPHABET.contains(&(c as u8)) || code.len() == 9 {
            return None;
        }
        if code.len() == 4 {
            code.push('-');
        }
        code.push(c);
    }
    (code.len() == 9).then_some(code)
}

/// The nonces given out and not used yet.
#[derive(Default)]
pub struct Challenges(HashMap<[u8; 32], Instant>);

impl Challenges {
    pub fn issue(&mut self, ttl: Duration) -> Result<String, ApiError> {
        let now = Instant::now();
        if self.0.len() >= MAX_CHALLENGES {
            self.0.retain(|_, expires| *expires > now);
            if self.0.len() >= MAX_CHALLENGES {
                return Err(ApiError::busy());
            }
        }
        let nonce = crate::random();
        self.0.insert(nonce, now + ttl);
        Ok(hex::encode(nonce))
    }

    /// Whether the nonce was given out and is still good. It is not afterwards.
    pub fn take(&mut self, nonce: &str) -> bool {
        fixed_hex(nonce).and_then(|nonce| self.0.remove(&nonce)).is_some_and(|expires| expires > Instant::now())
    }
}

/// Signs and reads session tokens: `v1.<xuid>.<expires>.<HMAC-SHA256>` for the
/// key an account was made with, and `v2.<xuid>.<key_id>.<expires>.<HMAC-SHA256>`
/// for a device linked to it later, so that revoking a device ends its tokens.
pub struct Tokens {
    mac: Hmac<Sha256>,
    pub ttl: Duration,
}

impl Tokens {
    pub fn new(key: &[u8; 32], ttl: Duration) -> Self {
        Self { mac: Hmac::new_from_slice(key).expect("HMAC takes a key of any size"), ttl }
    }

    fn mac(&self, claims: &str) -> Hmac<Sha256> {
        self.mac.clone().chain_update(claims.as_bytes())
    }

    /// `linked` is the ID of a key that is not the account's first.
    pub fn issue(&self, xuid: Xuid, linked: Option<i64>) -> String {
        let expires = now() + self.ttl.as_secs().cast_signed();
        let claims = match linked {
            None => format!("v1.{xuid}.{expires}"),
            Some(key) => format!("v2.{xuid}.{key}.{expires}"),
        };
        let mac = hex::encode(self.mac(&claims).finalize().into_bytes());
        format!("{claims}.{mac}")
    }

    /// Whose token it is, and which linked key it was given to.
    pub fn read(&self, token: &str) -> Option<(Xuid, Option<i64>)> {
        let (claims, mac) = token.rsplit_once('.')?;
        self.mac(claims).verify_slice(&fixed_hex::<32>(mac)?).ok()?;
        let (claims, expires) = claims.rsplit_once('.')?;
        let (xuid, key) = match claims.split_once('.')? {
            ("v1", xuid) => (xuid, None),
            ("v2", rest) => {
                let (xuid, key) = rest.split_once('.')?;
                (xuid, Some(key.parse().ok()?))
            }
            _ => return None,
        };
        (expires.parse::<i64>().ok()? > now()).then_some((Xuid::parse(xuid)?, key))
    }
}

/// The signed-in player who made a request, and the key of the device they made
/// it with. The token is taken from the header only: an address with one in it
/// ends up in logs.
pub struct Device {
    pub who: Xuid,
    pub key: i64,
}

impl FromRequestParts<Arc<App>> for Device {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &Arc<App>) -> Result<Self, ApiError> {
        let (who, linked) = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "))
            .and_then(|token| app.tokens.read(token))
            .ok_or_else(ApiError::unauthorized)?;
        app.limits.user.take(who)?;
        // The device may have been revoked, or the database put back to before he registered.
        let key = app.core().db.live_key(who, linked)?.ok_or_else(ApiError::unauthorized)?;
        Ok(Self { who, key })
    }
}

/// The signed-in player, for the requests that are the same from every device.
pub struct Caller(pub Xuid);

impl FromRequestParts<Arc<App>> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &Arc<App>) -> Result<Self, ApiError> {
        Device::from_request_parts(parts, app).await.map(|device| Self(device.who))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_code_is_read_kindly() {
        assert_eq!(normal_code("7k3q-m0x1").as_deref(), Some("7K3Q-M0X1"));
        assert_eq!(normal_code(" 7K3QMOXL ").as_deref(), Some("7K3Q-M0X1"));
        for bad in ["", "7K3Q", "7K3Q-M0X12", "7K3Q-M0XU", "7K3Q-M0Xé"] {
            assert_eq!(normal_code(bad), None, "{bad}");
        }
    }

    #[test]
    fn auth_message_uses_xenon_live_domain() {
        let xuid = Xuid(Xuid::PREFIX | 0x1234);
        assert_eq!(
            message("social.example.com", "abcd", xuid),
            "xenon-live-auth-v1\nsocial.example.com\nabcd\n0009000000001234"
        );
    }

    #[test]
    fn tokens_expire_and_cannot_be_edited() {
        let tokens = Tokens::new(&[7; 32], Duration::from_secs(60));
        let xuid = Xuid(Xuid::PREFIX | 42);
        let token = tokens.issue(xuid, None);
        assert_eq!(tokens.read(&token), Some((xuid, None)));
        let linked = tokens.issue(xuid, Some(7));
        assert_eq!(tokens.read(&linked), Some((xuid, Some(7))));
        assert_eq!(tokens.read(&linked.replace(".7.", ".8.")), None);
        assert_eq!(tokens.read(&token.replace("00000000002a", "00000000002b")), None);
        assert_eq!(Tokens::new(&[8; 32], Duration::from_secs(60)).read(&token), None);
        assert_eq!(tokens.read(&Tokens::new(&[7; 32], Duration::ZERO).issue(xuid, None)), None);
    }

    #[test]
    fn a_nonce_is_good_once_and_not_for_long() {
        let mut challenges = Challenges::default();
        let nonce = challenges.issue(Duration::from_secs(60)).unwrap();
        assert!(challenges.take(&nonce));
        assert!(!challenges.take(&nonce));
        let late = challenges.issue(Duration::ZERO).unwrap();
        assert!(!challenges.take(&late));
    }
}
