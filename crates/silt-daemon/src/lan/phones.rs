//! The phones paired over the network (ADR 0112), and pairing itself: a
//! one-time code, the phone's ask, and the person's answer on the machine.
//! Only each phone's token's hash is kept.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use silt_proto::Capabilities;

const PHONES_FILE: &str = "phones.json";
/// How long a code shows before it stops working.
pub(crate) const CODE_TTL_MS: i64 = 10 * 60 * 1000;
/// How long a phone's ask waits for the person.
pub(crate) const ASK_TTL_MS: i64 = 10 * 60 * 1000;
/// How long a single-use origin-switch handoff ticket lasts.
pub(crate) const SWITCH_TTL_MS: i64 = 60 * 1000;
/// Maximum additional session tokens kept per phone (for switching origins).
const MAX_EXTRA_TOKENS: usize = 4;
/// Maximum push subscriptions kept per phone (across LAN & Tailscale origins).
const MAX_PUSH_SUBSCRIPTIONS: usize = 4;
/// Letters a person reads and types without mixing up: no 0, O, 1, I, L or U.
const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTVWXYZ23456789";
pub(crate) const CODE_LENGTH: usize = 8;

/// Random bytes, from the OS's generator through `uuid`.
fn random_bytes(count: usize) -> Vec<u8> {
    std::iter::repeat_with(|| uuid::Uuid::new_v4().into_bytes()).flatten().take(count).collect()
}

/// A token for a phone or an ask: 256 random bits as hex.
pub(crate) fn new_token() -> String {
    random_bytes(32).iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn hash(token: &str) -> String {
    blake3::hash(token.as_bytes()).to_hex().to_string()
}

pub(crate) fn new_code() -> String {
    // 30 letters: rejecting bytes at 240 and above keeps each equally likely.
    let mut code = String::with_capacity(CODE_LENGTH);
    while code.len() < CODE_LENGTH {
        for byte in random_bytes(16) {
            if byte < 240 && code.len() < CODE_LENGTH {
                code.push(char::from(ALPHABET[usize::from(byte) % ALPHABET.len()]));
            }
        }
    }
    code
}

/// A code as typed: any case, with or without its dash and spaces.
pub(crate) fn normalized(code: &str) -> String {
    code.chars().filter(char::is_ascii_alphanumeric).map(|char| char.to_ascii_uppercase()).collect()
}

/// `K7QM-2XPA`, as the code shows.
pub(crate) fn shown(code: &str) -> String {
    let (first, rest) = code.split_at(code.len() / 2);
    format!("{first}-{rest}")
}

/// What a phone's browser says it is, for the person deciding: `iPhone ·
/// Safari 19`.
pub(crate) fn describe(user_agent: &str) -> String {
    let device = if user_agent.contains("iPhone") {
        "iPhone"
    } else if user_agent.contains("iPad") {
        "iPad"
    } else if user_agent.contains("Android") {
        "Android"
    } else if user_agent.contains("Macintosh") {
        "Mac"
    } else if user_agent.contains("Windows") {
        "Windows"
    } else if user_agent.contains("Linux") {
        "Linux"
    } else {
        "A device"
    };
    let version = |marker: &str| {
        user_agent.split(marker).nth(1).and_then(|rest| rest.split(['.', ' ', ';', ')']).next()).filter(|major| !major.is_empty())
    };
    let browser = if let Some(major) = version("Firefox/").or_else(|| version("FxiOS/")) {
        Some(format!("Firefox {major}"))
    } else if let Some(major) = version("Edg/") {
        Some(format!("Edge {major}"))
    } else if let Some(major) = version("SamsungBrowser/") {
        Some(format!("Samsung Internet {major}"))
    } else if let Some(major) = version("CriOS/").or_else(|| version("Chrome/")) {
        Some(format!("Chrome {major}"))
    } else if user_agent.contains("Safari/") {
        Some(version("Version/").map_or_else(|| "Safari".to_owned(), |major| format!("Safari {major}")))
    } else {
        None
    };
    browser.map_or_else(|| device.to_owned(), |browser| format!("{device} · {browser}"))
}

/// Where a phone's pushes go, as its browser subscribed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PushSubscription {
    pub(crate) endpoint: String,
    pub(crate) p256dh: String,
    pub(crate) auth: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Phone {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) token_hash: String,
    /// Additional session tokens minted when this phone switches between LAN
    /// and Tailscale origins; all are revoked together when the phone is removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) extra_token_hashes: Vec<String>,
    pub(crate) capabilities: Capabilities,
    pub(crate) created_ms: i64,
    pub(crate) last_seen_ms: i64,
    #[serde(default)]
    pub(crate) push: Option<PushSubscription>,
    /// Additional push subscriptions when the phone uses multiple origins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) pushes: Vec<PushSubscription>,
    /// WireGuard-verified Tailscale Node StableID bound to this phone, so
    /// Safari, Home Screen PWA, and other browsers on the same device sign in
    /// without re-pairing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tailscale_node: Option<String>,
    /// Tailscale user login associated with this device, for display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tailscale_user: Option<String>,
}

impl Phone {
    pub(crate) fn matches_token_hash(&self, hashed: &str) -> bool {
        same(&self.token_hash, hashed) || self.extra_token_hashes.iter().any(|extra| same(extra, hashed))
    }

    pub(crate) fn add_token(&mut self, token: &str) {
        let hashed = hash(token);
        if self.matches_token_hash(&hashed) {
            return;
        }
        self.extra_token_hashes.push(hashed);
        if self.extra_token_hashes.len() > MAX_EXTRA_TOKENS {
            let overflow = self.extra_token_hashes.len() - MAX_EXTRA_TOKENS;
            self.extra_token_hashes.drain(..overflow);
        }
    }

    pub(crate) fn all_pushes(&self) -> Vec<PushSubscription> {
        let mut all = Vec::new();
        if let Some(push) = &self.push {
            all.push(push.clone());
        }
        for push in &self.pushes {
            if !all.iter().any(|existing| existing.endpoint == push.endpoint) {
                all.push(push.clone());
            }
        }
        all
    }

    pub(crate) fn has_push(&self) -> bool {
        self.push.is_some() || !self.pushes.is_empty()
    }

    pub(crate) fn upsert_push(&mut self, subscription: PushSubscription) {
        match &mut self.push {
            None => self.push = Some(subscription),
            Some(primary) if primary.endpoint == subscription.endpoint => *primary = subscription,
            Some(_) => {
                self.pushes.retain(|existing| existing.endpoint != subscription.endpoint);
                self.pushes.push(subscription);
                if self.pushes.len() + 1 > MAX_PUSH_SUBSCRIPTIONS {
                    let overflow = self.pushes.len() + 1 - MAX_PUSH_SUBSCRIPTIONS;
                    self.pushes.drain(..overflow);
                }
            }
        }
    }

    pub(crate) fn remove_push(&mut self, endpoint: Option<&str>) {
        match endpoint {
            None => {
                self.push = None;
                self.pushes.clear();
            }
            Some(target) => {
                if self.push.as_ref().is_some_and(|p| p.endpoint == target) {
                    self.push = self.pushes.pop();
                } else {
                    self.pushes.retain(|p| p.endpoint != target);
                }
            }
        }
    }
}

/// The paired phones, kept in `phones.json`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PhoneBook {
    pub(crate) phones: Vec<Phone>,
    /// Tailscale Node StableIDs explicitly revoked by the person: stay blocked
    /// even when `tailscale_auto_allow` is enabled.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) revoked_tailscale_nodes: Vec<String>,
}

impl PhoneBook {
    pub(crate) fn load(dir: &Path) -> io::Result<Self> {
        match std::fs::read(dir.join(PHONES_FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn save(&self, dir: &Path) -> io::Result<()> {
        silt_os::create_private_dir(dir)?;
        let json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        silt_os::write_private(&dir.join(PHONES_FILE), &json)
    }

    /// The phone `token` belongs to.
    pub(crate) fn by_token(&self, token: &str) -> Option<&Phone> {
        let hashed = hash(token);
        self.phones.iter().find(|phone| phone.matches_token_hash(&hashed))
    }

    /// The phone bound to Tailscale node `node_id`.
    pub(crate) fn by_tailscale_node(&self, node_id: &str) -> Option<&Phone> {
        self.phones.iter().find(|phone| phone.tailscale_node.as_deref() == Some(node_id))
    }

    pub(crate) fn by_tailscale_node_mut(&mut self, node_id: &str) -> Option<&mut Phone> {
        self.phones.iter_mut().find(|phone| phone.tailscale_node.as_deref() == Some(node_id))
    }

    pub(crate) fn is_revoked_node(&self, node_id: &str) -> bool {
        self.revoked_tailscale_nodes.iter().any(|revoked| revoked == node_id)
    }

    pub(crate) fn unrevoke_node(&mut self, node_id: &str) {
        self.revoked_tailscale_nodes.retain(|revoked| revoked != node_id);
    }

    pub(crate) fn get_mut(&mut self, id: &str) -> Option<&mut Phone> {
        self.phones.iter_mut().find(|phone| phone.id == id)
    }

    pub(crate) fn remove(&mut self, id: &str) -> Option<Phone> {
        let index = self.phones.iter().position(|phone| phone.id == id)?;
        let removed = self.phones.remove(index);
        if let Some(node) = &removed.tailscale_node
            && !self.is_revoked_node(node)
        {
            self.revoked_tailscale_nodes.push(node.clone());
        }
        Some(removed)
    }

    /// Automatically registers a personal Tailscale device when `tailscale_auto_allow`
    /// is enabled, unless the device was previously revoked.
    pub(crate) fn auto_allow_tailscale(
        &mut self,
        node_id: &str,
        node_name: &str,
        login: Option<String>,
        now_ms: i64,
    ) -> Option<Phone> {
        if let Some(existing) = self.by_tailscale_node(node_id) {
            return Some(existing.clone());
        }
        if self.is_revoked_node(node_id) {
            return None;
        }
        let token = new_token();
        let phone = Phone {
            id: new_token()[..16].to_owned(),
            name: self.unique_name(node_name),
            token_hash: hash(&token),
            extra_token_hashes: Vec::new(),
            capabilities: Capabilities::PHONE,
            created_ms: now_ms,
            last_seen_ms: now_ms,
            push: None,
            pushes: Vec::new(),
            tailscale_node: Some(node_id.to_owned()),
            tailscale_user: login,
        };
        self.phones.push(phone.clone());
        Some(phone)
    }

    /// A name no other phone has: `iPhone`, then `iPhone 2`.
    fn unique_name(&self, wanted: &str) -> String {
        let taken = |name: &str| self.phones.iter().any(|phone| phone.name == name);
        if !taken(wanted) {
            return wanted.to_owned();
        }
        (2..).map(|count| format!("{wanted} {count}")).find(|name| !taken(name)).expect("an unused name")
    }
}

/// Compares without stopping at the first difference.
fn same(a: &str, b: &str) -> bool {
    let difference = a.bytes().zip(b.bytes()).fold(0u8, |difference, (a, b)| difference | (a ^ b));
    a.len() == b.len() && std::hint::black_box(difference) == 0
}

/// The code on show, and what a phone pairing with it may do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Code {
    pub(crate) code: String,
    pub(crate) capabilities: Capabilities,
    pub(crate) expires_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AskState {
    Waiting,
    /// Allowed: the phone's token, until the phone takes it.
    Allowed {
        token: Option<String>,
        phone: String,
    },
    Denied,
}

/// A phone that opened a code, waiting for the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ask {
    pub(crate) id: String,
    /// The hash of what ties the ask to the browser that made it.
    claim_hash: String,
    pub(crate) phone: String,
    pub(crate) from: String,
    pub(crate) code: String,
    pub(crate) capabilities: Capabilities,
    pub(crate) made_ms: i64,
    pub(crate) state: AskState,
    pub(crate) tailscale_node: Option<String>,
    pub(crate) tailscale_user: Option<String>,
    pub(crate) tailscale_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum PairError {
    #[error("this code is used up or has expired")]
    UsedUp,
    #[error("no phone asks to pair with that")]
    NoAsk,
}

/// The code on show and the asks it brought.
#[derive(Debug, Default)]
pub(crate) struct Pairing {
    pub(crate) code: Option<Code>,
    pub(crate) asks: Vec<Ask>,
}

impl Pairing {
    /// Shows a new code, which replaces any other.
    pub(crate) fn start(&mut self, capabilities: Capabilities, now_ms: i64) -> Code {
        let code = Code { code: new_code(), capabilities, expires_ms: now_ms + CODE_TTL_MS };
        self.code = Some(code.clone());
        code
    }

    /// Drops what has expired.
    pub(crate) fn expire(&mut self, now_ms: i64) {
        if self.code.as_ref().is_some_and(|code| code.expires_ms <= now_ms) {
            self.code = None;
        }
        self.asks.retain(|ask| ask.made_ms + ASK_TTL_MS > now_ms);
    }

    /// A phone opened `code`: the code is used up, and the person is asked.
    /// Answers with the claim that ties the phone's browser to its ask.
    pub(crate) fn ask(
        &mut self,
        code: &str,
        phone: String,
        from: String,
        tailscale: Option<(String, Option<String>, String)>,
        now_ms: i64,
    ) -> Result<(String, Ask), PairError> {
        self.expire(now_ms);
        let wanted = normalized(code);
        let Some(shown) = self.code.take_if(|shown| same(&shown.code, &wanted)) else {
            return Err(PairError::UsedUp);
        };
        let claim = new_token();
        let (tailscale_node, tailscale_user, tailscale_name) = match tailscale {
            Some((node, user, name)) => (Some(node), user, Some(name)),
            None => (None, None, None),
        };
        let ask = Ask {
            id: new_token()[..16].to_owned(),
            claim_hash: hash(&claim),
            phone,
            from,
            code: shown.code,
            capabilities: shown.capabilities,
            made_ms: now_ms,
            state: AskState::Waiting,
            tailscale_node,
            tailscale_user,
            tailscale_name,
        };
        self.asks.push(ask.clone());
        Ok((claim, ask))
    }

    /// The ask `claim` made.
    pub(crate) fn claimed(&mut self, claim: &str, now_ms: i64) -> Option<&mut Ask> {
        self.expire(now_ms);
        let hashed = hash(claim);
        self.asks.iter_mut().find(|ask| same(&ask.claim_hash, &hashed))
    }

    /// The person's answer to ask `id`. Allowed, the phone joins `phones`
    /// with a new token, which its next look at the ask takes.
    pub(crate) fn answer(
        &mut self,
        id: &str,
        allow: bool,
        phones: &mut PhoneBook,
        now_ms: i64,
    ) -> Result<Option<Phone>, PairError> {
        self.expire(now_ms);
        let ask = self.asks.iter_mut().find(|ask| ask.id == id && ask.state == AskState::Waiting).ok_or(PairError::NoAsk)?;
        if !allow {
            ask.state = AskState::Denied;
            return Ok(None);
        }
        let token = new_token();
        if let Some(node_id) = ask.tailscale_node.as_deref() {
            phones.unrevoke_node(node_id);
            if let Some(existing) = phones.by_tailscale_node_mut(node_id) {
                existing.add_token(&token);
                existing.capabilities = ask.capabilities;
                existing.last_seen_ms = now_ms;
                if ask.tailscale_user.is_some() {
                    existing.tailscale_user = ask.tailscale_user.clone();
                }
                let updated = existing.clone();
                ask.state = AskState::Allowed { token: Some(token), phone: updated.id.clone() };
                return Ok(Some(updated));
            }
        }
        let base_name = ask
            .tailscale_name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| ask.phone.split(" · ").next().unwrap_or("Phone"));
        let phone = Phone {
            id: new_token()[..16].to_owned(),
            name: phones.unique_name(base_name),
            token_hash: hash(&token),
            extra_token_hashes: Vec::new(),
            capabilities: ask.capabilities,
            created_ms: now_ms,
            last_seen_ms: now_ms,
            push: None,
            pushes: Vec::new(),
            tailscale_node: ask.tailscale_node.clone(),
            tailscale_user: ask.tailscale_user.clone(),
        };
        ask.state = AskState::Allowed { token: Some(token), phone: phone.id.clone() };
        phones.phones.push(phone.clone());
        Ok(Some(phone))
    }

    /// The asks still waiting for the person.
    pub(crate) fn waiting(&self) -> impl Iterator<Item = &Ask> {
        self.asks.iter().filter(|ask| ask.state == AskState::Waiting)
    }
}

/// Single-use, short-lived tickets that transfer a paired phone's session
/// between this machine's LAN and Tailscale origins without re-approving.
#[derive(Debug, Default)]
pub(crate) struct SwitchTickets {
    tickets: Vec<SwitchTicket>,
}

#[derive(Debug, Clone)]
struct SwitchTicket {
    token_hash: String,
    phone_id: String,
    expires_ms: i64,
}

impl SwitchTickets {
    pub(crate) fn issue(&mut self, phone_id: String, now_ms: i64) -> String {
        self.tickets.retain(|ticket| ticket.expires_ms > now_ms);
        if self.tickets.len() >= 32 {
            let overflow = self.tickets.len() - 31;
            self.tickets.drain(..overflow);
        }
        let token = new_token();
        self.tickets.push(SwitchTicket { token_hash: hash(&token), phone_id, expires_ms: now_ms + SWITCH_TTL_MS });
        token
    }

    pub(crate) fn claim(&mut self, token: &str, now_ms: i64) -> Option<String> {
        self.tickets.retain(|ticket| ticket.expires_ms > now_ms);
        let hashed = hash(token);
        let index = self.tickets.iter().position(|ticket| same(&ticket.token_hash, &hashed))?;
        Some(self.tickets.remove(index).phone_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_easy_to_read_and_type() {
        let code = new_code();
        assert_eq!(code.len(), CODE_LENGTH);
        assert!(code.bytes().all(|byte| ALPHABET.contains(&byte)), "{code}");
        assert_eq!(shown("K7QM2XPA"), "K7QM-2XPA");
        assert_eq!(normalized(" k7qm-2xpa "), "K7QM2XPA");
        assert_ne!(new_code(), new_code());
    }

    #[test]
    fn a_code_pairs_one_phone_once_the_person_allows_it() {
        let (mut pairing, mut phones, now) = (Pairing::default(), PhoneBook::default(), 1_000);
        let code = pairing.start(Capabilities::PHONE, now);
        let (claim, ask) = pairing
            .ask(&shown(&code.code).to_lowercase(), "iPhone · Safari 19".into(), "192.168.1.41".into(), None, now)
            .unwrap();
        assert_eq!(
            pairing.ask(&code.code, "Android".into(), "192.168.1.9".into(), None, now),
            Err(PairError::UsedUp),
            "used once"
        );
        assert_eq!(pairing.claimed(&claim, now).unwrap().state, AskState::Waiting);
        assert!(pairing.claimed("someone else's", now).is_none());
        let phone = pairing.answer(&ask.id, true, &mut phones, now).unwrap().unwrap();
        assert_eq!((phone.name.as_str(), phone.capabilities), ("iPhone", Capabilities::PHONE));
        let AskState::Allowed { token: Some(token), .. } = pairing.claimed(&claim, now).unwrap().state.clone() else {
            panic!("allowed")
        };
        assert_eq!(phones.by_token(&token).unwrap().id, phone.id);
        assert!(phones.by_token(&new_token()).is_none());
        assert!(!phones.phones[0].token_hash.contains(&token), "only the token's hash is kept");
        assert_eq!(pairing.answer(&ask.id, true, &mut phones, now), Err(PairError::NoAsk), "answered once");
    }

    #[test]
    fn a_denied_ask_pairs_nothing() {
        let (mut pairing, mut phones, now) = (Pairing::default(), PhoneBook::default(), 1_000);
        let code = pairing.start(Capabilities::PHONE, now);
        let (claim, ask) = pairing.ask(&code.code, "Android".into(), "192.168.1.9".into(), None, now).unwrap();
        assert_eq!(pairing.answer(&ask.id, false, &mut phones, now), Ok(None));
        assert_eq!(pairing.claimed(&claim, now).unwrap().state, AskState::Denied);
        assert!(phones.phones.is_empty());
    }

    #[test]
    fn codes_and_asks_expire() {
        let (mut pairing, mut phones) = (Pairing::default(), PhoneBook::default());
        let code = pairing.start(Capabilities::PHONE, 0);
        assert_eq!(pairing.ask(&code.code, "iPhone".into(), "x".into(), None, CODE_TTL_MS), Err(PairError::UsedUp));
        let code = pairing.start(Capabilities::PHONE, 0);
        let (_, ask) = pairing.ask(&code.code, "iPhone".into(), "x".into(), None, 10).unwrap();
        assert_eq!(pairing.answer(&ask.id, true, &mut phones, 10 + ASK_TTL_MS), Err(PairError::NoAsk));
    }

    #[test]
    fn a_new_code_replaces_the_one_on_show() {
        let mut pairing = Pairing::default();
        let first = pairing.start(Capabilities::PHONE, 0);
        pairing.start(Capabilities::ALL, 0);
        assert_eq!(pairing.ask(&first.code, "iPhone".into(), "x".into(), None, 1), Err(PairError::UsedUp));
    }

    #[test]
    fn phones_get_names_of_their_own() {
        let (mut pairing, mut phones) = (Pairing::default(), PhoneBook::default());
        for _ in 0..2 {
            let code = pairing.start(Capabilities::PHONE, 0);
            let (_, ask) = pairing.ask(&code.code, "iPhone · Safari 19".into(), "x".into(), None, 0).unwrap();
            pairing.answer(&ask.id, true, &mut phones, 0).unwrap();
        }
        let names: Vec<_> = phones.phones.iter().map(|phone| phone.name.as_str()).collect();
        assert_eq!(names, ["iPhone", "iPhone 2"]);
    }

    #[test]
    fn the_phone_book_is_kept_privately() {
        let dir = tempfile::tempdir().unwrap();
        let mut phones = PhoneBook::default();
        phones.phones.push(Phone {
            id: "p1".into(),
            name: "iPhone".into(),
            token_hash: hash("t"),
            extra_token_hashes: Vec::new(),
            capabilities: Capabilities::PHONE,
            created_ms: 1,
            last_seen_ms: 2,
            push: None,
            pushes: Vec::new(),
            tailscale_node: None,
            tailscale_user: None,
        });
        phones.save(dir.path()).unwrap();
        assert_eq!(PhoneBook::load(dir.path()).unwrap(), phones);
        assert_eq!(PhoneBook::load(&dir.path().join("none")).unwrap(), PhoneBook::default());
    }

    #[test]
    fn tailscale_node_binding_avoids_duplicates_and_revocation_stays_blocked() {
        let mut phones = PhoneBook::default();
        let phone = phones.auto_allow_tailscale("node-1", "ada-iphone", Some("ada@example.com".into()), 100).unwrap();
        assert_eq!(phone.name, "ada-iphone");
        assert_eq!(phones.by_tailscale_node("node-1").unwrap().id, phone.id);
        // Same node re-uses the existing entry.
        assert_eq!(phones.auto_allow_tailscale("node-1", "ada-iphone", None, 200).unwrap().id, phone.id);
        assert_eq!(phones.phones.len(), 1);
        // Revoking remembers the node so auto-allow refuses it.
        phones.remove(&phone.id).unwrap();
        assert!(phones.is_revoked_node("node-1"));
        assert!(phones.auto_allow_tailscale("node-1", "ada-iphone", None, 300).is_none());
        // Explicitly pairing that node again unrevokes it.
        let mut pairing = Pairing::default();
        let code = pairing.start(Capabilities::ALL, 400);
        let (_, ask) = pairing
            .ask(
                &code.code,
                "iPhone · Safari 19".into(),
                "100.64.0.9".into(),
                Some(("node-1".into(), Some("ada@example.com".into()), "ada-iphone".into())),
                400,
            )
            .unwrap();
        let re_paired = pairing.answer(&ask.id, true, &mut phones, 401).unwrap().unwrap();
        assert!(!phones.is_revoked_node("node-1"));
        assert_eq!(re_paired.tailscale_node.as_deref(), Some("node-1"));
    }

    #[test]
    fn switch_tickets_are_single_use_and_expire() {
        let mut tickets = SwitchTickets::default();
        let token = tickets.issue("p1".into(), 1_000);
        assert_eq!(tickets.claim(&token, 1_500).as_deref(), Some("p1"));
        assert_eq!(tickets.claim(&token, 1_501), None, "single use");
        let expired = tickets.issue("p2".into(), 2_000);
        assert_eq!(tickets.claim(&expired, 2_000 + SWITCH_TTL_MS), None, "expired");
    }

    #[test]
    fn multi_origin_push_subscriptions_stay_distinct_and_deduplicate() {
        let mut phone = Phone {
            id: "p1".into(),
            name: "iPhone".into(),
            token_hash: hash("t"),
            extra_token_hashes: Vec::new(),
            capabilities: Capabilities::PHONE,
            created_ms: 1,
            last_seen_ms: 2,
            push: None,
            pushes: Vec::new(),
            tailscale_node: None,
            tailscale_user: None,
        };
        let a = PushSubscription { endpoint: "https://push.example/a".into(), p256dh: "k1".into(), auth: "a1".into() };
        let b = PushSubscription { endpoint: "https://push.example/b".into(), p256dh: "k2".into(), auth: "a2".into() };
        phone.upsert_push(a.clone());
        phone.upsert_push(b.clone());
        phone.upsert_push(b.clone());
        assert_eq!(phone.all_pushes().len(), 2);
        phone.remove_push(Some(&a.endpoint));
        assert_eq!(phone.all_pushes(), vec![b]);
        phone.remove_push(None);
        assert!(!phone.has_push());
    }

    #[test]
    fn browsers_are_described_as_people_know_them() {
        let iphone = "Mozilla/5.0 (iPhone; CPU iPhone OS 19_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/19.0 Mobile/15E148 Safari/604.1";
        let pixel = "Mozilla/5.0 (Linux; Android 15; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Mobile Safari/537.36";
        let firefox = "Mozilla/5.0 (Android 15; Mobile; rv:144.0) Gecko/144.0 Firefox/144.0";
        assert_eq!(describe(iphone), "iPhone · Safari 19");
        assert_eq!(describe(pixel), "Android · Chrome 142");
        assert_eq!(describe(firefox), "Android · Firefox 144");
        assert_eq!(describe("curl/8"), "A device");
    }
}
