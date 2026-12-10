//! Single-worker read-only query executor for `cards`, `card_detail`, and `block_diff`.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::thread;

use rocky_proto::pipe::{DiffLine, DiffSyntaxNote, ServerMsg};
use rocky_proto::translate::QuoteLang;

use crate::cards::attempts::RelatedAttemptsLoop;
use crate::cards::detail::{
    CardsQuote, build_block_diff_page_reply, build_block_diff_pages, build_block_diff_pages_with,
    build_card_detail, build_card_detail_unowned, build_card_detail_with,
    build_cards_reply_with_quotes, is_card_root_owned, missing_diff,
};
use crate::cards::storage::CardStore;
use crate::cards::store::ObjectRead;
use crate::cards::{BoundedWorkers, CARD_WORKER_THREAD_PREFIX, WORKER_DROP_TIMEOUT};
use crate::syntax_pack::PackCoverage;

/// Custom object reader injected by tests into [`CardQueryLoop::new_with_object_reader`].
pub type QueryObjectReader = Arc<dyn Fn(&str) -> ObjectRead + Send + Sync>;

enum QueryKind {
    Cards {
        id: u64,
        query: Option<String>,
        before: Option<String>,
        limit: u32,
    },
    CardDetail {
        id: u64,
        card_id: String,
        owned_roots: BTreeSet<String>,
    },
    BlockDiff {
        id: u64,
        card_id: String,
        seq: u32,
        page: u32,
        owned_roots: BTreeSet<String>,
        syntax_notes: bool,
        coverage: PackCoverage,
    },
}

impl QueryKind {
    fn id(&self) -> u64 {
        match self {
            QueryKind::Cards { id, .. }
            | QueryKind::CardDetail { id, .. }
            | QueryKind::BlockDiff { id, .. } => *id,
        }
    }
}

struct QueryJob {
    token: u64,
    kind: QueryKind,
}

struct QueryDone {
    token: u64,
    reply: ServerMsg,
    cards_quotes: Vec<CardsQuote>,
}

struct PendingReply {
    translate_to: Option<QuoteLang>,
    reply: SyncSender<ServerMsg>,
}

/// Asynchronous query supervisor that runs card reads, detail snippet assembly,
/// block diffs, and frame sizing on one dedicated worker thread.
pub struct CardQueryLoop {
    home: PathBuf,
    related: RelatedAttemptsLoop,
    worker_index: usize,
    object_reader: Option<QueryObjectReader>,
    next_token: u64,
    replies: HashMap<u64, PendingReply>,
    job_tx: Option<mpsc::Sender<QueryJob>>,
    job_rx: Option<mpsc::Receiver<QueryJob>>,
    res_tx: Option<mpsc::Sender<QueryDone>>,
    res_rx: mpsc::Receiver<QueryDone>,
    workers: BoundedWorkers,
    panics: Arc<AtomicU64>,
}

impl CardQueryLoop {
    /// Creates a query loop rooted at `home` (`~/.rocky`) using `rocky-card-worker-<worker_index>`.
    /// The worker spawns lazily on first request.
    pub fn new(home: PathBuf, worker_index: usize) -> Self {
        Self::with_optional_reader(home, worker_index, None)
    }

    /// Creates a query loop with a custom object reader for tests.
    #[doc(hidden)]
    pub fn new_with_object_reader(
        home: PathBuf,
        worker_index: usize,
        reader: QueryObjectReader,
    ) -> Self {
        Self::with_optional_reader(home, worker_index, Some(reader))
    }

    fn with_optional_reader(
        home: PathBuf,
        worker_index: usize,
        object_reader: Option<QueryObjectReader>,
    ) -> Self {
        let (job_tx, job_rx) = mpsc::channel();
        let (res_tx, res_rx) = mpsc::channel();
        Self {
            related: RelatedAttemptsLoop::for_home(home.clone()),
            home,
            worker_index,
            object_reader,
            next_token: 0,
            replies: HashMap::new(),
            job_tx: Some(job_tx),
            job_rx: Some(job_rx),
            res_tx: Some(res_tx),
            res_rx,
            workers: BoundedWorkers::new(),
            panics: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Replaces the earlier-attempts runner, for tests.
    #[doc(hidden)]
    pub fn set_attempts_runner(&mut self, runner: crate::cards::attempts::AttemptsRunner) {
        self.related.set_runner(runner);
    }

    /// Earlier-attempts messages ready to broadcast.
    pub fn take_related(&mut self) -> Vec<ServerMsg> {
        self.related.service()
    }

    /// Returns the number of currently uncollected query worker panics.
    pub fn worker_panics(&self) -> u64 {
        self.panics.load(Ordering::Relaxed)
    }

    /// Atomically takes and resets the accumulated query worker panic count.
    pub fn take_worker_panics(&mut self) -> u64 {
        self.panics.swap(0, Ordering::Relaxed)
    }

    /// Queues a `cards` page request to run on the query worker.
    pub fn cards(
        &mut self,
        id: u64,
        query: Option<String>,
        before: Option<String>,
        limit: u32,
        translate_to: Option<QuoteLang>,
        reply: SyncSender<ServerMsg>,
    ) {
        self.submit(
            QueryKind::Cards {
                id,
                query,
                before,
                limit,
            },
            translate_to,
            reply,
        );
    }

    /// Queues a `card_detail` request to run on the query worker.
    pub fn card_detail(
        &mut self,
        id: u64,
        card_id: String,
        owned_roots: BTreeSet<String>,
        translate_to: Option<QuoteLang>,
        reply: SyncSender<ServerMsg>,
    ) {
        self.submit(
            QueryKind::CardDetail {
                id,
                card_id,
                owned_roots,
            },
            translate_to,
            reply,
        );
    }

    /// Queues a `block_diff` page request to run on the query worker.
    #[allow(clippy::too_many_arguments)]
    pub fn block_diff(
        &mut self,
        id: u64,
        card_id: String,
        seq: u32,
        page: u32,
        owned_roots: BTreeSet<String>,
        syntax_notes: bool,
        coverage: PackCoverage,
        reply: SyncSender<ServerMsg>,
    ) {
        self.submit(
            QueryKind::BlockDiff {
                id,
                card_id,
                seq,
                page,
                owned_roots,
                syntax_notes,
                coverage,
            },
            None,
            reply,
        );
    }

    /// Forwards every completed query reply back through its waiting client channel,
    /// running `attach` on `Cards` and `CardDetail` replies whose request asked for translation.
    pub fn service_with(
        &mut self,
        attach: &mut dyn FnMut(&mut ServerMsg, QuoteLang, &[CardsQuote]),
    ) {
        while let Ok(done) = self.res_rx.try_recv() {
            if let Some(pending) = self.replies.remove(&done.token) {
                let mut msg = done.reply;
                if let Some(to) = pending.translate_to
                    && matches!(msg, ServerMsg::Cards { .. } | ServerMsg::CardDetail { .. })
                {
                    attach(&mut msg, to, &done.cards_quotes);
                }
                let related_key = match &msg {
                    ServerMsg::CardDetail { card, .. } => Some((card.card_id.clone(), card.rev)),
                    _ => None,
                };
                if pending.reply.send(msg).is_ok()
                    && let Some((card_id, rev)) = related_key
                {
                    self.related.request(&card_id, rev);
                }
            }
        }
    }

    /// Forwards every completed query reply back through its waiting client channel.
    pub fn service(&mut self) {
        self.service_with(&mut |_, _, _| {});
    }

    fn ensure_started(&mut self) {
        let (Some(job_rx), Some(res_tx)) = (self.job_rx.take(), self.res_tx.take()) else {
            return;
        };
        let home = self.home.clone();
        let reader = self.object_reader.clone();
        let panics = Arc::clone(&self.panics);
        let exit_guard = self.workers.prepare_spawn();
        let finished = exit_guard.finished_flag();
        let name = format!("{CARD_WORKER_THREAD_PREFIX}{}", self.worker_index);
        let handle = thread::Builder::new()
            .name(name)
            .spawn(move || {
                let _exit_guard = exit_guard;
                query_worker_loop(home, job_rx, res_tx, panics, reader);
            })
            .expect("spawn card query worker thread");
        self.workers.push(handle, finished);
    }

    fn submit(
        &mut self,
        kind: QueryKind,
        translate_to: Option<QuoteLang>,
        reply: SyncSender<ServerMsg>,
    ) {
        self.ensure_started();
        self.next_token = self.next_token.wrapping_add(1);
        let token = self.next_token;
        let id = kind.id();
        self.replies.insert(
            token,
            PendingReply {
                translate_to,
                reply,
            },
        );
        let send_failed = self
            .job_tx
            .as_ref()
            .is_none_or(|tx| tx.send(QueryJob { token, kind }).is_err());
        if send_failed && let Some(pending) = self.replies.remove(&token) {
            let _ = pending.reply.send(ServerMsg::Ack {
                id,
                ok: false,
                error: Some("query worker unavailable".to_string()),
                cleanup_errors: 0,
                notes: Vec::new(),
            });
        }
    }
}

impl Drop for CardQueryLoop {
    fn drop(&mut self) {
        self.job_tx.take();
        self.res_tx.take();
        self.workers.join_bounded(WORKER_DROP_TIMEOUT);
    }
}

const BLOCK_DIFF_CACHE_MAX_ENTRIES: usize = 8;
const BLOCK_DIFF_CACHE_MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BlockDiffCacheKey {
    card_id: String,
    rev: u32,
    seq: u32,
    syntax_notes: bool,
    coverage: PackCoverage,
}

struct BlockDiffCacheEntry {
    key: BlockDiffCacheKey,
    pages: Vec<Vec<DiffLine>>,
    approx_bytes: usize,
}

struct BlockDiffCache {
    entries: VecDeque<BlockDiffCacheEntry>,
    total_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

impl Default for BlockDiffCache {
    fn default() -> Self {
        Self::new(BLOCK_DIFF_CACHE_MAX_ENTRIES, BLOCK_DIFF_CACHE_MAX_BYTES)
    }
}

impl BlockDiffCache {
    fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            total_bytes: 0,
            max_entries,
            max_bytes,
        }
    }

    fn get(&mut self, key: &BlockDiffCacheKey) -> Option<&[Vec<DiffLine>]> {
        let pos = self.entries.iter().position(|entry| entry.key == *key)?;
        if pos > 0
            && let Some(entry) = self.entries.remove(pos)
        {
            self.entries.push_front(entry);
        }
        self.entries.front().map(|entry| entry.pages.as_slice())
    }

    fn insert(&mut self, key: BlockDiffCacheKey, pages: Vec<Vec<DiffLine>>) {
        let approx_bytes = estimate_pages_bytes(&pages);
        if self.max_entries == 0 || approx_bytes > self.max_bytes {
            return;
        }
        if let Some(pos) = self.entries.iter().position(|entry| entry.key == key)
            && let Some(existing) = self.entries.remove(pos)
        {
            self.total_bytes = self.total_bytes.saturating_sub(existing.approx_bytes);
        }
        while self.entries.len() >= self.max_entries
            || self.total_bytes.saturating_add(approx_bytes) > self.max_bytes
        {
            let Some(evicted) = self.entries.pop_back() else {
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(evicted.approx_bytes);
        }
        self.total_bytes = self.total_bytes.saturating_add(approx_bytes);
        self.entries.push_front(BlockDiffCacheEntry {
            key,
            pages,
            approx_bytes,
        });
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }
}

fn estimate_pages_bytes(pages: &[Vec<DiffLine>]) -> usize {
    let mut total = std::mem::size_of_val(pages);
    for page in pages {
        total = total.saturating_add(page.capacity() * std::mem::size_of::<DiffLine>());
        for line in page {
            total = total.saturating_add(line.text.capacity());
            total = total.saturating_add(
                line.syntax_notes.capacity() * std::mem::size_of::<DiffSyntaxNote>(),
            );
        }
    }
    total
}

fn query_worker_loop(
    home: PathBuf,
    job_rx: mpsc::Receiver<QueryJob>,
    res_tx: mpsc::Sender<QueryDone>,
    panics: Arc<AtomicU64>,
    object_reader: Option<QueryObjectReader>,
) {
    // Dedicated read-only CardStore instance with its own cache; never calls append.
    let mut store = CardStore::new(home.clone());
    let mut diff_cache = BlockDiffCache::default();
    while let Ok(job) = job_rx.recv() {
        let token = job.token;
        let kind = job.kind;
        let req_id = kind.id();
        let (reply, cards_quotes) = match panic::catch_unwind(AssertUnwindSafe(|| {
            run_query(
                &mut store,
                &mut diff_cache,
                &home,
                kind,
                object_reader.as_deref(),
            )
        })) {
            Ok(res) => res,
            Err(_) => {
                // Reset the read caches on unwind so partially updated state is never reused.
                store = CardStore::new(home.clone());
                diff_cache.clear();
                panics.fetch_add(1, Ordering::Relaxed);
                (
                    ServerMsg::Ack {
                        id: req_id,
                        ok: false,
                        error: Some("internal".to_string()),
                        cleanup_errors: 0,
                        notes: Vec::new(),
                    },
                    Vec::new(),
                )
            }
        };
        if res_tx
            .send(QueryDone {
                token,
                reply,
                cards_quotes,
            })
            .is_err()
        {
            break;
        }
    }
}

fn run_query(
    store: &mut CardStore,
    diff_cache: &mut BlockDiffCache,
    home: &Path,
    kind: QueryKind,
    object_reader: Option<&(dyn Fn(&str) -> ObjectRead + Send + Sync)>,
) -> (ServerMsg, Vec<CardsQuote>) {
    match kind {
        QueryKind::Cards {
            id,
            query,
            before,
            limit,
        } => {
            let (items, next) = store.page(query.as_deref(), before.as_deref(), limit as usize);
            build_cards_reply_with_quotes(id, items, next)
        }
        QueryKind::CardDetail {
            id,
            card_id,
            owned_roots,
        } => {
            let reply = match store.get(&card_id) {
                Some(card) => {
                    if is_card_root_owned(&card, &owned_roots) {
                        match object_reader {
                            Some(read_obj) => {
                                build_card_detail_with(id, &card, |sha| read_obj(sha))
                            }
                            None => build_card_detail(id, &card, home),
                        }
                    } else if card.root.trim().is_empty() && card.blocks.iter().all(|b| !b.recorded)
                    {
                        build_card_detail_with(id, &card, |_| ObjectRead::Missing)
                    } else {
                        build_card_detail_unowned(id, &card)
                    }
                }
                None => not_found_ack(id),
            };
            (reply, Vec::new())
        }
        QueryKind::BlockDiff {
            id,
            card_id,
            seq,
            page,
            owned_roots,
            syntax_notes,
            coverage,
        } => {
            let reply = match store.get(&card_id) {
                Some(card) => {
                    if !card.blocks.iter().any(|b| b.seq == seq) {
                        not_found_ack(id)
                    } else if !is_card_root_owned(&card, &owned_roots) {
                        missing_diff(id)
                    } else {
                        let key = BlockDiffCacheKey {
                            card_id: card.card_id.clone(),
                            rev: card.rev,
                            seq,
                            syntax_notes,
                            coverage,
                        };
                        if let Some(pages_vec) = diff_cache.get(&key) {
                            build_block_diff_page_reply(id, pages_vec, page)
                        } else {
                            let pages_opt = match object_reader {
                                Some(read_obj) => build_block_diff_pages_with(
                                    &card,
                                    seq,
                                    syntax_notes,
                                    coverage,
                                    |sha| read_obj(sha),
                                ),
                                None => {
                                    build_block_diff_pages(&card, seq, home, syntax_notes, coverage)
                                }
                            };
                            match pages_opt {
                                Some(pages_vec) => {
                                    let reply = build_block_diff_page_reply(id, &pages_vec, page);
                                    diff_cache.insert(key, pages_vec);
                                    reply
                                }
                                None => missing_diff(id),
                            }
                        }
                    }
                }
                None => not_found_ack(id),
            };
            (reply, Vec::new())
        }
    }
}

fn not_found_ack(id: u64) -> ServerMsg {
    ServerMsg::Ack {
        id,
        ok: false,
        error: Some("not_found".to_string()),
        cleanup_errors: 0,
        notes: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, Instant};

    use rocky_proto::cards::{
        Block, BlockSymbol, BlockVia, CARD_VERSION, Card, CardStatus, Coverage, CoverageReason,
        CoverageState, Importance, SymbolKind,
    };
    use rocky_proto::paths::{canonical_path, listening_store_dir, repo_id};

    use super::*;

    const ATTEMPTS_REPLY: &[u8] = br#"{"v":1,"entries":[{"attempts":[{"ts":86400000,"outcome":"passed","changes":{"state":"unknown"}}]}]}"#;

    fn wait_reply(rx: &mpsc::Receiver<ServerMsg>, queries: &mut CardQueryLoop) -> ServerMsg {
        for _ in 0..200 {
            queries.service();
            if let Ok(msg) = rx.try_recv() {
                return msg;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for query reply");
    }

    fn wait_related(queries: &mut CardQueryLoop) -> Vec<ServerMsg> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let messages = queries.take_related();
            if !messages.is_empty() {
                return messages;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for related attempts"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn seed_query_card(home: &Path, card_id: &str, rev: u32) -> Card {
        let repo = home.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let canon = canonical_path(&repo.to_string_lossy(), cfg!(windows));
        let rid = repo_id(&canon, cfg!(windows));
        let objects = listening_store_dir(home, &rid).join("objects");
        fs::create_dir_all(&objects).unwrap();

        let sha_a = "1".repeat(64);
        let sha_b = "2".repeat(64);
        fs::write(objects.join(&sha_a), "fn demo() {\n    1\n}\n").unwrap();
        fs::write(objects.join(&sha_b), "fn demo() {\n    2\n}\n").unwrap();

        let card = Card {
            v: CARD_VERSION,
            card_id: card_id.to_string(),
            rev,
            repo_id: rid,
            root: canon,
            main_root: None,
            branch: Some("main".to_string()),
            session_id: "s1".to_string(),
            agent_id: String::new(),
            agent_type: "claude".to_string(),
            parent_card_id: None,
            started_ms: 1_000,
            ended_ms: Some(2_000),
            status: CardStatus::Done,
            prompt: "demo".to_string(),
            prompt_truncated: false,
            importance: Importance::Medium,
            blocks: vec![Block {
                seq: 1,
                path: "src/lib.rs".to_string(),
                symbol: Some(BlockSymbol {
                    kind: SymbolKind::Function,
                    name: "demo".to_string(),
                    container: None,
                    exported: true,
                    nth: 0,
                }),
                labels: Vec::new(),
                importance: Importance::Medium,
                via: BlockVia::Edit,
                tool_use_ids: vec!["tu-1".to_string()],
                bash: None,
                before: Some(sha_a),
                after: Some(sha_b),
                recorded: true,
                line: Some(1),
                added: Some(1),
                removed: Some(1),
                quote: None,
            }],
            more_count: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            reads: Vec::new(),
            reads_more: 0,
            sequence: None,
            cwd: None,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
        };

        let mut writer = CardStore::new(home.to_path_buf());
        writer.append(&card).unwrap();
        card
    }

    #[test]
    fn query_worker_serves_cards_detail_and_diff_from_read_only_store() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let card = seed_query_card(&home, "card-q-1", 1);
        let mut queries = CardQueryLoop::new(home, 1);
        let owned = BTreeSet::from([card.root.clone()]);

        let (tx, rx) = mpsc::sync_channel(1);
        queries.cards(1, None, None, 20, None, tx);
        let ServerMsg::Cards { id: 1, items, .. } = wait_reply(&rx, &mut queries) else {
            panic!("expected ServerMsg::Cards");
        };
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].card_id, "card-q-1");

        let (tx, rx) = mpsc::sync_channel(1);
        queries.card_detail(2, "card-q-1".to_string(), owned.clone(), None, tx);
        let ServerMsg::CardDetail {
            id: 2, snippets, ..
        } = wait_reply(&rx, &mut queries)
        else {
            panic!("expected ServerMsg::CardDetail");
        };
        assert_eq!(snippets.len(), 1);

        let (tx, rx) = mpsc::sync_channel(1);
        queries.block_diff(
            3,
            "card-q-1".to_string(),
            1,
            0,
            owned.clone(),
            true,
            PackCoverage::all(),
            tx,
        );
        let ServerMsg::BlockDiff {
            id: 3,
            missing: false,
            lines,
            ..
        } = wait_reply(&rx, &mut queries)
        else {
            panic!("expected ServerMsg::BlockDiff");
        };
        assert!(!lines.is_empty());

        let (tx, rx) = mpsc::sync_channel(1);
        queries.card_detail(4, "missing-card".to_string(), owned.clone(), None, tx);
        assert_eq!(
            wait_reply(&rx, &mut queries),
            ServerMsg::Ack {
                id: 4,
                ok: false,
                error: Some("not_found".to_string()),
                cleanup_errors: 0,
                notes: Vec::new(),
            }
        );

        let (tx, rx) = mpsc::sync_channel(1);
        queries.block_diff(
            5,
            "missing-card".to_string(),
            1,
            0,
            owned,
            true,
            PackCoverage::all(),
            tx,
        );
        assert_eq!(
            wait_reply(&rx, &mut queries),
            ServerMsg::Ack {
                id: 5,
                ok: false,
                error: Some("not_found".to_string()),
                cleanup_errors: 0,
                notes: Vec::new(),
            }
        );
    }

    #[test]
    fn card_detail_reply_goes_out_before_related_attempts_and_triggers_one_request() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let card = seed_query_card(&home, "c1", 2);
        let owned = BTreeSet::from([card.root]);
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let gate_rx = std::sync::Mutex::new(gate_rx);
        let mut queries = CardQueryLoop::new(home, 1);
        queries.set_attempts_runner(Arc::new(move |_id: &str| {
            gate_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .ok()?;
            Some(ATTEMPTS_REPLY.to_vec())
        }));
        let (reply_tx, reply_rx) = mpsc::sync_channel(4);
        queries.card_detail(1, "c1".into(), owned, None, reply_tx);

        let detail = wait_reply(&reply_rx, &mut queries);
        assert!(matches!(detail, ServerMsg::CardDetail { id: 1, .. }));
        assert!(queries.take_related().is_empty());
        gate_tx.send(()).unwrap();

        assert!(matches!(
            wait_related(&mut queries).as_slice(),
            [ServerMsg::RelatedAttempts { card_id, rev: 2, .. }] if card_id == "c1"
        ));
    }

    #[test]
    fn dropped_card_detail_receiver_does_not_broadcast_cached_attempts() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let card = seed_query_card(&home, "c1", 2);
        let owned = BTreeSet::from([card.root]);
        let mut queries = CardQueryLoop::new(home, 1);
        queries.set_attempts_runner(Arc::new(|_| Some(ATTEMPTS_REPLY.to_vec())));

        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        queries.card_detail(1, "c1".into(), owned.clone(), None, reply_tx);
        assert!(matches!(
            wait_reply(&reply_rx, &mut queries),
            ServerMsg::CardDetail { id: 1, .. }
        ));
        assert_eq!(wait_related(&mut queries).len(), 1);

        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        drop(reply_rx);
        queries.card_detail(2, "c1".into(), owned, None, reply_tx);

        // The later query's reply confirms the worker and service loop processed the dropped reply.
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        queries.cards(3, None, None, 20, None, reply_tx);
        assert!(matches!(
            wait_reply(&reply_rx, &mut queries),
            ServerMsg::Cards { id: 3, .. }
        ));
        assert!(queries.take_related().is_empty());
    }

    #[test]
    fn cards_query_worker_uses_card_worker_name_and_contains_panic() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let canon = canonical_path(&repo.to_string_lossy(), cfg!(windows));
        let rid = repo_id(&canon, cfg!(windows));

        let make_card = |card_id: &str, sha_a: &str, sha_b: &str| Card {
            v: CARD_VERSION,
            card_id: card_id.to_string(),
            rev: 1,
            repo_id: rid.clone(),
            root: canon.clone(),
            main_root: None,
            branch: Some("main".to_string()),
            session_id: "s-panic".to_string(),
            agent_id: String::new(),
            agent_type: "claude".to_string(),
            parent_card_id: None,
            started_ms: 1_000,
            ended_ms: Some(2_000),
            status: CardStatus::Done,
            prompt: "demo".to_string(),
            prompt_truncated: false,
            importance: Importance::Medium,
            blocks: vec![Block {
                seq: 1,
                path: "src/lib.rs".to_string(),
                symbol: Some(BlockSymbol {
                    kind: SymbolKind::Function,
                    name: "demo".to_string(),
                    container: None,
                    exported: true,
                    nth: 0,
                }),
                labels: Vec::new(),
                importance: Importance::Medium,
                via: BlockVia::Edit,
                tool_use_ids: vec!["tu-1".to_string()],
                bash: None,
                before: Some(sha_a.to_string()),
                after: Some(sha_b.to_string()),
                recorded: true,
                line: Some(1),
                added: Some(1),
                removed: Some(1),
                quote: None,
            }],
            more_count: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            reads: Vec::new(),
            reads_more: 0,
            sequence: None,
            cwd: None,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
        };

        let mut writer = CardStore::new(home.clone());
        writer
            .append(&make_card("card-panic", &"a".repeat(64), &"b".repeat(64)))
            .unwrap();
        writer
            .append(&make_card("card-ok", &"1".repeat(64), &"2".repeat(64)))
            .unwrap();

        let thread_name = Arc::new(std::sync::Mutex::new(None::<String>));
        let thread_name_ref = Arc::clone(&thread_name);
        let mut queries = CardQueryLoop::new_with_object_reader(
            home,
            3,
            Arc::new(move |sha: &str| {
                *thread_name_ref.lock().unwrap() = std::thread::current().name().map(str::to_owned);
                if sha.starts_with('a') {
                    panic!("simulated query worker panic");
                }
                if sha.starts_with('1') {
                    ObjectRead::Text("fn demo() {\n    1\n}\n".to_string())
                } else {
                    ObjectRead::Text("fn demo() {\n    2\n}\n".to_string())
                }
            }),
        );

        let mut owned = BTreeSet::new();
        owned.insert(canon);

        let (tx1, rx1) = mpsc::sync_channel(1);
        let (tx2, rx2) = mpsc::sync_channel(1);
        queries.card_detail(1, "card-panic".to_string(), owned.clone(), None, tx1);
        queries.card_detail(2, "card-ok".to_string(), owned.clone(), None, tx2);

        assert_eq!(
            wait_reply(&rx1, &mut queries),
            ServerMsg::Ack {
                id: 1,
                ok: false,
                error: Some("internal".to_string()),
                cleanup_errors: 0,
                notes: Vec::new(),
            }
        );
        assert_eq!(queries.worker_panics(), 1);
        let ServerMsg::CardDetail { id: 2, card, .. } = wait_reply(&rx2, &mut queries) else {
            panic!("expected queued CardDetail reply after panic");
        };
        assert_eq!(card.card_id, "card-ok");

        let (tx3, rx3) = mpsc::sync_channel(1);
        queries.block_diff(
            3,
            "card-panic".to_string(),
            1,
            0,
            owned,
            true,
            PackCoverage::all(),
            tx3,
        );
        assert_eq!(
            wait_reply(&rx3, &mut queries),
            ServerMsg::Ack {
                id: 3,
                ok: false,
                error: Some("internal".to_string()),
                cleanup_errors: 0,
                notes: Vec::new(),
            }
        );
        assert_eq!(queries.take_worker_panics(), 2);
        assert_eq!(queries.worker_panics(), 0);

        let (tx4, rx4) = mpsc::sync_channel(1);
        queries.cards(4, None, None, 20, None, tx4);
        let ServerMsg::Cards { id: 4, items, .. } = wait_reply(&rx4, &mut queries) else {
            panic!("expected ServerMsg::Cards reply after panics");
        };
        assert_eq!(items.len(), 2);

        let observed = thread_name.lock().unwrap().clone();
        assert_eq!(observed.as_deref(), Some("rocky-card-worker-3"));
        assert!(
            crate::log::is_card_worker_thread_name(observed.as_deref()),
            "unexpected query worker thread name: {observed:?}"
        );
    }

    #[test]
    fn unowned_root_suppresses_detail_code_with_capture_off_and_returns_missing_diff() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let repo = tmp.path().join("revoked-repo");
        fs::create_dir_all(&repo).unwrap();
        let canon = canonical_path(&repo.to_string_lossy(), cfg!(windows));
        let rid = repo_id(&canon, cfg!(windows));
        let objects = listening_store_dir(&home, &rid).join("objects");
        fs::create_dir_all(&objects).unwrap();

        let sha_a = "a".repeat(64);
        let sha_b = "b".repeat(64);
        fs::write(objects.join(&sha_a), "fn secret() {}\n").unwrap();
        fs::write(objects.join(&sha_b), "fn secret() { 1 }\n").unwrap();

        let card = Card {
            v: CARD_VERSION,
            card_id: "card-revoked".to_string(),
            rev: 1,
            repo_id: rid,
            root: canon,
            main_root: None,
            branch: Some("main".to_string()),
            session_id: "s-rev".to_string(),
            agent_id: String::new(),
            agent_type: "claude".to_string(),
            parent_card_id: None,
            started_ms: 1_000,
            ended_ms: Some(2_000),
            status: CardStatus::Done,
            prompt: "demo".to_string(),
            prompt_truncated: false,
            importance: Importance::Medium,
            blocks: vec![Block {
                seq: 1,
                path: "src/secret.rs".to_string(),
                symbol: None,
                labels: Vec::new(),
                importance: Importance::Medium,
                via: BlockVia::Edit,
                tool_use_ids: vec!["tu-1".to_string()],
                bash: None,
                before: Some(sha_a),
                after: Some(sha_b),
                recorded: true,
                line: Some(1),
                added: Some(1),
                removed: Some(0),
                quote: None,
            }],
            more_count: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            reads: Vec::new(),
            reads_more: 0,
            sequence: None,
            cwd: None,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
        };
        let mut writer = CardStore::new(home.clone());
        writer.append(&card).unwrap();

        let read_calls = Arc::new(AtomicU64::new(0));
        let read_calls_ref = Arc::clone(&read_calls);
        let mut queries = CardQueryLoop::new_with_object_reader(
            home,
            1,
            Arc::new(move |_| {
                read_calls_ref.fetch_add(1, Ordering::Relaxed);
                ObjectRead::Text("fn leaked() {}\n".to_string())
            }),
        );

        let empty_owned = BTreeSet::new();
        let (tx1, rx1) = mpsc::sync_channel(1);
        queries.card_detail(
            10,
            "card-revoked".to_string(),
            empty_owned.clone(),
            None,
            tx1,
        );
        let ServerMsg::CardDetail {
            id: 10,
            card: detail_card,
            snippets,
            ..
        } = wait_reply(&rx1, &mut queries)
        else {
            panic!("expected CardDetail without snippets for unowned root");
        };
        assert_eq!(detail_card.blocks.len(), 1);
        assert!(snippets.is_empty());
        assert_eq!(detail_card.coverage.state, CoverageState::Partial);
        assert!(
            detail_card
                .coverage
                .reasons
                .contains(&CoverageReason::CaptureOff)
        );
        assert_eq!(read_calls.load(Ordering::Relaxed), 0);

        let (tx2, rx2) = mpsc::sync_channel(1);
        queries.block_diff(
            11,
            "card-revoked".to_string(),
            1,
            0,
            empty_owned,
            true,
            PackCoverage::all(),
            tx2,
        );
        assert_eq!(
            wait_reply(&rx2, &mut queries),
            ServerMsg::BlockDiff {
                id: 11,
                lines: Vec::new(),
                page: 0,
                pages: 0,
                missing: true,
            }
        );
        assert_eq!(read_calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn card_query_loop_drop_returns_within_deadline_when_worker_stalls() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let canon = canonical_path(&repo.to_string_lossy(), cfg!(windows));
        let rid = repo_id(&canon, cfg!(windows));

        let card = Card {
            v: CARD_VERSION,
            card_id: "card-q-drop".to_string(),
            rev: 1,
            repo_id: rid,
            root: canon.clone(),
            main_root: None,
            branch: Some("main".to_string()),
            session_id: "s-drop".to_string(),
            agent_id: String::new(),
            agent_type: "claude".to_string(),
            parent_card_id: None,
            started_ms: 1_000,
            ended_ms: Some(2_000),
            status: CardStatus::Done,
            prompt: "demo".to_string(),
            prompt_truncated: false,
            importance: Importance::Medium,
            blocks: vec![Block {
                seq: 1,
                path: "src/lib.rs".to_string(),
                symbol: None,
                labels: Vec::new(),
                importance: Importance::Medium,
                via: BlockVia::Edit,
                tool_use_ids: vec!["tu-1".to_string()],
                bash: None,
                before: Some("a".repeat(64)),
                after: Some("b".repeat(64)),
                recorded: true,
                line: Some(1),
                added: Some(1),
                removed: Some(0),
                quote: None,
            }],
            more_count: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            reads: Vec::new(),
            reads_more: 0,
            sequence: None,
            cwd: None,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
        };
        let mut writer = CardStore::new(home.clone());
        writer.append(&card).unwrap();

        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::sync_channel::<()>(1);
        let entered_tx = std::sync::Mutex::new(entered_tx);
        let release_rx = std::sync::Mutex::new(release_rx);
        let once = std::sync::atomic::AtomicBool::new(false);

        let mut queries = CardQueryLoop::new_with_object_reader(
            home,
            1,
            Arc::new(move |_| {
                if !once.swap(true, Ordering::SeqCst) {
                    let _ = entered_tx.lock().unwrap().send(());
                    let _ = release_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(8));
                }
                ObjectRead::Missing
            }),
        );
        let (tx, _rx) = mpsc::sync_channel(1);
        queries.card_detail(
            1,
            "card-q-drop".to_string(),
            BTreeSet::from([canon]),
            None,
            tx,
        );
        entered_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("query worker entered object reader");

        struct Unblock(mpsc::SyncSender<()>, Option<thread::JoinHandle<()>>);
        impl Drop for Unblock {
            fn drop(&mut self) {
                let _ = self.0.try_send(());
                if let Some(h) = self.1.take() {
                    let _ = h.join();
                }
            }
        }

        let (dropped_tx, dropped_rx) = mpsc::channel::<()>();
        let helper = thread::spawn(move || {
            drop(queries);
            let _ = dropped_tx.send(());
        });
        let _guard = Unblock(release_tx, Some(helper));

        assert!(
            dropped_rx.recv_timeout(Duration::from_secs(4)).is_ok(),
            "CardQueryLoop::drop must return within deadline even if worker stalls"
        );
    }

    #[test]
    fn block_diff_unknown_card_is_not_found() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let canon = canonical_path(&repo.to_string_lossy(), cfg!(windows));
        let owned = BTreeSet::from([canon]);

        let mut queries = CardQueryLoop::new(home, 1);
        let (tx, rx) = mpsc::sync_channel(1);
        queries.block_diff(
            21,
            "unknown-card".to_string(),
            1,
            0,
            owned,
            true,
            PackCoverage::all(),
            tx,
        );
        assert_eq!(
            wait_reply(&rx, &mut queries),
            ServerMsg::Ack {
                id: 21,
                ok: false,
                error: Some("not_found".to_string()),
                cleanup_errors: 0,
                notes: Vec::new(),
            }
        );
    }

    #[test]
    fn block_diff_unknown_seq_is_not_found() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let canon = canonical_path(&repo.to_string_lossy(), cfg!(windows));
        let rid = repo_id(&canon, cfg!(windows));

        let card = Card {
            v: CARD_VERSION,
            card_id: "card-known".to_string(),
            rev: 1,
            repo_id: rid,
            root: canon.clone(),
            main_root: None,
            branch: Some("main".to_string()),
            session_id: "s-seq".to_string(),
            agent_id: String::new(),
            agent_type: "claude".to_string(),
            parent_card_id: None,
            started_ms: 1_000,
            ended_ms: Some(2_000),
            status: CardStatus::Done,
            prompt: "demo".to_string(),
            prompt_truncated: false,
            importance: Importance::Medium,
            blocks: vec![Block {
                seq: 1,
                path: "src/lib.rs".to_string(),
                symbol: None,
                labels: Vec::new(),
                importance: Importance::Medium,
                via: BlockVia::Edit,
                tool_use_ids: vec!["tu-1".to_string()],
                bash: None,
                before: Some("1".repeat(64)),
                after: Some("2".repeat(64)),
                recorded: true,
                line: Some(1),
                added: Some(1),
                removed: Some(0),
                quote: None,
            }],
            more_count: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            reads: Vec::new(),
            reads_more: 0,
            sequence: None,
            cwd: None,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
        };
        let mut writer = CardStore::new(home.clone());
        writer.append(&card).unwrap();

        let mut queries =
            CardQueryLoop::new_with_object_reader(home, 1, Arc::new(|_| ObjectRead::Missing));
        let owned = BTreeSet::from([canon]);

        let (tx1, rx1) = mpsc::sync_channel(1);
        queries.block_diff(
            31,
            "card-known".to_string(),
            99,
            0,
            owned.clone(),
            true,
            PackCoverage::all(),
            tx1,
        );
        assert_eq!(
            wait_reply(&rx1, &mut queries),
            ServerMsg::Ack {
                id: 31,
                ok: false,
                error: Some("not_found".to_string()),
                cleanup_errors: 0,
                notes: Vec::new(),
            }
        );

        let (tx2, rx2) = mpsc::sync_channel(1);
        queries.block_diff(
            32,
            "card-known".to_string(),
            1,
            0,
            owned,
            true,
            PackCoverage::all(),
            tx2,
        );
        assert_eq!(
            wait_reply(&rx2, &mut queries),
            ServerMsg::BlockDiff {
                id: 32,
                lines: Vec::new(),
                page: 0,
                pages: 0,
                missing: true,
            }
        );
    }

    fn large_rust_sources(tag: &str) -> (String, String) {
        let mut before = String::new();
        let mut after = String::new();
        for i in 0..450usize {
            before.push_str(&format!(
                "pub fn {tag}_{i}(x: i64) -> i64 {{\n    let a = x + {i};\n    a * 2\n}}\n"
            ));
            after.push_str(&format!(
                "pub fn {tag}_{i}(x: i64) -> i64 {{\n    let a = x.saturating_add({i});\n    a.saturating_mul(3)\n}}\n"
            ));
        }
        (before, after)
    }

    #[test]
    fn block_diff_cache_serves_followup_pages_without_rereading_objects() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let card = seed_query_card(&home, "card-cache-hit", 1);
        let owned = BTreeSet::from([card.root.clone()]);

        let (before, after) = large_rust_sources("hit");
        let before = Arc::new(before);
        let after = Arc::new(after);
        let read_calls = Arc::new(AtomicU64::new(0));
        let read_calls_ref = Arc::clone(&read_calls);
        let before_ref = Arc::clone(&before);
        let after_ref = Arc::clone(&after);

        let mut queries = CardQueryLoop::new_with_object_reader(
            home,
            1,
            Arc::new(move |sha: &str| {
                read_calls_ref.fetch_add(1, Ordering::Relaxed);
                if sha.starts_with('1') {
                    ObjectRead::Text((*before_ref).clone())
                } else {
                    ObjectRead::Text((*after_ref).clone())
                }
            }),
        );

        let (tx, rx) = mpsc::sync_channel(1);
        queries.block_diff(
            1,
            "card-cache-hit".to_string(),
            1,
            0,
            owned.clone(),
            true,
            PackCoverage::all(),
            tx,
        );
        let first = wait_reply(&rx, &mut queries);
        let ServerMsg::BlockDiff {
            pages,
            missing: false,
            ..
        } = &first
        else {
            panic!("expected ServerMsg::BlockDiff, got {first:?}");
        };
        let total_pages = *pages;
        assert!(
            total_pages >= 2,
            "expected multi-page diff, got {total_pages}"
        );
        assert_eq!(read_calls.load(Ordering::Relaxed), 2);

        for p in 1..total_pages {
            let (tx, rx) = mpsc::sync_channel(1);
            queries.block_diff(
                u64::from(p) + 1,
                "card-cache-hit".to_string(),
                1,
                p,
                owned.clone(),
                true,
                PackCoverage::all(),
                tx,
            );
            let reply = wait_reply(&rx, &mut queries);
            let expected = crate::cards::detail::build_block_diff_with(
                u64::from(p) + 1,
                &card,
                1,
                p,
                true,
                PackCoverage::all(),
                |sha| {
                    if sha.starts_with('1') {
                        ObjectRead::Text((*before).clone())
                    } else {
                        ObjectRead::Text((*after).clone())
                    }
                },
            );
            assert_eq!(reply, expected);
        }
        // Out-of-range page must also hit the cache and return empty lines with cached total pages.
        let (tx, rx) = mpsc::sync_channel(1);
        queries.block_diff(
            999,
            "card-cache-hit".to_string(),
            1,
            total_pages,
            owned,
            true,
            PackCoverage::all(),
            tx,
        );
        assert_eq!(
            wait_reply(&rx, &mut queries),
            ServerMsg::BlockDiff {
                id: 999,
                lines: Vec::new(),
                page: total_pages,
                pages: total_pages,
                missing: false,
            }
        );
        assert_eq!(
            read_calls.load(Ordering::Relaxed),
            2,
            "follow-up pages and out-of-range page must not re-read objects"
        );
    }

    #[test]
    fn block_diff_cache_invalidates_on_rev_syntax_notes_and_coverage_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let card = seed_query_card(&home, "card-inv", 1);
        let owned = BTreeSet::from([card.root.clone()]);

        let read_calls = Arc::new(AtomicU64::new(0));
        let read_calls_ref = Arc::clone(&read_calls);
        let mut queries = CardQueryLoop::new_with_object_reader(
            home.clone(),
            1,
            Arc::new(move |sha: &str| {
                read_calls_ref.fetch_add(1, Ordering::Relaxed);
                if sha.starts_with('1') {
                    ObjectRead::Text("fn demo() {\n    1\n}\n".to_string())
                } else {
                    ObjectRead::Text("fn demo() {\n    2\n}\n".to_string())
                }
            }),
        );

        let request =
            |queries: &mut CardQueryLoop, id: u64, syntax_notes: bool, coverage: PackCoverage| {
                let (tx, rx) = mpsc::sync_channel(1);
                queries.block_diff(
                    id,
                    "card-inv".to_string(),
                    1,
                    0,
                    owned.clone(),
                    syntax_notes,
                    coverage,
                    tx,
                );
                let reply = wait_reply(&rx, queries);
                assert!(matches!(reply, ServerMsg::BlockDiff { missing: false, .. }));
            };

        request(&mut queries, 1, true, PackCoverage::all());
        assert_eq!(read_calls.load(Ordering::Relaxed), 2);

        // Identical key hits cache.
        request(&mut queries, 2, true, PackCoverage::all());
        assert_eq!(read_calls.load(Ordering::Relaxed), 2);

        // Changing syntax_notes misses cache.
        request(&mut queries, 3, false, PackCoverage::all());
        assert_eq!(read_calls.load(Ordering::Relaxed), 4);

        // Changing coverage misses cache.
        request(&mut queries, 4, true, PackCoverage::default());
        assert_eq!(read_calls.load(Ordering::Relaxed), 6);

        // Bumping card.rev invalidates previous rev's cache key.
        let mut updated = card;
        updated.rev = 2;
        let mut writer = CardStore::new(home);
        writer.append(&updated).unwrap();

        request(&mut queries, 5, true, PackCoverage::all());
        assert_eq!(read_calls.load(Ordering::Relaxed), 8);

        // Second request at rev 2 hits cache.
        request(&mut queries, 6, true, PackCoverage::all());
        assert_eq!(read_calls.load(Ordering::Relaxed), 8);
    }

    #[test]
    fn block_diff_cache_respects_revoked_root_and_does_not_cache_missing_diff() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let card = seed_query_card(&home, "card-edge", 1);
        let owned = BTreeSet::from([card.root.clone()]);

        let available = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let available_ref = Arc::clone(&available);
        let read_calls = Arc::new(AtomicU64::new(0));
        let read_calls_ref = Arc::clone(&read_calls);

        let mut queries = CardQueryLoop::new_with_object_reader(
            home,
            1,
            Arc::new(move |sha: &str| {
                read_calls_ref.fetch_add(1, Ordering::Relaxed);
                if !available_ref.load(Ordering::SeqCst) {
                    return ObjectRead::Missing;
                }
                if sha.starts_with('1') {
                    ObjectRead::Text("fn demo() {\n    1\n}\n".to_string())
                } else {
                    ObjectRead::Text("fn demo() {\n    2\n}\n".to_string())
                }
            }),
        );

        // First request while objects are missing returns missing_diff and must NOT be cached.
        let (tx, rx) = mpsc::sync_channel(1);
        queries.block_diff(
            1,
            "card-edge".to_string(),
            1,
            0,
            owned.clone(),
            true,
            PackCoverage::all(),
            tx,
        );
        assert_eq!(wait_reply(&rx, &mut queries), missing_diff(1));
        assert_eq!(read_calls.load(Ordering::Relaxed), 1);

        // Once objects become available, the next request succeeds and populates the cache.
        available.store(true, Ordering::SeqCst);
        let (tx, rx) = mpsc::sync_channel(1);
        queries.block_diff(
            2,
            "card-edge".to_string(),
            1,
            0,
            owned.clone(),
            true,
            PackCoverage::all(),
            tx,
        );
        assert!(matches!(
            wait_reply(&rx, &mut queries),
            ServerMsg::BlockDiff {
                id: 2,
                missing: false,
                ..
            }
        ));
        assert_eq!(read_calls.load(Ordering::Relaxed), 3);

        // Revoking root ownership must still return missing_diff even though the diff is cached.
        let (tx, rx) = mpsc::sync_channel(1);
        queries.block_diff(
            3,
            "card-edge".to_string(),
            1,
            0,
            BTreeSet::new(),
            true,
            PackCoverage::all(),
            tx,
        );
        assert_eq!(wait_reply(&rx, &mut queries), missing_diff(3));
        assert_eq!(read_calls.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn block_diff_cache_lru_evicts_by_entry_count_and_byte_budget() {
        let make_key = |card_id: &str| BlockDiffCacheKey {
            card_id: card_id.to_string(),
            rev: 1,
            seq: 1,
            syntax_notes: true,
            coverage: PackCoverage::all(),
        };
        let make_pages = |len: usize| {
            vec![vec![DiffLine {
                kind: rocky_proto::pipe::DiffLineKind::Added,
                text: "x".repeat(len),
                syntax_notes: Vec::new(),
            }]]
        };

        // Entry-count eviction with LRU promotion.
        let mut count_cache = BlockDiffCache::new(2, 1024 * 1024);
        let ka = make_key("a");
        let kb = make_key("b");
        let kc = make_key("c");
        count_cache.insert(ka.clone(), make_pages(16));
        count_cache.insert(kb.clone(), make_pages(16));
        assert!(count_cache.get(&ka).is_some()); // promotes `a`, making `b` LRU
        count_cache.insert(kc.clone(), make_pages(16));
        assert!(count_cache.get(&kb).is_none());
        assert!(count_cache.get(&ka).is_some());
        assert!(count_cache.get(&kc).is_some());

        // Byte-budget eviction.
        let single_entry_bytes = estimate_pages_bytes(&make_pages(256));
        let budget = single_entry_bytes * 2;
        let mut byte_cache = BlockDiffCache::new(8, budget);
        byte_cache.insert(ka.clone(), make_pages(256));
        byte_cache.insert(kb.clone(), make_pages(256));
        assert_eq!(byte_cache.entries.len(), 2);
        byte_cache.insert(kc.clone(), make_pages(256));
        assert!(byte_cache.total_bytes <= budget);
        assert!(byte_cache.get(&ka).is_none());
        assert!(byte_cache.get(&kb).is_some());
        assert!(byte_cache.get(&kc).is_some());

        // Oversized single entry is skipped without evicting existing entries.
        let kd = make_key("d");
        byte_cache.insert(kd.clone(), make_pages(budget + 1024));
        assert!(byte_cache.get(&kd).is_none());
        assert!(byte_cache.get(&kb).is_some());
        assert!(byte_cache.get(&kc).is_some());
    }

    #[test]
    fn block_diff_cache_resets_on_worker_panic() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let card_ok = seed_query_card(&home, "card-ok", 1);
        let mut card_panic = card_ok.clone();
        card_panic.card_id = "card-panic".to_string();
        card_panic.blocks[0].before = Some("a".repeat(64));
        card_panic.blocks[0].after = Some("b".repeat(64));
        let mut writer = CardStore::new(home.clone());
        writer.append(&card_panic).unwrap();

        let owned = BTreeSet::from([card_ok.root]);
        let ok_reads = Arc::new(AtomicU64::new(0));
        let ok_reads_ref = Arc::clone(&ok_reads);

        let mut queries = CardQueryLoop::new_with_object_reader(
            home,
            1,
            Arc::new(move |sha: &str| {
                if sha.starts_with('a') {
                    panic!("simulated block_diff panic");
                }
                ok_reads_ref.fetch_add(1, Ordering::Relaxed);
                if sha.starts_with('1') {
                    ObjectRead::Text("fn demo() {\n    1\n}\n".to_string())
                } else {
                    ObjectRead::Text("fn demo() {\n    2\n}\n".to_string())
                }
            }),
        );

        let (tx, rx) = mpsc::sync_channel(1);
        queries.block_diff(
            1,
            "card-ok".to_string(),
            1,
            0,
            owned.clone(),
            true,
            PackCoverage::all(),
            tx,
        );
        assert!(matches!(
            wait_reply(&rx, &mut queries),
            ServerMsg::BlockDiff { missing: false, .. }
        ));
        assert_eq!(ok_reads.load(Ordering::Relaxed), 2);

        // Trigger panic in worker.
        let (tx, rx) = mpsc::sync_channel(1);
        queries.block_diff(
            2,
            "card-panic".to_string(),
            1,
            0,
            owned.clone(),
            true,
            PackCoverage::all(),
            tx,
        );
        assert!(matches!(
            wait_reply(&rx, &mut queries),
            ServerMsg::Ack { ok: false, .. }
        ));
        assert_eq!(queries.take_worker_panics(), 1);

        // After unwind, cache must be cleared so card-ok re-reads objects.
        let (tx, rx) = mpsc::sync_channel(1);
        queries.block_diff(
            3,
            "card-ok".to_string(),
            1,
            0,
            owned,
            true,
            PackCoverage::all(),
            tx,
        );
        assert!(matches!(
            wait_reply(&rx, &mut queries),
            ServerMsg::BlockDiff { missing: false, .. }
        ));
        assert_eq!(ok_reads.load(Ordering::Relaxed), 4);
    }

    #[test]
    #[ignore = "manual benchmark"]
    fn bench_multipage_block_diff_latency_and_reads() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let card = seed_query_card(&home, "card-bench", 1);
        let owned = BTreeSet::from([card.root.clone()]);

        let mut before = String::with_capacity(300_000);
        let mut after = String::with_capacity(300_000);
        for i in 0..1_200usize {
            before.push_str(&format!(
                "pub fn compute_{i}(x: i64) -> i64 {{\n    let base = x + {i};\n    base * 2\n}}\n"
            ));
            if i % 4 == 0 {
                after.push_str(&format!(
                    "pub fn compute_{i}(x: i64) -> i64 {{\n    let base = x.saturating_add({i});\n    base.saturating_mul(3)\n}}\n"
                ));
            } else {
                after.push_str(&format!(
                    "pub fn compute_{i}(x: i64) -> i64 {{\n    let base = x + {i};\n    base * 2\n}}\n"
                ));
            }
        }
        let before = Arc::new(before);
        let after = Arc::new(after);
        let read_calls = Arc::new(AtomicU64::new(0));
        let read_calls_ref = Arc::clone(&read_calls);
        let before_ref = Arc::clone(&before);
        let after_ref = Arc::clone(&after);

        let mut queries = CardQueryLoop::new_with_object_reader(
            home,
            1,
            Arc::new(move |sha: &str| {
                read_calls_ref.fetch_add(1, Ordering::Relaxed);
                if sha.starts_with('1') {
                    ObjectRead::Text((*before_ref).clone())
                } else {
                    ObjectRead::Text((*after_ref).clone())
                }
            }),
        );

        let wait_fast =
            |rx: &mpsc::Receiver<ServerMsg>, queries: &mut CardQueryLoop| -> ServerMsg {
                let deadline = Instant::now() + Duration::from_secs(10);
                loop {
                    queries.service();
                    if let Ok(msg) = rx.try_recv() {
                        return msg;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for query reply"
                    );
                    thread::yield_now();
                }
            };

        let total_start = Instant::now();
        let (tx, rx) = mpsc::sync_channel(1);
        queries.block_diff(
            1,
            "card-bench".to_string(),
            1,
            0,
            owned.clone(),
            true,
            PackCoverage::all(),
            tx,
        );
        let ServerMsg::BlockDiff {
            pages,
            missing: false,
            ..
        } = wait_fast(&rx, &mut queries)
        else {
            panic!("expected ServerMsg::BlockDiff");
        };
        let page0_ms = total_start.elapsed().as_secs_f64() * 1000.0;
        assert!(pages >= 5, "expected multi-page diff, got {pages} pages");

        let followup_start = Instant::now();
        for p in 1..pages {
            let (tx, rx) = mpsc::sync_channel(1);
            queries.block_diff(
                u64::from(p) + 1,
                "card-bench".to_string(),
                1,
                p,
                owned.clone(),
                true,
                PackCoverage::all(),
                tx,
            );
            let ServerMsg::BlockDiff {
                page,
                pages: got_pages,
                missing: false,
                ..
            } = wait_fast(&rx, &mut queries)
            else {
                panic!("expected ServerMsg::BlockDiff for page {p}");
            };
            assert_eq!(page, p);
            assert_eq!(got_pages, pages);
        }
        let followup_ms = followup_start.elapsed().as_secs_f64() * 1000.0;
        let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;
        let reads = read_calls.load(Ordering::Relaxed);
        println!(
            "bench_multipage_block_diff: pages={pages} object_reads={reads} page0_ms={page0_ms:.3} followup_ms={followup_ms:.3} total_ms={total_ms:.3}"
        );
    }
}
