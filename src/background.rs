//! Background indexing and search services, independent of the Win32 UI.

use crate::{indexer::FileEntry, mft, search::SearchIndex};
use crossbeam_channel::{unbounded, Receiver, Sender, TryRecvError};
use std::{
    io,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
};

/// Events emitted by indexing and search workers for the application shell.
pub enum BackgroundEvent {
    IndexingProgress(usize),
    IndexingBuilding(usize),
    IndexingError(String),
    IndexReady,
    SearchComplete {
        revision: u64,
        entries: Vec<FileEntry>,
    },
}

/// Owns worker threads and exposes a message-based interface to the UI.
pub struct BackgroundService {
    events: Receiver<BackgroundEvent>,
    event_sender: Sender<BackgroundEvent>,
    index: Arc<Mutex<Option<Arc<SearchIndex>>>>,
    active_search: Arc<Mutex<Option<Arc<AtomicBool>>>>,
}

impl BackgroundService {
    /// Starts NTFS enumeration and asynchronously publishes indexing events.
    pub fn start() -> io::Result<Self> {
        let (event_sender, events) = unbounded();
        let index = Arc::new(Mutex::new(None));
        let worker_index = Arc::clone(&index);
        let worker_sender = event_sender.clone();

        thread::Builder::new()
            .name("FastLight-Indexer".to_owned())
            .spawn(move || {
                let index = mft::enumerate_all_volumes(worker_sender.clone());
                *worker_index.lock().expect("background index") = Some(Arc::new(index));
                let _ = worker_sender.send(BackgroundEvent::IndexReady);
            })?;

        Ok(Self {
            events,
            event_sender,
            index,
            active_search: Arc::new(Mutex::new(None)),
        })
    }

    /// Starts a cancellable search and reports its results as a background event.
    pub fn search(&self, query: String, revision: u64) -> io::Result<()> {
        let index = self
            .index
            .lock()
            .expect("background index")
            .clone()
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "search index is not ready")
            })?;
        self.cancel_search();

        let cancelled = Arc::new(AtomicBool::new(false));
        *self.active_search.lock().expect("active background search") =
            Some(Arc::clone(&cancelled));
        let worker_cancelled = Arc::clone(&cancelled);
        let sender = self.event_sender.clone();
        let active_search = Arc::clone(&self.active_search);
        let worker_active_search = Arc::clone(&active_search);

        if let Err(error) = thread::Builder::new()
            .name("FastLight-Search".to_owned())
            .spawn(move || {
                let Some(mut entries) = index.results_cancellable(&query, 1000, &worker_cancelled)
                else {
                    return;
                };
                for entry in &mut entries {
                    if worker_cancelled.load(Ordering::Relaxed) {
                        return;
                    }
                    if !entry.is_directory {
                        entry.size = std::fs::metadata(&entry.path)
                            .ok()
                            .map(|metadata| metadata.len());
                    }
                }
                if !worker_cancelled.load(Ordering::Relaxed) {
                    let _ = sender.send(BackgroundEvent::SearchComplete { revision, entries });
                }
                let mut active = worker_active_search
                    .lock()
                    .expect("active background search");
                if active
                    .as_ref()
                    .is_some_and(|search| Arc::ptr_eq(search, &worker_cancelled))
                {
                    *active = None;
                }
            })
        {
            cancelled.store(true, Ordering::Relaxed);
            let mut active = active_search.lock().expect("active background search");
            if active
                .as_ref()
                .is_some_and(|search| Arc::ptr_eq(search, &cancelled))
            {
                *active = None;
            }
            return Err(error);
        }

        Ok(())
    }

    /// Cancels the current search without stopping indexing or the service.
    pub fn cancel_search(&self) {
        if let Some(search) = self
            .active_search
            .lock()
            .expect("active background search")
            .take()
        {
            search.store(true, Ordering::Relaxed);
        }
    }

    /// Returns the next event without blocking the UI message loop.
    pub fn try_recv(&self) -> Result<BackgroundEvent, TryRecvError> {
        self.events.try_recv()
    }
}
