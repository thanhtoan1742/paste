use bytes::Bytes;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

use crate::config::Config;
use crate::session::Sessions;

/// Bytes held by stored pastes and by requests still being read. Sharing one
/// counter is what keeps the whole process inside a fixed memory limit.
#[derive(Default)]
pub struct Budget {
    used: AtomicUsize,
}

impl Budget {
    #[cfg(test)]
    pub fn used(&self) -> usize {
        self.used.load(Ordering::Relaxed)
    }
}

/// A share of the budget, returned when dropped. It lives next to the bytes it
/// covers, so a slow download of a deleted paste still counts.
pub struct Reservation {
    budget: Arc<Budget>,
    bytes: usize,
}

impl Reservation {
    pub fn new(budget: &Arc<Budget>) -> Self {
        Self { budget: budget.clone(), bytes: 0 }
    }

    /// Reserve `n` more bytes unless that would take total use past `limit`.
    #[must_use]
    pub fn grow(&mut self, n: usize, limit: usize) -> bool {
        let ok = self
            .budget
            .used
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(n).filter(|&total| total <= limit)
            })
            .is_ok();
        if ok {
            self.bytes += n;
        }
        ok
    }

    pub fn shrink_to(&mut self, n: usize) {
        if n < self.bytes {
            self.budget.used.fetch_sub(self.bytes - n, Ordering::Relaxed);
            self.bytes = n;
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.budget.used.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

/// A buffer together with its reservation.
pub struct Counted {
    pub data: Vec<u8>,
    pub reservation: Reservation,
}

impl AsRef<[u8]> for Counted {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

pub struct TextBlob {
    pub text: String,
    pub reservation: Reservation,
}

#[derive(Clone)]
pub enum PasteContent {
    Text(Arc<TextBlob>),
    Image {
        data: Bytes,
        mime: &'static str,
        filename: String,
    },
}

#[derive(Clone)]
pub struct PasteEntry {
    pub content: PasteContent,
    pub private: bool,
    pub created_at: Instant,
    pub expires_at: Instant,
}

pub struct AppState {
    pub pastes: RwLock<HashMap<String, PasteEntry>>,
    pub sessions: Sessions,
    pub budget: Arc<Budget>,
    pub config: Config,
}

pub fn new_app_state(config: Config) -> Arc<AppState> {
    Arc::new(AppState {
        pastes: RwLock::new(HashMap::new()),
        sessions: Sessions::new(
            Duration::from_secs(config.session_idle_mins.saturating_mul(60)),
            Duration::from_secs(config.session_ttl_secs),
        ),
        budget: Arc::new(Budget::default()),
        config,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservations_respect_the_limit_and_return_on_drop() {
        let budget = Arc::new(Budget::default());
        let mut a = Reservation::new(&budget);
        assert!(a.grow(60, 100));
        let mut b = Reservation::new(&budget);
        assert!(!b.grow(41, 100));
        assert!(b.grow(40, 100));
        assert!(!b.grow(usize::MAX, usize::MAX));
        a.shrink_to(10);
        assert_eq!(budget.used(), 50);
        drop(a);
        drop(b);
        assert_eq!(budget.used(), 0);
    }

    #[test]
    fn slices_keep_the_reservation_alive() {
        let budget = Arc::new(Budget::default());
        let mut reservation = Reservation::new(&budget);
        assert!(reservation.grow(4, 10));
        let whole = Bytes::from_owner(Counted { data: b"abcd".to_vec(), reservation });
        let part = whole.slice(1..3);
        drop(whole);
        assert_eq!(budget.used(), 4);
        assert_eq!(&part[..], b"bc");
        drop(part);
        assert_eq!(budget.used(), 0);
    }
}
