//! Single-threaded background worker for desktop inbox queries and actions.
//!
//! Keeps Node CLI spawns and `inbox-state.jsonl` appends off the daemon event loop
//! while serializing all mutations so state files never race.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread;

use rocky_proto::cards::Card;
use rocky_proto::inbox::InboxSummary;
use rocky_proto::pipe::ServerMsg;

use crate::cards::storage::CardStore;

use super::risky::{RISKY_SCAN_LIMIT, RISKY_WINDOW_MS};
use super::{InboxActRequest, InboxBatchActRequest, InboxRouter};

enum Work {
    Query {
        id: u64,
        repo_key: Option<String>,
        include_snoozed: bool,
        known_roots: Vec<String>,
        now_ms: u64,
        reply: SyncSender<ServerMsg>,
    },
    Act {
        id: u64,
        req: InboxActRequest,
        known_roots: Vec<String>,
        now_ms: u64,
        reply: SyncSender<ServerMsg>,
    },
    BatchAct {
        id: u64,
        req: InboxBatchActRequest,
        known_roots: Vec<String>,
        now_ms: u64,
        reply: SyncSender<ServerMsg>,
    },
    RefreshRisky {
        now_ms: u64,
    },
    RefreshAll {
        known_roots: Vec<String>,
        now_ms: u64,
    },
}

/// Non-blocking handle owned by the daemon main loop.
pub struct InboxWorker {
    tx: Sender<Work>,
    updates: Receiver<InboxSummary>,
}

impl InboxWorker {
    /// Spawns the serialized inbox worker rooted at `rocky_home`.
    pub fn new(rocky_home: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel::<Work>();
        let (upd_tx, updates) = mpsc::channel::<InboxSummary>();

        let _ = thread::Builder::new()
            .name("rocky-inbox-worker".into())
            .spawn(move || {
                let mut router = InboxRouter::new(rocky_home.clone());
                let mut store = CardStore::new(rocky_home);
                while let Ok(work) = rx.recv() {
                    match work {
                        Work::Query {
                            id,
                            repo_key,
                            include_snoozed,
                            known_roots,
                            now_ms,
                            reply,
                        } => {
                            let cards = recent_cards(&mut store, now_ms);
                            let (msg, updated) = router.query(
                                id,
                                &cards,
                                &known_roots,
                                repo_key.as_deref(),
                                include_snoozed,
                                now_ms,
                            );
                            let _ = reply.send(msg);
                            if let Some(summary) = updated {
                                let _ = upd_tx.send(summary);
                            }
                        }
                        Work::Act {
                            id,
                            req,
                            known_roots,
                            now_ms,
                            reply,
                        } => {
                            let cards = recent_cards(&mut store, now_ms);
                            let (msg, updated) = router.act(id, req, &cards, &known_roots, now_ms);
                            let _ = reply.send(msg);
                            if let Some(summary) = updated {
                                let _ = upd_tx.send(summary);
                            }
                        }
                        Work::BatchAct {
                            id,
                            req,
                            known_roots,
                            now_ms,
                            reply,
                        } => {
                            let cards = recent_cards(&mut store, now_ms);
                            let (msg, updated) =
                                router.batch_act(id, req, &cards, &known_roots, now_ms);
                            let _ = reply.send(msg);
                            if let Some(summary) = updated {
                                let _ = upd_tx.send(summary);
                            }
                        }
                        Work::RefreshRisky { now_ms } => {
                            let cards = recent_cards(&mut store, now_ms);
                            if let Some(summary) = router.refresh_risky_summary(&cards, now_ms) {
                                let _ = upd_tx.send(summary);
                            }
                        }
                        Work::RefreshAll {
                            known_roots,
                            now_ms,
                        } => {
                            let cards = recent_cards(&mut store, now_ms);
                            if let Some(summary) = router.refresh_all(&cards, &known_roots, now_ms)
                            {
                                let _ = upd_tx.send(summary);
                            }
                        }
                    }
                }
            });

        Self { tx, updates }
    }

    pub fn query(
        &self,
        id: u64,
        repo_key: Option<String>,
        include_snoozed: bool,
        known_roots: Vec<String>,
        now_ms: u64,
        reply: SyncSender<ServerMsg>,
    ) {
        let _ = self.tx.send(Work::Query {
            id,
            repo_key,
            include_snoozed,
            known_roots,
            now_ms,
            reply,
        });
    }

    pub fn act(
        &self,
        id: u64,
        req: InboxActRequest,
        known_roots: Vec<String>,
        now_ms: u64,
        reply: SyncSender<ServerMsg>,
    ) {
        let _ = self.tx.send(Work::Act {
            id,
            req,
            known_roots,
            now_ms,
            reply,
        });
    }

    pub fn batch_act(
        &self,
        id: u64,
        req: InboxBatchActRequest,
        known_roots: Vec<String>,
        now_ms: u64,
        reply: SyncSender<ServerMsg>,
    ) {
        let _ = self.tx.send(Work::BatchAct {
            id,
            req,
            known_roots,
            now_ms,
            reply,
        });
    }

    pub fn refresh_risky(&self, now_ms: u64) {
        let _ = self.tx.send(Work::RefreshRisky { now_ms });
    }

    pub fn refresh_all(&self, known_roots: Vec<String>, now_ms: u64) {
        let _ = self.tx.send(Work::RefreshAll {
            known_roots,
            now_ms,
        });
    }

    /// Drains any pending summary updates produced by the worker.
    pub fn drain_updates(&self) -> Vec<InboxSummary> {
        let mut out = Vec::new();
        while let Ok(summary) = self.updates.try_recv() {
            out.push(summary);
        }
        out
    }
}

fn recent_cards(store: &mut CardStore, now_ms: u64) -> Vec<Card> {
    store.recent_since(now_ms.saturating_sub(RISKY_WINDOW_MS), RISKY_SCAN_LIMIT)
}
