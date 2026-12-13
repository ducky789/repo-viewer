//! Background computation bookkeeping: no duplicate keys, bounded concurrency.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use super::cache::Key;

pub struct Jobs {
    running: Arc<Mutex<HashSet<Key>>>,
    max: usize,
}

/// Held while a job runs; releases its slot when dropped.
pub struct Guard {
    running: Arc<Mutex<HashSet<Key>>>,
    key: Key,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.running.lock().unwrap().remove(&self.key);
    }
}

impl Jobs {
    pub fn new(max: usize) -> Jobs {
        Jobs {
            running: Arc::new(Mutex::new(HashSet::new())),
            max,
        }
    }

    /// Start a job for `key` unless one is already running or the limit is reached.
    pub fn try_start(&self, key: &Key) -> Option<Guard> {
        let mut running = self.running.lock().unwrap();
        if running.contains(key) || running.len() >= self.max {
            return None;
        }
        running.insert(key.clone());
        Some(Guard {
            running: self.running.clone(),
            key: key.clone(),
        })
    }

    #[cfg(test)]
    pub fn running(&self) -> usize {
        self.running.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedup_and_limit() {
        let jobs = Jobs::new(2);
        let k = |d: &str| Key {
            repo: "r".into(),
            tip: "t".into(),
            dir: d.into(),
        };
        let a = jobs.try_start(&k("a")).unwrap();
        assert!(jobs.try_start(&k("a")).is_none());
        let _b = jobs.try_start(&k("b")).unwrap();
        assert!(jobs.try_start(&k("c")).is_none());
        drop(a);
        assert_eq!(jobs.running(), 1);
        assert!(jobs.try_start(&k("c")).is_some());
    }
}
