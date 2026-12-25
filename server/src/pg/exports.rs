//! The exports of one tab by their keys, from the user's choices to the end of the download.

use super::export::Choices;
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{Instant, sleep_until},
};

/// How long a download has to begin.
pub const BEGIN_WITHIN: Duration = Duration::from_secs(30);

/// What to write.
#[derive(Debug, Clone)]
pub struct Order {
    pub result_id: u64,
    /// The file name, without its extension.
    pub name: String,
    pub choices: Choices,
}

/// How an export ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Exported {
    pub rows: u64,
    pub error: Option<String>,
}

type Ending = watch::Sender<Option<Exported>>;
pub type End = watch::Receiver<Option<Exported>>;

/// An export whose download has begun. It must say how it ended.
pub struct Download {
    pub order: Order,
    pub ending: Ending,
}

/// Why there is no download for a key.
#[derive(Debug, PartialEq, Eq)]
pub enum NotBegun {
    Unknown,
    /// Another download has it.
    Taken,
    /// It ended before, for this reason.
    Ended(String),
}

struct Export {
    /// Taken when the download begins. The page of 0.2 asks for the end before there is an order.
    waiting: Option<(Option<Order>, Ending)>,
    /// When it is too late to begin.
    until: Instant,
    end: End,
}

impl Export {
    /// Whether it goes on, or can still begin.
    fn is_open(&self) -> bool {
        // The sender lives as long as the export.
        let goes_on = self.end.has_changed().is_ok();
        goes_on && (self.waiting.is_none() || Instant::now() < self.until)
    }

    fn give_up(&mut self, reason: &str) {
        if let Some((_, ending)) = self.waiting.take() {
            ending.send_replace(Some(Exported { rows: 0, error: Some(reason.to_owned()) }));
        }
    }
}

pub struct Exports {
    exports: Mutex<HashMap<String, Export>>,
    begin_within: Duration,
}

impl Exports {
    pub fn new(begin_within: Duration) -> Exports {
        Exports { exports: Mutex::default(), begin_within }
    }

    /// Keeps an order until its download begins, and returns its new key.
    pub fn add(&self, order: Order) -> Result<String, getrandom::Error> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes)?;
        let key = format!("e{:032x}", u128::from_be_bytes(bytes));
        self.insert(&mut self.lock(), &key, Some(order));
        Ok(key)
    }

    fn insert(&self, exports: &mut HashMap<String, Export>, key: &str, order: Option<Order>) {
        exports.retain(|_, export| export.is_open());
        let (ending, end) = watch::channel(None);
        let until = Instant::now() + self.begin_within;
        exports.insert(key.to_owned(), Export { waiting: Some((order, ending)), until, end });
    }

    /// Takes the order, which only one download can have.
    pub fn begin(&self, key: &str) -> Result<Download, NotBegun> {
        let mut exports = self.lock();
        let export = exports.get_mut(key).ok_or(NotBegun::Unknown)?;
        if Instant::now() >= export.until {
            export.give_up(&self.late());
        }
        match export.waiting.take() {
            Some((Some(order), ending)) => Ok(Download { order, ending }),
            Some(unknown) => {
                export.waiting = Some(unknown);
                Err(NotBegun::Unknown)
            }
            None => {
                let error = export.end.borrow().as_ref().and_then(|end| end.error.clone());
                Err(error.map_or(NotBegun::Taken, NotBegun::Ended))
            }
        }
    }

    /// The page of 0.2 chooses the key, and sends it with the download.
    pub fn begin_unprepared(&self, key: &str, order: Order) -> Result<Download, NotBegun> {
        let mut exports = self.lock();
        match exports.get_mut(key) {
            Some(export) => {
                if let Some((waiting, _)) = &mut export.waiting {
                    *waiting = Some(order);
                }
            }
            None => self.insert(&mut exports, key, Some(order)),
        }
        drop(exports);
        self.begin(key)
    }

    /// Waits until an export has ended. When its download does not begin in time, that ends it.
    pub async fn end(&self, key: &str) -> Exported {
        let (end, until) = {
            let mut exports = self.lock();
            // The page of 0.2 may ask before its download has begun.
            if !exports.contains_key(key) {
                self.insert(&mut exports, key, None);
            }
            let Some(export) = exports.get(key) else { return stopped() };
            (export.end.clone(), export.until)
        };
        tokio::select! {
            biased;
            exported = ended(end.clone()) => return exported,
            () = sleep_until(until) => {}
        }
        if let Some(export) = self.lock().get_mut(key) {
            export.give_up(&self.late());
        }
        ended(end).await
    }

    /// Ends the exports whose downloads have not begun.
    pub fn give_up(&self, reason: &str) {
        self.lock().values_mut().for_each(|export| export.give_up(reason));
    }

    fn late(&self) -> String {
        format!(
            "The download did not begin within {} seconds. Export the result again, and allow the \
             download if the browser asks.",
            self.begin_within.as_secs()
        )
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Export>> {
        self.exports.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Waits until the export has ended, also when it stopped without a word.
pub async fn ended(mut end: End) -> Exported {
    match end.wait_for(Option::is_some).await {
        Ok(exported) => exported.clone().unwrap_or_else(stopped),
        Err(_) => stopped(),
    }
}

fn stopped() -> Exported {
    Exported { rows: 0, error: Some("The export stopped.".into()) }
}
