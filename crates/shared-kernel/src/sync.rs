//! Locks that stay usable after a panic.
//!
//! A standard lock is "poisoned" when a thread panics while holding it, and every later `lock()`
//! then fails. For a daemon that is meant to keep running on a small device, that turns one bug
//! in one thread into a node that stops answering. These helpers take the data as it was left: the
//! state protected by the locks of this project is updated in small steps that keep it readable.

use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

pub trait LockExt<T> {
    /// The guard, even if another thread panicked while holding the lock.
    fn locked(&self) -> MutexGuard<'_, T>;
}

impl<T> LockExt<T> for Mutex<T> {
    fn locked(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub trait RwLockExt<T> {
    fn reading(&self) -> RwLockReadGuard<'_, T>;
    fn writing(&self) -> RwLockWriteGuard<'_, T>;
}

impl<T> RwLockExt<T> for RwLock<T> {
    fn reading(&self) -> RwLockReadGuard<'_, T> {
        self.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn writing(&self) -> RwLockWriteGuard<'_, T> {
        self.write().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    /// A thread that panics with the lock held does not make the lock unusable for the others.
    #[test]
    fn a_lock_stays_usable_after_a_panic_in_another_thread() {
        let mutex = Arc::new(Mutex::new(1));
        let m = mutex.clone();
        let _ = std::thread::spawn(move || {
            let _guard = m.locked();
            panic!("a bug in one thread");
        })
        .join();
        assert!(mutex.is_poisoned());
        *mutex.locked() += 1;
        assert_eq!(*mutex.locked(), 2);

        let rw = Arc::new(RwLock::new(1));
        let r = rw.clone();
        let _ = std::thread::spawn(move || {
            let _guard = r.writing();
            panic!("a bug in one thread");
        })
        .join();
        *rw.writing() += 1;
        assert_eq!(*rw.reading(), 2);
    }
}
