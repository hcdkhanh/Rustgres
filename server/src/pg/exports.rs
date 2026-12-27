//! The exports of one tab by their keys, from the user's choices to the end of the download.

use super::export::Choices;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashSet, VecDeque},
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{sync::watch, time::Instant};

/// How long a download has to begin.
pub const BEGIN_WITHIN: Duration = Duration::from_secs(30);
/// How many ended exports of a tab can still be asked how they ended.
const ENDS: usize = 16;

/// What to write.
#[derive(Debug, Clone)]
pub struct Order {
    pub result_id: u64,
    /// The file name, without its extension.
    pub name: String,
    pub choices: Choices,
    /// Absent for everything.
    pub part: Option<Part>,
}

/// Some rows and columns of a result, counted from 0.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub first: u64,
    pub rows: u64,
    /// In the order of the file.
    pub columns: Vec<usize>,
}

impl Part {
    /// Whether a result with so many columns can have it. Its rows are not known until they are read.
    pub fn fits(&self, columns: usize) -> Result<(), &'static str> {
        if self.rows == 0 || self.columns.is_empty() {
            return Err("Choose at least one row and one column.");
        }
        // Postgres takes no larger number here.
        if self.first.checked_add(self.rows).is_none_or(|end| end > i32::MAX as u64) {
            return Err("The result has no such rows.");
        }
        if self.columns.iter().any(|column| *column >= columns) {
            return Err("The result has no such column.");
        }
        let mut once = HashSet::new();
        if !self.columns.iter().all(|column| once.insert(column)) {
            return Err("A column was chosen twice.");
        }
        Ok(())
    }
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
    /// What `Exports::stops` was when it began.
    pub stops: u64,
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
    key: String,
    /// Taken when the download begins.
    waiting: Option<(Order, Ending)>,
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

#[derive(Default)]
struct Kept {
    /// The newest last.
    exports: VecDeque<Export>,
    stops: u64,
}

impl Kept {
    fn get(&mut self, key: &str) -> Option<&mut Export> {
        self.exports.iter_mut().find(|export| export.key == key)
    }
}

pub struct Exports {
    kept: Mutex<Kept>,
    begin_within: Duration,
}

impl Exports {
    pub fn new(begin_within: Duration) -> Exports {
        Exports { kept: Mutex::default(), begin_within }
    }

    /// Keeps an order until its download begins, and returns its new key.
    pub fn add(&self, order: Order) -> Result<String, getrandom::Error> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes)?;
        let key = format!("e{:032x}", u128::from_be_bytes(bytes));
        let mut kept = self.lock();
        let ended = kept.exports.iter().filter(|export| !export.is_open()).count();
        let mut too_many = ended.saturating_sub(ENDS);
        kept.exports.retain(|export| {
            let forget = too_many > 0 && !export.is_open();
            too_many -= usize::from(forget);
            !forget
        });
        let (ending, end) = watch::channel(None);
        let until = Instant::now() + self.begin_within;
        let waiting = Some((order, ending));
        kept.exports.push_back(Export { key: key.clone(), waiting, until, end });
        Ok(key)
    }

    /// Takes the order, which only one download can have.
    pub fn begin(&self, key: &str) -> Result<Download, NotBegun> {
        let mut kept = self.lock();
        let stops = kept.stops;
        let export = kept.get(key).ok_or(NotBegun::Unknown)?;
        if Instant::now() >= export.until {
            export.give_up(&self.late());
        }
        match export.waiting.take() {
            Some((order, ending)) => Ok(Download { order, ending, stops }),
            None => {
                let error = export.end.borrow().as_ref().and_then(|end| end.error.clone());
                Err(error.map_or(NotBegun::Taken, NotBegun::Ended))
            }
        }
    }

    /// How an export ended, or nothing while it goes on. When its download did not begin in time,
    /// that ends it.
    pub fn end(&self, key: &str) -> Result<Option<Exported>, NotBegun> {
        let mut kept = self.lock();
        let export = kept.get(key).ok_or(NotBegun::Unknown)?;
        if Instant::now() >= export.until {
            export.give_up(&self.late());
        }
        // In this order, because it can end in between.
        let without_a_word = export.end.has_changed().is_err();
        let ended = export.end.borrow().clone();
        Ok(ended.or_else(|| without_a_word.then(stopped)))
    }

    /// Ends the exports whose downloads have not begun, and counts one more stop.
    pub fn give_up(&self, reason: &str) {
        let mut kept = self.lock();
        kept.stops += 1;
        kept.exports.iter_mut().for_each(|export| export.give_up(reason));
    }

    /// How often the user stopped the exports of the tab.
    pub fn stops(&self) -> u64 {
        self.lock().stops
    }

    fn late(&self) -> String {
        format!(
            "The download did not begin within {} seconds. Export the result again, and allow the \
             download if the browser asks.",
            self.begin_within.as_secs()
        )
    }

    fn lock(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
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
