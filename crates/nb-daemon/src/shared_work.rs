//! Work whose result many can use, such as reading a folder for each chat that starts in it. Whoever asks while it is
//! done waits for the next one: what is done now may already be past what changed before they asked.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::broadcast::{Sender, channel};

struct Place<T> {
    turn: Arc<tokio::sync::Mutex<()>>,
    /// Those that wait for the work that hasn't begun.
    next: Option<Sender<T>>,
}

pub(crate) struct SharedWork<T>(Mutex<HashMap<PathBuf, Place<T>>>);

impl<T> Default for SharedWork<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T: Clone> SharedWork<T> {
    /// What `work` gives for `place`, begun after this was called.
    pub(crate) async fn begun_from_now<F: Future<Output = T>>(&self, place: &Path, work: impl FnOnce() -> F) -> T {
        let (turn, tells) = loop {
            let mut heard = {
                let mut places = self.places();
                let of = places.entry(place.into()).or_insert_with(|| Place { turn: Arc::default(), next: None });
                match &of.next {
                    Some(next) => next.subscribe(),
                    None => {
                        let tells = channel(1).0;
                        of.next = Some(tells.clone());
                        break (of.turn.clone(), tells);
                    }
                }
            };
            // When whoever was to do it is gone, one of those that waited does it.
            if let Ok(result) = heard.recv().await {
                return result;
            }
        };
        let does = Does { shared: self, place, tells };
        let _turn = turn.lock().await;
        does.begins();
        let result = work().await;
        let _ = does.tells.send(result.clone());
        result
    }

    fn places(&self) -> MutexGuard<'_, HashMap<PathBuf, Place<T>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The one that does the work, also when it is dropped before that.
struct Does<'a, T> {
    shared: &'a SharedWork<T>,
    place: &'a Path,
    tells: Sender<T>,
}

impl<T> Does<'_, T> {
    fn begins(&self) {
        let mut places = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(of) = places.get_mut(self.place) else { return };
        if of.next.as_ref().is_some_and(|next| next.same_channel(&self.tells)) {
            of.next = None;
        }
    }
}

impl<T> Drop for Does<'_, T> {
    fn drop(&mut self) {
        self.begins();
        let mut places = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        // One of the two is held by the map, the other by this one.
        if places.get(self.place).is_some_and(|of| of.next.is_none() && Arc::strong_count(&of.turn) <= 2) {
            places.remove(self.place);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;

    /// A folder as a number that somebody changes, and how often it was read.
    #[derive(Default)]
    struct Folder {
        now: AtomicUsize,
        reads: AtomicUsize,
        goes_on: Notify,
        shared: SharedWork<usize>,
    }

    impl Folder {
        fn read(self: &Arc<Self>) -> tokio::task::JoinHandle<usize> {
            let it = self.clone();
            tokio::spawn(async move {
                let work = || async {
                    it.reads.fetch_add(1, Ordering::SeqCst);
                    let seen = it.now.load(Ordering::SeqCst);
                    it.goes_on.notified().await;
                    seen
                };
                it.shared.begun_from_now(Path::new("/project"), work).await
            })
        }

        async fn settles(&self) {
            for _ in 0..50 {
                tokio::task::yield_now().await;
            }
        }
    }

    #[tokio::test]
    async fn who_asks_later_sees_what_changed_and_many_share_one_look() {
        let folder = Arc::new(Folder::default());
        let first = folder.read();
        folder.settles().await;
        folder.now.store(1, Ordering::SeqCst);
        let later: Vec<_> = (0..9).map(|_| folder.read()).collect();
        folder.settles().await;
        folder.goes_on.notify_one();
        assert_eq!(first.await.unwrap(), 0);
        folder.settles().await;
        folder.goes_on.notify_one();
        for one in later {
            assert_eq!(one.await.unwrap(), 1);
        }
        assert_eq!(folder.reads.load(Ordering::SeqCst), 2);
        assert!(folder.shared.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn when_the_one_that_was_to_look_is_gone_another_does() {
        let folder = Arc::new(Folder::default());
        let first = folder.read();
        folder.settles().await;
        let (gone, stays) = (folder.read(), folder.read());
        folder.settles().await;
        gone.abort();
        folder.goes_on.notify_one();
        first.await.unwrap();
        folder.settles().await;
        folder.goes_on.notify_one();
        assert_eq!(stays.await.unwrap(), 0);
        assert!(folder.shared.0.lock().unwrap().is_empty());
    }
}
