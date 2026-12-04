use std::time::{Duration, Instant};

use rand::RngCore;
use std::collections::HashMap;
use std::sync::RwLock;

#[derive(Clone, Debug)]
pub struct Session {
    pub username: String,
    pub csrf: String,
    pub expires: Instant,
}

#[derive(Default)]
pub struct SessionStore {
    inner: RwLock<HashMap<String, Session>>,
}

impl SessionStore {
    pub fn create(&self, username: &str, ttl: Duration, max_sessions: usize) -> (String, String) {
        let id = random_token();
        let csrf = random_token();
        let session = Session {
            username: username.to_string(),
            csrf: csrf.clone(),
            expires: Instant::now() + ttl,
        };
        let mut sessions = self.inner.write().expect("session store poisoned");
        sessions.insert(id.clone(), session);
        let limit = max_sessions.max(1);
        while sessions.len() > limit {
            let oldest = sessions
                .iter()
                .min_by_key(|(_, session)| session.expires)
                .map(|(id, _)| id.clone());
            match oldest {
                Some(id) => {
                    sessions.remove(&id);
                }
                None => break,
            }
        }
        (id, csrf)
    }

    pub fn get(&self, id: &str) -> Option<Session> {
        let session = self
            .inner
            .read()
            .expect("session store poisoned")
            .get(id)
            .cloned()?;
        if session.expires <= Instant::now() {
            self.remove(id);
            return None;
        }
        Some(session)
    }

    pub fn remove(&self, id: &str) {
        self.inner
            .write()
            .expect("session store poisoned")
            .remove(id);
    }

    pub fn validate_csrf(&self, id: &str, token: &str) -> bool {
        self.get(id)
            .map(|session| session.csrf == token)
            .unwrap_or(false)
    }

    pub fn purge_expired(&self) {
        let now = Instant::now();
        self.inner
            .write()
            .expect("session store poisoned")
            .retain(|_, session| session.expires > now);
    }

    pub fn ids(&self) -> std::collections::HashSet<String> {
        self.inner
            .read()
            .expect("session store poisoned")
            .keys()
            .cloned()
            .collect()
    }
}

fn random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    // INVENTORY: auth.5.4
    // INVENTORY: auth.7.1
    #[test]
    fn creates_and_removes_a_session() {
        let store = SessionStore::default();
        let (id, csrf) = store.create("den", Duration::from_secs(60), 8);
        assert_eq!(store.get(&id).unwrap().username, "den");
        assert!(store.validate_csrf(&id, &csrf));
        store.remove(&id);
        assert!(store.get(&id).is_none());
    }

    // INVENTORY: auth.7.4
    #[test]
    fn rejects_expired_sessions() {
        let store = SessionStore::default();
        let (id, _) = store.create("den", Duration::from_secs(0), 8);
        std::thread::sleep(Duration::from_millis(1));
        assert!(store.get(&id).is_none());
    }

    // INVENTORY: auth.6.1
    // INVENTORY: auth.6.2
    #[test]
    fn caps_the_number_of_active_sessions() {
        let store = SessionStore::default();
        let first = store.create("alice", Duration::from_secs(60), 2).0;
        let second = store.create("alice", Duration::from_secs(61), 2).0;
        let third = store.create("alice", Duration::from_secs(62), 2).0;
        assert!(store.get(&first).is_none());
        assert!(store.get(&second).is_some());
        assert!(store.get(&third).is_some());
    }

    // INVENTORY: auth.5.1
    #[test]
    fn create_returns_hex_ids() {
        let store = SessionStore::default();
        let (id, csrf) = store.create("alice", Duration::from_secs(60), 8);
        assert_eq!(id.len(), 64);
        assert_eq!(csrf.len(), 64);
        assert!(id.chars().all(|character| character.is_ascii_hexdigit()));
        assert!(csrf.chars().all(|character| character.is_ascii_hexdigit()));
        assert_ne!(id, csrf);
    }

    // INVENTORY: auth.5.2
    #[test]
    fn get_returns_the_expiry() {
        let store = SessionStore::default();
        let now = Instant::now();
        let (id, csrf) = store.create("alice", Duration::from_secs(60), 8);
        let session = store.get(&id).unwrap();
        assert_eq!(session.username, "alice");
        assert_eq!(session.csrf, csrf);
        assert!(session.expires > now + Duration::from_secs(59));
        assert!(session.expires <= now + Duration::from_secs(61));
    }

    // INVENTORY: auth.5.3
    // INVENTORY: auth.9.1
    #[test]
    fn expired_lookup_removes_the_entry() {
        let store = SessionStore::default();
        let _live = store.create("live", Duration::from_secs(60), 8).0;
        let (expired, _) = store.create("expired", Duration::from_secs(0), 8);
        std::thread::sleep(Duration::from_millis(1));
        let before = store.ids().len();
        assert!(store.get(&expired).is_none());
        assert_eq!(store.ids().len(), before - 1);
        assert_eq!(store.ids().len(), 1);
    }

    // INVENTORY: auth.5.5
    #[test]
    fn csrf_is_false_for_an_unknown_session() {
        assert!(!SessionStore::default().validate_csrf("missing", "anything"));
    }

    // INVENTORY: auth.6.3
    #[test]
    fn max_sessions_zero_means_one() {
        let store = SessionStore::default();
        let first = store.create("alice", Duration::from_secs(60), 0).0;
        let second = store.create("alice", Duration::from_secs(61), 0).0;
        assert_eq!(store.ids().len(), 1);
        assert!(store.get(&first).is_none());
        assert!(store.get(&second).is_some());
    }

    // INVENTORY: auth.6.4
    #[test]
    fn never_exceeds_the_cap() {
        for cap in [1usize, 2, 5] {
            let store = SessionStore::default();
            let mut ids = Vec::new();
            for index in 0..cap + 3 {
                ids.push(
                    store
                        .create("alice", Duration::from_secs(60 + index as u64), cap)
                        .0,
                );
                assert!(store.ids().len() <= cap);
            }
            assert!(store.get(&ids[0]).is_none());
            assert!(store.get(ids.last().unwrap()).is_some());
        }
    }

    // INVENTORY: auth.7.2
    #[test]
    fn csrf_rejects_a_different_token() {
        let store = SessionStore::default();
        let (id, _) = store.create("alice", Duration::from_secs(60), 8);
        assert!(!store.validate_csrf(&id, "deadbeef"));
    }

    // INVENTORY: auth.7.3
    #[test]
    fn csrf_rejects_a_missing_token() {
        let store = SessionStore::default();
        let (id, _) = store.create("alice", Duration::from_secs(60), 8);
        assert!(!store.validate_csrf(&id, ""));
    }

    // INVENTORY: auth.9.2
    #[test]
    fn purge_expired_keeps_live_sessions() {
        let store = SessionStore::default();
        let live_early = store.create("one", Duration::from_secs(60), 8).0;
        let expired = store.create("two", Duration::from_secs(0), 8).0;
        let live_late = store.create("three", Duration::from_secs(120), 8).0;
        std::thread::sleep(Duration::from_millis(1));
        store.purge_expired();
        assert!(!store.ids().contains(&expired));
        assert!(store.ids().contains(&live_early));
        assert!(store.ids().contains(&live_late));
    }
}
