//! Once-only setup notices: one per repo waiting for a capture decision and
//! one per harness Rocky was installed into after the first approval. The
//! desk records what it already announced in `desk/notified.json`, so a
//! restart does not repeat a notice.

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

use rocky_proto::pipe::{ConsentState, PendingRepo, ServerMsg, SetupHealth, TargetState};

use crate::i18n::{CardMsg, Msg, SetupMsg};
use crate::notify::{Notice, NoticeKind};

const FILE_VERSION: u64 = 1;
const NOTICE_TITLE: &str = "Rocky";
/// Persistence key in `notified.json` for the one-time change-cards notice.
pub const CARDS_NOTICE_KEY: &str = "cards_notice_v1";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NotifiedStore {
    repos: BTreeSet<String>,
    harnesses: BTreeSet<String>,
    notices: BTreeSet<String>,
    seeded: bool,
    dirty: bool,
}

fn notice(kind: NoticeKind, key: String, agent: Msg) -> Notice {
    Notice {
        kind,
        session_id: key,
        repo: NOTICE_TITLE.to_string(),
        agent,
        summary: None,
    }
}

impl NotifiedStore {
    /// Read the store. The flag is `true` when the file exists but cannot be
    /// used; the store is then empty. A missing file is a normal first run.
    pub fn load(path: &Path) -> (NotifiedStore, bool) {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (Self::default(), false),
            Err(_) => return (Self::default(), true),
        };
        match parse(&text) {
            Some(store) => (store, false),
            None => (Self::default(), true),
        }
    }

    /// Write to a temp file beside the target, then rename over it.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let body = serde_json::json!({
            "v": FILE_VERSION,
            "repos": self.repos,
            "harnesses": self.harnesses,
            "notices": self.notices,
            "seeded": self.seeded,
        });
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = std::path::PathBuf::from(tmp);
        std::fs::write(&tmp, body.to_string())?;
        std::fs::rename(&tmp, path).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
    }

    /// True once after any change; the caller then saves.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// One notice per repo key not seen before; every key is recorded.
    pub fn repo_notices(&mut self, pending: &[PendingRepo]) -> Vec<Notice> {
        let mut out = Vec::new();
        for r in pending {
            if self.repos.insert(r.key.clone()) {
                self.dirty = true;
                out.push(notice(
                    NoticeKind::RepoConsent,
                    format!("repo:{}", r.key),
                    Msg::Setup(SetupMsg::RepoConsent {
                        name: r.name.clone(),
                    }),
                ));
            }
        }
        out
    }

    /// One-time change-cards notice while `cards` is enabled. Recorded when
    /// generated and un-recorded via `on_toast_result` if showing the toast
    /// fails, so later snapshots or restarts retry until shown.
    pub fn cards_notice(&mut self, cards_on: bool) -> Option<Notice> {
        if !cards_on || !self.notices.insert(CARDS_NOTICE_KEY.to_string()) {
            return None;
        }
        self.dirty = true;
        Some(notice(
            NoticeKind::CardsNotice,
            CARDS_NOTICE_KEY.to_string(),
            Msg::Cards(CardMsg::NoticeConsent),
        ))
    }

    /// Un-record `cards_notice_v1` and mark the store dirty so the next
    /// eligible message tries again.
    pub fn forget_cards_notice(&mut self) {
        if self.notices.remove(CARDS_NOTICE_KEY) {
            self.dirty = true;
        }
    }

    /// Apply the outcome of showing a one-time toast. A failed `CardsNotice`
    /// toast un-records `cards_notice_v1` so the next eligible message retries;
    /// repo and harness notices stay recorded either way.
    pub fn on_toast_result(&mut self, kind: NoticeKind, shown: bool) {
        if !shown && kind == NoticeKind::CardsNotice {
            self.forget_cards_notice();
        }
    }

    /// Harness notices once consent is approved. The first approved call
    /// that has at least one `ok` target records every harness already `ok` and
    /// stays silent; later calls announce each newly `ok` harness once.
    pub fn harness_notices(&mut self, setup: &SetupHealth) -> Vec<Notice> {
        if setup.consent_state != ConsentState::Approved {
            return Vec::new();
        }
        let installed: BTreeSet<&str> = setup
            .targets
            .iter()
            .filter(|t| t.state == TargetState::Ok)
            .map(|t| t.harness.as_str())
            .collect();
        // Nothing installed yet: an apply is still running. Seeding now would
        // announce the first install as news, so wait for one `ok` target.
        if installed.is_empty() && !self.seeded {
            return Vec::new();
        }
        let announce = self.seeded;
        if !self.seeded {
            self.seeded = true;
            self.dirty = true;
        }
        let mut out = Vec::new();
        for harness in installed {
            if self.harnesses.insert(harness.to_string()) {
                self.dirty = true;
                if announce {
                    out.push(notice(
                        NoticeKind::HarnessInstalled,
                        format!("harness:{harness}"),
                        Msg::Setup(SetupMsg::HarnessInstalled {
                            harness: harness.to_string(),
                        }),
                    ));
                }
            }
        }
        out
    }

    /// Notices for one pipe message.
    pub fn on_message(&mut self, msg: &ServerMsg) -> Vec<Notice> {
        self.on_message_with(msg, true)
    }

    /// Like `on_message`. With `harness_enabled` false the harness path is
    /// skipped and nothing is recorded, so an approval in flight never turns
    /// its own installs into notices: the first health after it seeds them.
    pub fn on_message_with(&mut self, msg: &ServerMsg, harness_enabled: bool) -> Vec<Notice> {
        let harness = |store: &mut Self, setup: &SetupHealth| {
            if harness_enabled {
                store.harness_notices(setup)
            } else {
                Vec::new()
            }
        };
        match msg {
            ServerMsg::Snapshot {
                health,
                repo_pending,
                settings,
                ..
            } => {
                let mut out = harness(self, &health.setup);
                out.extend(self.repo_notices(repo_pending));
                if let Some(n) = self.cards_notice(settings.cards) {
                    out.push(n);
                }
                out
            }
            ServerMsg::Health { health } => harness(self, &health.setup),
            ServerMsg::RepoPending { repos } => self.repo_notices(repos),
            ServerMsg::Settings { settings } => {
                self.cards_notice(settings.cards).into_iter().collect()
            }
            _ => Vec::new(),
        }
    }
}

fn parse(text: &str) -> Option<NotifiedStore> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    if v.get("v")?.as_u64()? != FILE_VERSION {
        return None;
    }
    let parse_set = |val: &serde_json::Value| -> Option<BTreeSet<String>> {
        val.as_array()?
            .iter()
            .map(|x| x.as_str().map(str::to_string))
            .collect()
    };
    let set = |key: &str| parse_set(v.get(key)?);
    let notices = match v.get("notices") {
        None => BTreeSet::new(),
        Some(val) => parse_set(val)?,
    };
    Some(NotifiedStore {
        repos: set("repos")?,
        harnesses: set("harnesses")?,
        notices,
        seeded: v.get("seeded")?.as_bool()?,
        dirty: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rocky_proto::pipe::TargetHealth;
    use tempfile::TempDir;

    fn repo(key: &str, name: &str) -> PendingRepo {
        PendingRepo {
            key: key.into(),
            main: key.into(),
            name: name.into(),
        }
    }

    fn target(harness: &str, state: TargetState) -> TargetHealth {
        TargetHealth {
            harness: harness.into(),
            kind: "mcp".into(),
            path: "C:/x".into(),
            state,
            last_repair_ms: None,
            fights_10m: 0,
            error: None,
        }
    }

    fn setup(consent: ConsentState, targets: Vec<TargetHealth>) -> SetupHealth {
        SetupHealth {
            consent_state: consent,
            targets,
            ..SetupHealth::default()
        }
    }

    #[test]
    fn repo_notice_fires_once_per_key() {
        let mut s = NotifiedStore::default();
        let out = s.repo_notices(&[repo("a", "alpha"), repo("a", "alpha")]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, NoticeKind::RepoConsent);
        assert_eq!(out[0].session_id, "repo:a");
        assert_eq!(
            out[0].agent,
            Msg::Setup(SetupMsg::RepoConsent {
                name: "alpha".into()
            })
        );
        assert!(s.repo_notices(&[repo("a", "alpha")]).is_empty());
        assert_eq!(
            s.repo_notices(&[repo("a", "alpha"), repo("b", "beta")])
                .len(),
            1
        );
    }

    #[test]
    fn first_approved_seed_is_silent() {
        let mut s = NotifiedStore::default();
        let h = setup(
            ConsentState::Approved,
            vec![
                target("claude-code", TargetState::Ok),
                target("codex", TargetState::Missing),
            ],
        );
        assert!(s.harness_notices(&h).is_empty());
        assert!(s.seeded);
        assert!(s.harnesses.contains("claude-code"));
        assert!(!s.harnesses.contains("codex"));
    }

    #[test]
    fn approved_health_without_an_ok_target_does_not_seed() {
        let mut s = NotifiedStore::default();
        let empty = setup(ConsentState::Approved, Vec::new());
        assert!(s.harness_notices(&empty).is_empty());
        let unfinished = setup(
            ConsentState::Approved,
            vec![target("codex", TargetState::Missing)],
        );
        assert!(s.harness_notices(&unfinished).is_empty());
        assert!(!s.seeded);
        assert!(!s.take_dirty());

        // The first health with an ok target seeds silently; a later one announces.
        let first = setup(
            ConsentState::Approved,
            vec![target("claude-code", TargetState::Ok)],
        );
        assert!(s.harness_notices(&first).is_empty());
        assert!(s.seeded);
        let later = setup(
            ConsentState::Approved,
            vec![
                target("claude-code", TargetState::Ok),
                target("codex", TargetState::Ok),
            ],
        );
        assert_eq!(s.harness_notices(&later).len(), 1);
    }

    #[test]
    fn seeding_marks_the_store_dirty() {
        let mut s = NotifiedStore::default();
        assert!(!s.take_dirty());
        s.harness_notices(&setup(
            ConsentState::Approved,
            vec![target("claude-code", TargetState::Ok)],
        ));
        assert!(s.take_dirty());
        assert!(!s.take_dirty());
    }

    #[test]
    fn paused_harness_path_records_nothing_and_next_health_seeds_silently() {
        let mut s = NotifiedStore::default();
        let health = |targets| ServerMsg::Health {
            health: rocky_proto::pipe::Health {
                setup: setup(ConsentState::Approved, targets),
                ..Default::default()
            },
        };
        let installed = vec![
            target("claude-code", TargetState::Ok),
            target("codex", TargetState::Ok),
        ];
        assert!(
            s.on_message_with(&health(installed.clone()), false)
                .is_empty()
        );
        assert!(!s.seeded && s.harnesses.is_empty());
        assert!(!s.take_dirty());
        assert!(s.on_message_with(&health(installed), true).is_empty());
        assert!(s.seeded);
        assert!(s.harnesses.contains("codex"));
    }

    #[test]
    fn harness_installed_later_fires_once() {
        let mut s = NotifiedStore::default();
        s.harness_notices(&setup(
            ConsentState::Approved,
            vec![target("claude-code", TargetState::Ok)],
        ));
        let later = setup(
            ConsentState::Approved,
            vec![
                target("claude-code", TargetState::Ok),
                target("codex", TargetState::Ok),
            ],
        );
        let out = s.harness_notices(&later);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, NoticeKind::HarnessInstalled);
        assert_eq!(out[0].session_id, "harness:codex");
        assert_eq!(
            out[0].agent,
            Msg::Setup(SetupMsg::HarnessInstalled {
                harness: "codex".into()
            })
        );
        assert!(s.harnesses.contains("codex"));
        assert!(s.harness_notices(&later).is_empty());
    }

    #[test]
    fn not_approved_never_notifies() {
        let mut s = NotifiedStore::default();
        for c in [
            ConsentState::None,
            ConsentState::Later,
            ConsentState::Removed,
            ConsentState::Invalid,
        ] {
            assert!(
                s.harness_notices(&setup(c, vec![target("codex", TargetState::Ok)]))
                    .is_empty()
            );
        }
        assert!(!s.seeded, "no seeding before approval");
        assert!(s.harnesses.is_empty());
    }

    #[test]
    fn store_round_trips() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("desk").join("notified.json");
        let mut s = NotifiedStore::default();
        s.repo_notices(&[repo("a", "alpha")]);
        s.harness_notices(&setup(
            ConsentState::Approved,
            vec![target("codex", TargetState::Ok)],
        ));
        s.save(&path).unwrap();
        let (back, bad) = NotifiedStore::load(&path);
        assert!(!bad);
        assert_eq!(back.repos, s.repos);
        assert_eq!(back.harnesses, s.harnesses);
        assert!(back.seeded);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"v\":1"), "{text}");
        let (missing, bad) = NotifiedStore::load(&dir.path().join("none.json"));
        assert!(!bad);
        assert_eq!(missing, NotifiedStore::default());
    }

    #[test]
    fn corrupt_store_repeats_at_most_once_per_run() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("notified.json");
        std::fs::write(&path, "{not json").unwrap();
        let (mut s, bad) = NotifiedStore::load(&path);
        assert!(bad);
        assert_eq!(s.repo_notices(&[repo("a", "alpha")]).len(), 1);
        // The path is a directory, so the write fails; memory still holds.
        let blocked = dir.path().join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        assert!(s.save(&blocked).is_err());
        assert!(s.repo_notices(&[repo("a", "alpha")]).is_empty());

        let (dir_store, bad) = NotifiedStore::load(&blocked);
        assert!(bad, "a directory is unreadable");
        assert_eq!(dir_store, NotifiedStore::default());
    }

    #[test]
    fn messages_feed_the_store() {
        let mut s = NotifiedStore::default();
        let out = s.on_message(&ServerMsg::RepoPending {
            repos: vec![repo("a", "alpha")],
        });
        assert_eq!(out.len(), 1);
        assert!(s.take_dirty());
        assert!(!s.take_dirty());
        assert!(
            s.on_message(&ServerMsg::RepoPending {
                repos: vec![repo("a", "alpha")]
            })
            .is_empty()
        );
        assert!(!s.take_dirty());
        assert!(s.on_message(&ServerMsg::Show).is_empty());
    }

    #[test]
    fn cards_notice_shows_once() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("desk").join("notified.json");
        let mut s = NotifiedStore::default();
        let off_msg = ServerMsg::Settings {
            settings: rocky_proto::settings::Settings {
                cards: false,
                ..Default::default()
            },
        };
        assert!(s.on_message(&off_msg).is_empty());
        assert!(!s.take_dirty());

        let snap_on = ServerMsg::Snapshot {
            agents: Vec::new(),
            aggregate: rocky_proto::pipe::Status::Idle,
            health: rocky_proto::pipe::Health::default(),
            settings: rocky_proto::settings::Settings::default(),
            repo_pending: Vec::new(),
            translate: rocky_proto::translate::TranslateStatus::default(),
            syntax: Default::default(),
            inbox: Default::default(),
            knowledge_revision: 0,
        };
        let out = s.on_message(&snap_on);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, NoticeKind::CardsNotice);
        assert_eq!(out[0].session_id, "cards_notice_v1");
        assert_eq!(out[0].repo, "Rocky");
        assert_eq!(
            out[0].agent,
            Msg::Cards(crate::i18n::CardMsg::NoticeConsent)
        );
        assert_eq!(out[0].summary, None);
        let (title, body_en) = crate::notify::notice_text(crate::i18n::UiLang::En, &out[0]);
        assert_eq!(title, "Rocky");
        assert_eq!(
            body_en,
            crate::i18n::card_text(
                crate::i18n::UiLang::En,
                &crate::i18n::CardMsg::NoticeConsent
            )
        );
        let (_, body_id) = crate::notify::notice_text(crate::i18n::UiLang::Id, &out[0]);
        assert_eq!(
            body_id,
            crate::i18n::card_text(
                crate::i18n::UiLang::Id,
                &crate::i18n::CardMsg::NoticeConsent
            )
        );
        assert!(s.take_dirty());
        assert!(!s.take_dirty());

        assert!(s.on_message(&snap_on).is_empty());
        assert!(
            s.on_message(&ServerMsg::Settings {
                settings: rocky_proto::settings::Settings::default(),
            })
            .is_empty()
        );
        assert!(!s.take_dirty());

        s.save(&path).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("\"cards_notice_v1\""), "{raw}");
        let (mut reloaded, bad) = NotifiedStore::load(&path);
        assert!(!bad);
        assert!(reloaded.on_message(&snap_on).is_empty());
        assert!(!reloaded.take_dirty());
    }

    #[test]
    fn legacy_notified_without_notices_loads() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("notified.json");
        std::fs::write(
            &path,
            r#"{"v":1,"repos":["repo:a"],"harnesses":["codex"],"seeded":true}"#,
        )
        .unwrap();
        let (mut s, bad) = NotifiedStore::load(&path);
        assert!(!bad);
        let out = s.on_message(&ServerMsg::Settings {
            settings: rocky_proto::settings::Settings::default(),
        });
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].session_id, "cards_notice_v1");
    }

    #[test]
    fn cards_notice_toast_failure_forgets_and_retries() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("desk").join("notified.json");
        let mut s = NotifiedStore::default();
        let snap_on = ServerMsg::Snapshot {
            agents: Vec::new(),
            aggregate: rocky_proto::pipe::Status::Idle,
            health: rocky_proto::pipe::Health::default(),
            settings: rocky_proto::settings::Settings::default(),
            repo_pending: Vec::new(),
            translate: rocky_proto::translate::TranslateStatus::default(),
            syntax: Default::default(),
            inbox: Default::default(),
            knowledge_revision: 0,
        };
        let settings_on = ServerMsg::Settings {
            settings: rocky_proto::settings::Settings::default(),
        };

        // First attempt via Snapshot, persisted before show, then show fails.
        assert_eq!(s.on_message(&snap_on).len(), 1);
        assert!(s.take_dirty());
        s.save(&path).unwrap();

        s.on_toast_result(NoticeKind::CardsNotice, false);
        assert!(s.take_dirty());
        assert!(!s.notices.contains(CARDS_NOTICE_KEY));
        s.save(&path).unwrap();

        // Reloaded store and next Settings message remain eligible.
        let (mut reloaded, bad) = NotifiedStore::load(&path);
        assert!(!bad);
        assert_eq!(reloaded.on_message(&settings_on).len(), 1);
        assert!(reloaded.take_dirty());

        // Second failure via Settings keeps it eligible for the next Snapshot.
        reloaded.on_toast_result(NoticeKind::CardsNotice, false);
        assert!(reloaded.take_dirty());
        let retry = reloaded.on_message(&snap_on);
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].kind, NoticeKind::CardsNotice);
        assert!(reloaded.take_dirty());

        // Successful show leaves it recorded without re-dirtying the store.
        reloaded.on_toast_result(NoticeKind::CardsNotice, true);
        assert!(!reloaded.take_dirty());
        assert!(reloaded.on_message(&snap_on).is_empty());
        assert!(reloaded.on_message(&settings_on).is_empty());
        reloaded.save(&path).unwrap();
        let (mut final_store, bad) = NotifiedStore::load(&path);
        assert!(!bad);
        assert!(final_store.on_message(&snap_on).is_empty());
        assert!(final_store.on_message(&settings_on).is_empty());
    }

    #[test]
    fn repo_and_harness_toast_failures_stay_recorded() {
        let mut s = NotifiedStore::default();
        s.harness_notices(&setup(
            ConsentState::Approved,
            vec![target("claude-code", TargetState::Ok)],
        ));
        assert!(s.take_dirty());

        let later = setup(
            ConsentState::Approved,
            vec![
                target("claude-code", TargetState::Ok),
                target("codex", TargetState::Ok),
            ],
        );
        let harness_out = s.harness_notices(&later);
        assert_eq!(harness_out.len(), 1);
        let repo_out = s.repo_notices(&[repo("a", "alpha")]);
        assert_eq!(repo_out.len(), 1);
        assert!(s.take_dirty());

        s.on_toast_result(NoticeKind::HarnessInstalled, false);
        s.on_toast_result(NoticeKind::RepoConsent, false);
        assert!(!s.take_dirty());
        assert!(s.harness_notices(&later).is_empty());
        assert!(s.repo_notices(&[repo("a", "alpha")]).is_empty());
    }
}
