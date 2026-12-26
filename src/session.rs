use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const MAX_SESSIONS: usize = 256;

struct Session {
    created: Instant,
    last_seen: Instant,
}

/// Logins, kept in memory like the pastes. Logging out really ends a session,
/// so a cookie left on (or copied from) another device stops working.
pub struct Sessions {
    map: Mutex<HashMap<String, Session>>,
    idle: Duration,
    max_age: Duration,
}

impl Sessions {
    pub fn new(idle: Duration, max_age: Duration) -> Self {
        Self { map: Mutex::new(HashMap::new()), idle, max_age }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Session>> {
        self.map.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn alive(&self, s: &Session, now: Instant) -> bool {
        now.duration_since(s.last_seen) < self.idle && now.duration_since(s.created) < self.max_age
    }

    pub fn create(&self) -> String {
        let now = Instant::now();
        let token = nanoid::nanoid!(32);
        let mut map = self.lock();
        map.retain(|_, s| self.alive(s, now));
        if map.len() >= MAX_SESSIONS {
            let oldest = map.iter().min_by_key(|(_, s)| s.last_seen).map(|(k, _)| k.clone());
            if let Some(oldest) = oldest {
                map.remove(&oldest);
            }
        }
        map.insert(token.clone(), Session { created: now, last_seen: now });
        token
    }

    /// Whether the token is a live session. Counts as activity if it is.
    pub fn check(&self, token: &str) -> bool {
        let now = Instant::now();
        let mut map = self.lock();
        match map.get_mut(token) {
            Some(s) if self.alive(s, now) => {
                s.last_seen = now;
                true
            }
            Some(_) => {
                map.remove(token);
                false
            }
            None => false,
        }
    }

    pub fn remove(&self, token: &str) {
        self.lock().remove(token);
    }

    pub fn clear(&self) {
        self.lock().clear();
    }

    pub fn sweep(&self) {
        let now = Instant::now();
        self.lock().retain(|_, s| self.alive(s, now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn created_session_is_valid_until_removed() {
        let s = Sessions::new(HOUR, HOUR);
        let a = s.create();
        let b = s.create();
        assert_ne!(a, b);
        assert!(s.check(&a));
        s.remove(&a);
        assert!(!s.check(&a));
        assert!(s.check(&b));
        s.clear();
        assert!(!s.check(&b));
    }

    #[test]
    fn unknown_tokens_are_rejected() {
        let s = Sessions::new(HOUR, HOUR);
        s.create();
        assert!(!s.check(""));
        assert!(!s.check("dXNlcjo5OTk5OTk5OTk5.c2ln"));
    }

    #[test]
    fn activity_extends_idle_time_but_not_the_maximum() {
        let ms = Duration::from_millis;
        let s = Sessions::new(ms(80), ms(200));
        let t = s.create();
        for _ in 0..3 {
            std::thread::sleep(ms(40));
            assert!(s.check(&t));
        }
        std::thread::sleep(ms(100));
        assert!(!s.check(&t));
        let s = Sessions::new(HOUR, ms(30));
        let t = s.create();
        std::thread::sleep(ms(40));
        assert!(!s.check(&t));
    }

    #[test]
    fn number_of_sessions_is_bounded() {
        let s = Sessions::new(HOUR, HOUR);
        for _ in 0..MAX_SESSIONS + 20 {
            s.create();
        }
        assert_eq!(s.lock().len(), MAX_SESSIONS);
    }
}
