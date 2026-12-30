//! Open imports by id, undone when nobody goes on with them.

use super::{connect::ConnConfig, import::Import};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::Duration,
};
use tokio::task::JoinSet;

pub struct Entry {
    /// The id of the saved connection.
    pub connection: String,
    /// Its settings when the import began.
    pub config: ConnConfig,
    pub import: Import,
}

type Entries = Mutex<HashMap<String, Arc<Entry>>>;

/// An import that has ended stays for a while too, so that its result can be asked for again.
pub struct Imports {
    entries: Arc<Entries>,
}

impl Imports {
    /// `idle` is how long an import may wait for its next request. Must be called inside a Tokio
    /// runtime.
    pub fn new(idle: Duration) -> Imports {
        let entries = Arc::new(Entries::default());
        tokio::spawn(clean_up(Arc::downgrade(&entries), idle));
        Imports { entries }
    }

    /// Keeps the import, and returns its new id.
    pub fn add(&self, entry: Entry) -> Result<String, getrandom::Error> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes)?;
        let id = format!("i{:032x}", u128::from_be_bytes(bytes));
        entry.import.touch();
        lock(&self.entries).insert(id.clone(), Arc::new(entry));
        Ok(id)
    }

    pub fn get(&self, id: &str) -> Option<Arc<Entry>> {
        let entries = lock(&self.entries);
        let entry = entries.get(id)?;
        // The clean-up looks at this under the same lock, so it cannot come in between.
        entry.import.touch();
        Some(entry.clone())
    }

    /// Undoes the import and forgets it. False when that is no longer possible.
    pub async fn cancel(&self, id: &str, entry: &Entry) -> bool {
        let undone = entry.import.cancel().await;
        if undone {
            lock(&self.entries).remove(id);
        }
        undone
    }

    /// Undoes the imports that began with other settings than their connection has now. A request
    /// that runs ends first, and if the settings are the same again by then, the import goes on.
    /// They stay known, so that the next request learns why.
    ///
    /// Must be called inside a Tokio runtime.
    pub fn follow(&self, connection: &str, config: Option<&ConnConfig>) {
        for entry in lock(&self.entries).values() {
            if entry.connection != connection {
                continue;
            }
            let outdated = Some(&entry.config) != config;
            entry.import.set_outdated(outdated);
            if outdated {
                let entry = entry.clone();
                tokio::spawn(async move { entry.import.leave_outdated().await });
            }
        }
    }

    /// Undoes what is open on a connection that was deleted. All together, because each may wait
    /// for a server that does not answer.
    pub async fn close(&self, connection: &str) {
        let of_it = |(id, entry): (&String, &Arc<Entry>)| (id.clone(), entry.clone());
        let mut open: Vec<_> = lock(&self.entries).iter().map(of_it).collect();
        open.retain(|(_, entry)| entry.connection == connection);
        let mut undoing = JoinSet::new();
        for (id, entry) in open {
            undoing.spawn(async move { entry.import.cancel().await.then_some(id) });
        }
        let undone = undoing.join_all().await;
        let mut entries = lock(&self.entries);
        for id in undone.iter().flatten() {
            entries.remove(id);
        }
    }
}

fn lock(entries: &Entries) -> MutexGuard<'_, HashMap<String, Arc<Entry>>> {
    entries.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs until the owner is dropped.
async fn clean_up(entries: Weak<Entries>, idle: Duration) {
    let mut timer = tokio::time::interval((idle / 4).min(Duration::from_secs(15)));
    loop {
        timer.tick().await;
        let Some(entries) = entries.upgrade() else { return };
        // Dropping an import closes its connection, so Postgres undoes what it did.
        lock(&entries).retain(|_, entry| entry.import.idle() < idle);
    }
}
