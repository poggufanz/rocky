use super::projects::*;
use super::{ProjectId, SkyWindow, wanted_keys};
use rocky_proto::pipe::{AgentKey, AgentStatus, RepoInfo, Status};
use std::collections::BTreeMap;

fn agent(
    session: &str,
    sub: &str,
    status: Status,
    root: Option<&str>,
    last_ms: u64,
) -> AgentStatus {
    AgentStatus {
        key: AgentKey {
            session_id: session.into(),
            agent_id: sub.into(),
        },
        agent_type: None,
        status,
        action: None,
        summary: None,
        description: None,
        failures: 0,
        last_event_ms: last_ms,
        quiet_10m: false,
        repo: RepoInfo {
            root: root.map(str::to_string),
            main_root: None,
            name: root
                .and_then(|r| r.rsplit('/').next())
                .unwrap_or_default()
                .to_string(),
            branch: None,
        },
        prompt: None,
        harness: None,
    }
}

fn map<const N: usize>(list: [AgentStatus; N]) -> BTreeMap<AgentKey, AgentStatus> {
    list.into_iter().map(|a| (a.key.clone(), a)).collect()
}

fn outside_repo(session: &str, folder: &str, last_ms: u64) -> AgentStatus {
    let mut a = agent(session, "", Status::Idle, None, last_ms);
    a.repo.name = folder.into();
    a
}

#[test]
fn sessions_outside_a_repo_group_by_their_folder() {
    let rows = projects(
        &map([
            outside_repo("s1", "rocky-cli", 900),
            outside_repo("s2", "rocky-cli", 800),
            outside_repo("s3", "notes", 700),
        ]),
        1_000,
    );
    assert_eq!(rows.len(), 2);
    let cli = rows
        .iter()
        .find(|r| r.name.as_deref() == Some("rocky-cli"))
        .unwrap();
    assert_eq!(cli.sessions.len(), 2);
    assert!(rows.iter().any(|r| r.name.as_deref() == Some("notes")));
    assert!(rows.iter().all(|r| !r.id.0.is_empty()));
}

#[test]
fn sessions_group_by_main_root_and_sessions_without_cwd_are_one_project() {
    let rows = projects(
        &map([
            agent("s1", "", Status::Working, Some("C:/p/rocky"), 900),
            agent("s2", "", Status::Idle, Some("C:/p/rocky"), 100),
            agent("s3", "", Status::Idle, None, 50),
            agent("s4", "", Status::Idle, None, 40),
            agent("s1", "sub", Status::Working, Some("C:/p/rocky"), 900),
        ]),
        1_000,
    );
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].sessions.len(), 2); // subagent is not a session
    assert_eq!(rows[1].id, ProjectId(String::new()));
    assert_eq!(rows[1].sessions.len(), 2);
    assert_eq!(rows[1].name, None);
}

#[test]
fn needs_you_outranks_working_and_active_projects_come_first() {
    let mut idle = agent("q", "", Status::Idle, Some("C:/p/zed"), 999);
    idle.failures = 9; // idle sessions do not count
    let mut needs = agent("n", "", Status::NeedsYou, Some("C:/p/a"), 400);
    needs.failures = 1;
    let mut works = agent("n2", "", Status::Working, Some("C:/p/a"), 300);
    works.failures = 1;
    let rows = projects(
        &map([
            idle,
            agent("w", "", Status::Working, Some("C:/p/b"), 500),
            needs,
            works,
        ]),
        1_000,
    );
    let names: Vec<_> = rows.iter().map(|r| r.name.clone().unwrap()).collect();
    assert_eq!(names, ["a", "b", "zed"]);
    assert!(matches!(rows[0].state, ProjectState::NeedsYou));
    assert!(matches!(rows[1].state, ProjectState::Working));
    assert_eq!(rows[0].sessions[0].status, Status::NeedsYou);
    assert_eq!(rows[0].failures, 2);
    assert_eq!(rows[2].failures, 0);
}

#[test]
fn default_project_prefers_working_then_needs_you() {
    let a = map([
        agent("n", "", Status::NeedsYou, Some("C:/p/a"), 1),
        agent("w", "", Status::Working, Some("C:/p/b"), 1),
    ]);
    let rows = projects(&a, 10);
    assert_eq!(default_project(&rows), Some(ProjectId("C:/p/b".into())));
    let b = map([
        agent("n", "", Status::NeedsYou, Some("C:/p/a"), 1),
        agent("q", "", Status::Idle, Some("C:/p/c"), 1),
    ]);
    let rows = projects(&b, 10);
    assert_eq!(default_project(&rows), Some(ProjectId("C:/p/a".into())));
    assert_eq!(default_project(&[]), None);
}

#[test]
fn default_project_is_the_working_one_with_the_newest_event() {
    let a = map([
        agent("a", "", Status::Working, Some("C:/p/a"), 5),
        agent("b", "", Status::Working, Some("C:/p/b"), 9),
        agent("c", "", Status::Working, Some("C:/p/c"), 9),
    ]);
    let rows = projects(&a, 10);
    assert_eq!(default_project(&rows), Some(ProjectId("C:/p/b".into())));
}

#[test]
fn quiet_project_reports_seconds_since_newest_event() {
    let rows = projects(
        &map([
            agent("a", "", Status::Idle, Some("C:/p/a"), 100),
            agent("b", "", Status::Idle, Some("C:/p/a"), 400),
        ]),
        1_000_400,
    );
    assert!(matches!(
        rows[0].state,
        ProjectState::Quiet { idle_secs: 1000 }
    ));
}

#[test]
fn wanted_keys_follow_window_and_subagent_setting() {
    let now = 10_000_000;
    let min = 60_000;
    let all = map([
        agent("s1", "", Status::Idle, Some("C:/p/rocky"), now - 5 * min),
        agent("s1", "sub", Status::Idle, Some("C:/p/rocky"), now - min),
        agent("s2", "", Status::Idle, Some("C:/p/rocky"), now - 20 * min),
        agent("s3", "", Status::Idle, Some("C:/p/other"), now),
    ]);
    let project = ProjectId("C:/p/rocky".into());
    let k = |s: &str, a: &str| AgentKey {
        session_id: s.into(),
        agent_id: a.into(),
    };
    let ten = wanted_keys(&all, &project, Some(SkyWindow::Min10), now, true);
    assert_eq!(ten, [k("s1", ""), k("s1", "sub")].into_iter().collect());
    let thirty = wanted_keys(&all, &project, Some(SkyWindow::Min30), now, true);
    assert_eq!(
        thirty,
        [k("s1", ""), k("s1", "sub"), k("s2", "")]
            .into_iter()
            .collect()
    );
    let flat = wanted_keys(&all, &project, Some(SkyWindow::Min10), now, false);
    assert_eq!(flat, [k("s1", "")].into_iter().collect());
    let everything = wanted_keys(&all, &project, None, now, false);
    assert_eq!(everything, [k("s1", ""), k("s2", "")].into_iter().collect());
}

#[test]
fn only_the_sky_layout_limits_wanted_sessions_to_its_window() {
    use super::{AtlasLayout, AtlasState};
    let sky = AtlasState::default();
    assert_eq!(sky.wanted_window(), Some(SkyWindow::Min10));
    let constellation = AtlasState {
        layout: AtlasLayout::Constellation,
        ..AtlasState::default()
    };
    assert_eq!(constellation.wanted_window(), None);
}
