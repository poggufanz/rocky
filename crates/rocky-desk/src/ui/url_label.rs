//! Short t3code/Orca-style project/repo titles for URLs and repository locators,
//! paired with element-anchored animated Rocky tooltips showing the full target URL.

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, MouseButton, SharedString, div, px, relative, rgb, svg};

use crate::i18n::{UiLang, workspace_text};
use crate::ui::theme::{HairlineExt, ThemeMode, ThemePalette};
use crate::ui::tooltip::{
    TOOLTIP_URL_MAX_W_PX, TooltipPlacement, TooltipRow, TooltipSpec, mono_font, with_rocky_tooltip,
};

/// Maximum characters for a shortened general web URL title before appending `…`.
const MAX_WEB_SHORT_TITLE_CHARS: usize = 36;
/// Maximum characters for a git subpath filename segment inside `repo · file`.
const MAX_GIT_SUBPATH_CHARS: usize = 24;
/// Monospace columns per line inside wide URL tooltips (`360px` card, `11px` Cascadia Mono).
pub(crate) const TOOLTIP_URL_WRAP_COLS: usize = 46;

/// Structural category of a formatted URL or repository locator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlKind {
    GitRepo {
        host: String,
        owner: String,
        repo: String,
    },
    GitPullRequest {
        host: String,
        owner: String,
        repo: String,
        number: String,
        is_mr: bool,
    },
    GitIssue {
        host: String,
        owner: String,
        repo: String,
        number: String,
    },
    GitCommit {
        host: String,
        owner: String,
        repo: String,
        sha_short: String,
    },
    GitPath {
        host: String,
        owner: String,
        repo: String,
        file_label: String,
    },
    Web {
        host: String,
    },
    LocalPath,
}

/// Formatted short title and full-target tooltip payload for a URL or repo locator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedTarget {
    /// Concise standalone title (e.g. `poggufanz/rocky`, `rocky #125`, `vercel.com / ...`).
    pub short_title: String,
    /// Compact repo-context title for sidebars and tags (e.g. `rocky`).
    pub compact_title: String,
    /// Contextual heading for the tooltip primary row (e.g. `poggufanz/rocky #125`).
    pub context_title: String,
    /// Full URL or local path shown in the monospace tooltip row.
    pub tooltip_url: String,
    /// Clickable `http(s)://` URL opened in the default browser, if applicable.
    pub open_url: Option<String>,
    /// Structural classification of the target.
    pub kind: UrlKind,
}

/// Resolved repository display label plus optional full URL/path tooltip target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoDisplay {
    pub label: String,
    pub context_title: String,
    pub tooltip_target: Option<String>,
    pub open_url: Option<String>,
}

/// Segment returned by [`split_inline_urls`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextPart<'a> {
    Plain(&'a str),
    Url(&'a str),
    /// Short backtick-wrapped span (`` `auditId` ``); the backticks themselves
    /// are consumed, only the inner text is carried.
    InlineCode(&'a str),
}

/// Segment returned by [`split_inline_urls_and_paths`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineTargetPart<'a> {
    Plain(&'a str),
    Url(&'a str),
    Path(&'a str),
    /// Short backtick-wrapped span (`` `auditId` ``); the backticks themselves
    /// are consumed, only the inner text is carried.
    InlineCode(&'a str),
}

/// Text styling options for [`inline_url_or_path_text`].
#[derive(Clone, Copy)]
pub(crate) struct InlineTextStyle {
    pub size_px: f32,
    pub color: u32,
    pub weight: FontWeight,
    pub line_height: Option<f32>,
    pub italic: bool,
}

impl InlineTextStyle {
    pub(crate) fn body(size_px: f32, color: u32) -> Self {
        Self {
            size_px,
            color,
            weight: FontWeight::NORMAL,
            line_height: None,
            italic: false,
        }
    }

    pub(crate) fn medium(size_px: f32, color: u32) -> Self {
        Self {
            size_px,
            color,
            weight: FontWeight::MEDIUM,
            line_height: None,
            italic: false,
        }
    }

    pub(crate) fn with_line_height(mut self, lh: f32) -> Self {
        self.line_height = Some(lh);
        self
    }

    pub(crate) fn with_italic(mut self, italic: bool) -> Self {
        self.italic = italic;
        self
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    if max_chars <= 1 {
        return "\u{2026}".to_string();
    }
    let head: String = text.chars().take(max_chars - 1).collect();
    format!("{}\u{2026}", head.trim_end())
}

fn strip_git_suffix(name: &str) -> &str {
    name.strip_suffix(".git")
        .or_else(|| name.strip_suffix(".GIT"))
        .unwrap_or(name)
}

fn is_known_git_host(host: &str) -> bool {
    matches!(
        host,
        "github.com" | "gitlab.com" | "bitbucket.org" | "codeberg.org"
    )
}

fn is_localhost_or_ip(host_only: &str) -> bool {
    host_only.eq_ignore_ascii_case("localhost")
        || host_only == "127.0.0.1"
        || host_only == "0.0.0.0"
        || host_only == "[::1]"
        || host_only == "::1"
}

fn split_authority_and_path(without_scheme: &str) -> (&str, &str) {
    match without_scheme.find(['/', '?', '#']) {
        Some(idx) => (&without_scheme[..idx], &without_scheme[idx..]),
        None => (without_scheme, ""),
    }
}

fn strip_query_and_fragment(path: &str) -> &str {
    match path.find(['?', '#']) {
        Some(idx) => &path[..idx],
        None => path,
    }
}

fn strip_userinfo(authority: &str) -> &str {
    authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
}

fn normalize_host(authority: &str) -> (String, String) {
    let host_port = strip_userinfo(authority).trim();
    let lower = host_port.to_ascii_lowercase();
    let stripped = lower.strip_prefix("www.").unwrap_or(&lower);
    let host_only = if stripped.starts_with('[') {
        stripped.find(']').map_or(stripped, |end| &stripped[..=end])
    } else {
        stripped.split_once(':').map_or(stripped, |(host, _)| host)
    };
    (stripped.to_string(), host_only.to_string())
}

fn format_git_segments(
    host: &str,
    owner: &str,
    repo_raw: &str,
    rest: &[&str],
    tooltip_url: String,
    open_url: Option<String>,
) -> FormattedTarget {
    let repo = strip_git_suffix(repo_raw);
    let full_repo = format!("{owner}/{repo}");

    // GitLab inserts `-` before resource segments (`/-/merge_requests/18`, `/-/blob/main/...`).
    let rest = if rest.first() == Some(&"-") {
        &rest[1..]
    } else {
        rest
    };

    if rest.is_empty() {
        return FormattedTarget {
            short_title: full_repo.clone(),
            compact_title: repo.to_string(),
            context_title: full_repo,
            tooltip_url,
            open_url,
            kind: UrlKind::GitRepo {
                host: host.to_string(),
                owner: owner.to_string(),
                repo: repo.to_string(),
            },
        };
    }

    match rest[0] {
        "pull" | "pulls" | "pull-requests" if rest.get(1).is_some_and(|n| is_digits(n)) => {
            let number = rest[1];
            return FormattedTarget {
                short_title: format!("{repo} #{number}"),
                compact_title: format!("{repo} #{number}"),
                context_title: format!("{full_repo} #{number}"),
                tooltip_url,
                open_url,
                kind: UrlKind::GitPullRequest {
                    host: host.to_string(),
                    owner: owner.to_string(),
                    repo: repo.to_string(),
                    number: number.to_string(),
                    is_mr: false,
                },
            };
        }
        "merge_requests" if rest.get(1).is_some_and(|n| is_digits(n)) => {
            let number = rest[1];
            return FormattedTarget {
                short_title: format!("{repo} !{number}"),
                compact_title: format!("{repo} !{number}"),
                context_title: format!("{full_repo} !{number}"),
                tooltip_url,
                open_url,
                kind: UrlKind::GitPullRequest {
                    host: host.to_string(),
                    owner: owner.to_string(),
                    repo: repo.to_string(),
                    number: number.to_string(),
                    is_mr: true,
                },
            };
        }
        "issues" | "issue" if rest.get(1).is_some_and(|n| is_digits(n)) => {
            let number = rest[1];
            return FormattedTarget {
                short_title: format!("{repo} #{number}"),
                compact_title: format!("{repo} #{number}"),
                context_title: format!("{full_repo} #{number}"),
                tooltip_url,
                open_url,
                kind: UrlKind::GitIssue {
                    host: host.to_string(),
                    owner: owner.to_string(),
                    repo: repo.to_string(),
                    number: number.to_string(),
                },
            };
        }
        "commit" | "commits" if rest.get(1).is_some_and(|sha| is_commit_sha(sha)) => {
            let sha_short: String = rest[1].chars().take(7).collect();
            return FormattedTarget {
                short_title: format!("{repo} @ {sha_short}"),
                compact_title: format!("{repo} @ {sha_short}"),
                context_title: format!("{full_repo} @ {sha_short}"),
                tooltip_url,
                open_url,
                kind: UrlKind::GitCommit {
                    host: host.to_string(),
                    owner: owner.to_string(),
                    repo: repo.to_string(),
                    sha_short,
                },
            };
        }
        "blob" | "tree" | "src" | "raw" if rest.len() >= 3 => {
            let file_label = truncate_chars(rest[rest.len() - 1], MAX_GIT_SUBPATH_CHARS);
            return FormattedTarget {
                short_title: format!("{repo} \u{00b7} {file_label}"),
                compact_title: format!("{repo} \u{00b7} {file_label}"),
                context_title: format!("{full_repo} \u{00b7} {file_label}"),
                tooltip_url,
                open_url,
                kind: UrlKind::GitPath {
                    host: host.to_string(),
                    owner: owner.to_string(),
                    repo: repo.to_string(),
                    file_label,
                },
            };
        }
        _ => {}
    }

    let last = truncate_chars(rest[rest.len() - 1], MAX_GIT_SUBPATH_CHARS);
    FormattedTarget {
        short_title: format!("{repo} \u{00b7} {last}"),
        compact_title: format!("{repo} \u{00b7} {last}"),
        context_title: format!("{full_repo} \u{00b7} {last}"),
        tooltip_url,
        open_url,
        kind: UrlKind::GitPath {
            host: host.to_string(),
            owner: owner.to_string(),
            repo: repo.to_string(),
            file_label: last,
        },
    }
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_commit_sha(s: &str) -> bool {
    s.len() >= 7 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parses an SCP-style (`git@host:owner/repo.git`) or `ssh://git@host/owner/repo.git` URL.
fn parse_git_ssh_url(raw: &str) -> Option<FormattedTarget> {
    let trimmed = raw.trim();
    let (host_raw, path_raw) = if let Some(rest) = trimmed.strip_prefix("ssh://") {
        let (authority, path) = split_authority_and_path(rest);
        let (_, host_only) = normalize_host(authority);
        if host_only.is_empty() {
            return None;
        }
        (host_only, path)
    } else if let Some(rest) = trimmed.strip_prefix("git@") {
        let (host, path) = rest.split_once(':')?;
        let host = host.trim().to_ascii_lowercase();
        if host.is_empty() || host.contains('/') || host.contains(char::is_whitespace) {
            return None;
        }
        (host, path)
    } else {
        return None;
    };

    let clean_path = strip_query_and_fragment(path_raw);
    let segments: Vec<&str> = clean_path.split('/').filter(|s| !s.is_empty()).collect();
    if segments.len() < 2 {
        return None;
    }
    let repo_idx = segments.len() - 1;
    let owner = segments[..repo_idx].join("/");
    let repo_clean = strip_git_suffix(segments[repo_idx]);
    if owner.is_empty() || repo_clean.is_empty() {
        return None;
    }
    let normalized_https = format!("https://{host_raw}/{owner}/{repo_clean}");
    let open_url = is_known_git_host(&host_raw).then(|| normalized_https.clone());
    Some(format_git_segments(
        &host_raw,
        &owner,
        repo_clean,
        &[],
        normalized_https,
        open_url,
    ))
}

/// Formats an `http://`, `https://`, `git@...`, or `ssh://...` URL into a concise
/// t3code/Orca-style short title plus full-URL tooltip payload.
pub fn format_url(raw: &str) -> Option<FormattedTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(ssh) = parse_git_ssh_url(trimmed) {
        return Some(ssh);
    }

    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    let (authority, path_and_tail) = split_authority_and_path(without_scheme);
    let (host_display, host_only) = normalize_host(authority);
    if host_only.is_empty() || host_only.contains(char::is_whitespace) {
        return None;
    }

    let clean_path = strip_query_and_fragment(path_and_tail);
    let segments: Vec<&str> = clean_path.split('/').filter(|s| !s.is_empty()).collect();

    if is_known_git_host(&host_only) && segments.len() >= 2 {
        // GitLab supports nested groups before `/-/` (e.g. `org/sub/repo/-/merge_requests/18`).
        if host_only == "gitlab.com"
            && let Some(dash_pos) = segments.iter().position(|s| *s == "-")
            && dash_pos >= 2
        {
            let owner = segments[..dash_pos - 1].join("/");
            let repo = segments[dash_pos - 1];
            return Some(format_git_segments(
                &host_only,
                &owner,
                repo,
                &segments[dash_pos..],
                trimmed.to_string(),
                Some(trimmed.to_string()),
            ));
        }
        return Some(format_git_segments(
            &host_only,
            segments[0],
            segments[1],
            &segments[2..],
            trimmed.to_string(),
            Some(trimmed.to_string()),
        ));
    }

    if is_localhost_or_ip(&host_only) {
        let joined = if segments.is_empty() {
            host_display.clone()
        } else {
            format!("{host_display}/{}", segments.join("/"))
        };
        let short = truncate_chars(&joined, MAX_WEB_SHORT_TITLE_CHARS);
        return Some(FormattedTarget {
            short_title: short.clone(),
            compact_title: short,
            context_title: host_display.clone(),
            tooltip_url: trimmed.to_string(),
            open_url: Some(trimmed.to_string()),
            kind: UrlKind::Web { host: host_display },
        });
    }

    let short = if let Some(last) = segments.last() {
        truncate_chars(
            &format!("{host_display} / {last}"),
            MAX_WEB_SHORT_TITLE_CHARS,
        )
    } else {
        truncate_chars(&host_display, MAX_WEB_SHORT_TITLE_CHARS)
    };

    Some(FormattedTarget {
        short_title: short.clone(),
        compact_title: short,
        context_title: host_display.clone(),
        tooltip_url: trimmed.to_string(),
        open_url: Some(trimmed.to_string()),
        kind: UrlKind::Web { host: host_display },
    })
}

/// Formats a local repository or workspace path (`C:\...`, `/Users/...`, `file:///...`)
/// into its clean final project folder name with the full path in `tooltip_url`.
pub fn format_local_repo_path(raw: &str) -> Option<FormattedTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed
        .strip_prefix("file:///")
        .or_else(|| trimmed.strip_prefix("file://"))
        .or_else(|| trimmed.strip_prefix("folder:"))
        .unwrap_or(trimmed);
    let clean = strip_query_and_fragment(normalized).trim_end_matches(['/', '\\']);
    let seg = clean.split(['/', '\\']).rfind(|s| !s.is_empty())?;
    let bytes = seg.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return None;
    }
    let name = strip_git_suffix(seg).trim();
    if name.is_empty() {
        return None;
    }
    let tooltip_url = trimmed
        .strip_prefix("folder:")
        .unwrap_or(trimmed)
        .to_string();
    Some(FormattedTarget {
        short_title: name.to_string(),
        compact_title: name.to_string(),
        context_title: name.to_string(),
        tooltip_url,
        open_url: None,
        kind: UrlKind::LocalPath,
    })
}

/// Formats any URL or local repository path into a [`FormattedTarget`].
pub fn format_url_or_path(raw: &str) -> Option<FormattedTarget> {
    format_url(raw).or_else(|| format_local_repo_path(raw))
}

fn is_windows_drive_segment(seg: &str) -> bool {
    let bytes = seg.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn is_hex_or_uuid_segment(seg: &str) -> bool {
    let hex_count = seg.bytes().filter(|b| b.is_ascii_hexdigit()).count();
    let only_hex_dash = seg
        .bytes()
        .all(|b| b.is_ascii_hexdigit() || b == b'-' || b == b'_');
    only_hex_dash && hex_count >= 12
}

fn is_noise_parent_segment(seg: &str) -> bool {
    let lower = seg.to_ascii_lowercase();
    lower.is_empty()
        || matches!(
            lower.as_str(),
            "." | ".."
                | "~"
                | "users"
                | "home"
                | "tmp"
                | "temp"
                | "var"
                | "opt"
                | "appdata"
                | "local"
                | "roaming"
                | "scratchpad"
                | "claude"
                | "workspaces"
                | "work"
        )
        || is_windows_drive_segment(seg)
        || is_hex_or_uuid_segment(seg)
}

fn is_user_home_root_segment(segments: &[&str], idx: usize) -> bool {
    idx > 0
        && matches!(
            segments[idx - 1].to_ascii_lowercase().as_str(),
            "users" | "home"
        )
}

fn normalized_local_path_segments(raw: &str) -> Option<(Vec<&str>, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed
        .strip_prefix("file:///")
        .or_else(|| trimmed.strip_prefix("file://"))
        .or_else(|| trimmed.strip_prefix("folder:"))
        .unwrap_or(trimmed);
    let clean = strip_query_and_fragment(normalized).trim_end_matches(['/', '\\']);
    let segments: Vec<&str> = clean.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    let leaf = *segments.last()?;
    if is_windows_drive_segment(leaf) || leaf == "~" {
        return None;
    }
    let tooltip_url = trimmed
        .strip_prefix("folder:")
        .unwrap_or(trimmed)
        .to_string();
    Some((segments, tooltip_url))
}

fn looks_like_file_leaf(leaf: &str) -> bool {
    let Some((stem, ext)) = leaf.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() || ext.is_empty() || ext.len() > 8 {
        return false;
    }
    let lower = ext.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "json"
            | "jsonc"
            | "toml"
            | "yaml"
            | "yml"
            | "js"
            | "mjs"
            | "cjs"
            | "ts"
            | "tsx"
            | "jsx"
            | "rs"
            | "py"
            | "sh"
            | "bash"
            | "zsh"
            | "ps1"
            | "cmd"
            | "bat"
            | "log"
            | "md"
            | "txt"
            | "db"
            | "sqlite"
            | "ini"
            | "cfg"
            | "conf"
            | "env"
            | "exe"
    )
}

fn is_generic_config_filename(leaf: &str) -> bool {
    matches!(
        leaf.to_ascii_lowercase().as_str(),
        "settings.json"
            | "config.json"
            | "config.toml"
            | "mcp.json"
            | "hooks.json"
            | "index.js"
            | "profile.ps1"
            | "microsoft.powershell_profile.ps1"
    )
}

/// Formats a Settings repository root path into a crisp short-title chip target
/// (e.g. `rocky-cli/rocky` when the parent adds useful context, or `fixture-repo`
/// when inside a temp/scratchpad/home root), keeping the exact full path in `tooltip_url`.
pub fn format_settings_repo_path(raw: &str) -> Option<FormattedTarget> {
    if let Some(url) = format_url(raw) {
        return Some(url);
    }
    let (segments, tooltip_url) = normalized_local_path_segments(raw)?;
    let leaf = strip_git_suffix(segments.last()?).trim();
    if leaf.is_empty() {
        return None;
    }
    let parent_idx = segments.len().checked_sub(2);
    let short_title = match parent_idx {
        Some(idx) => {
            let parent = segments[idx];
            let candidate = format!("{parent}/{leaf}");
            if !is_noise_parent_segment(parent)
                && !is_user_home_root_segment(&segments, idx)
                && !parent.eq_ignore_ascii_case(leaf)
                && candidate.chars().count() <= MAX_WEB_SHORT_TITLE_CHARS
            {
                candidate
            } else {
                leaf.to_string()
            }
        }
        None => leaf.to_string(),
    };
    Some(FormattedTarget {
        context_title: short_title.clone(),
        short_title,
        compact_title: leaf.to_string(),
        tooltip_url,
        open_url: None,
        kind: UrlKind::LocalPath,
    })
}

/// Lowercased leaf folder key used to detect duplicate worktree basenames under one repo.
pub fn worktree_basename_key(raw: &str) -> Option<String> {
    let (segments, _) = normalized_local_path_segments(raw)?;
    let leaf = strip_git_suffix(segments.last()?).trim();
    (!leaf.is_empty()).then(|| leaf.to_ascii_lowercase())
}

/// Formats an indented Settings worktree path into its clean worktree folder name
/// (e.g. `droid-adapter-remediation`, `benchmark-v5`, `rocky-desk-polish`), adding the
/// immediate parent (e.g. `.worktrees/benchmark-v5`) only when `disambiguate_parent` is true.
pub fn format_worktree_path(raw: &str, disambiguate_parent: bool) -> Option<FormattedTarget> {
    let (segments, tooltip_url) = normalized_local_path_segments(raw)?;
    let leaf = strip_git_suffix(segments.last()?).trim();
    if leaf.is_empty() {
        return None;
    }
    let parent = segments.len().checked_sub(2).map(|idx| segments[idx]);
    let disambiguated = if disambiguate_parent {
        parent
            .filter(|p| {
                !p.is_empty()
                    && *p != "~"
                    && !is_windows_drive_segment(p)
                    && !is_hex_or_uuid_segment(p)
            })
            .map(|p| format!("{p}/{leaf}"))
    } else {
        None
    };
    let short_title = disambiguated.unwrap_or_else(|| leaf.to_string());
    Some(FormattedTarget {
        context_title: short_title.clone(),
        short_title,
        compact_title: leaf.to_string(),
        tooltip_url,
        open_url: None,
        kind: UrlKind::LocalPath,
    })
}

/// Formats a local path embedded inside Settings notices, harness config paths, or
/// diagnostics into a compact short title with the exact full path in `tooltip_url`.
pub fn format_local_notice_path(raw: &str) -> Option<FormattedTarget> {
    let (segments, tooltip_url) = normalized_local_path_segments(raw)?;
    let leaf = strip_git_suffix(segments.last()?).trim();
    if leaf.is_empty() {
        return None;
    }
    let short_title = if is_generic_config_filename(leaf)
        && let Some(idx) = segments.len().checked_sub(2)
        && !is_noise_parent_segment(segments[idx])
        && !is_user_home_root_segment(&segments, idx)
    {
        format!("{}/{leaf}", segments[idx])
    } else {
        leaf.to_string()
    };
    Some(FormattedTarget {
        context_title: short_title.clone(),
        short_title,
        compact_title: leaf.to_string(),
        tooltip_url,
        open_url: None,
        kind: UrlKind::LocalPath,
    })
}

/// The one global compact display form for any path or URL: absolute/home/file
/// paths collapse to their leaf (plus parent for generic config files), long
/// relative paths keep the last two segments behind `…`, and URLs use the short
/// project titles, always preserving the exact original in `tooltip_url`.
pub fn compact_path_title(raw: &str) -> Option<FormattedTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(url) = format_url(trimmed) {
        return Some(url);
    }
    let bytes = trimmed.as_bytes();
    let is_absolute = trimmed.starts_with("file://")
        || trimmed.starts_with("folder:")
        || trimmed.starts_with("~/")
        || trimmed.starts_with("~\\")
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\'));
    if is_absolute {
        return format_local_notice_path(trimmed);
    }
    let clean = strip_query_and_fragment(trimmed).trim_end_matches(['/', '\\']);
    let segments: Vec<&str> = clean.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return None;
    }
    let leaf = strip_git_suffix(segments.last()?).trim();
    if leaf.is_empty() || leaf == "~" || is_windows_drive_segment(leaf) {
        return None;
    }
    let short_title = if segments.len() >= 3 {
        format!("\u{2026}/{}/{}", segments[segments.len() - 2], leaf)
    } else {
        let mut parts: Vec<&str> = segments[..segments.len() - 1].to_vec();
        parts.push(leaf);
        parts.join("/")
    };
    Some(FormattedTarget {
        context_title: short_title.clone(),
        compact_title: leaf.to_string(),
        short_title,
        tooltip_url: trimmed.to_string(),
        open_url: None,
        kind: UrlKind::LocalPath,
    })
}

fn looks_like_path_or_url(raw: &str) -> bool {
    let t = raw.trim();
    t.starts_with("http://")
        || t.starts_with("https://")
        || t.starts_with("ssh://")
        || t.starts_with("git@")
        || t.starts_with("file://")
        || t.contains('/')
        || t.contains('\\')
}

/// Resolves a repository's concise visible label and full-target tooltip metadata.
///
/// Prefers URL formatting when either `name` or `locator` is a URL, otherwise extracts
/// the clean project folder name while preserving the full path for hover tooltips.
pub fn format_repo_display(
    name: Option<&str>,
    locator: Option<&str>,
    disambiguate: bool,
) -> Option<RepoDisplay> {
    let name_clean = name.map(str::trim).filter(|s| !s.is_empty());
    let locator_clean = locator.map(str::trim).filter(|s| !s.is_empty());

    if let Some(n) = name_clean
        && let Some(formatted) = format_url(n)
    {
        let label = if disambiguate {
            formatted.short_title.clone()
        } else {
            formatted.compact_title.clone()
        };
        return Some(RepoDisplay {
            label,
            context_title: formatted.context_title,
            tooltip_target: Some(formatted.tooltip_url),
            open_url: formatted.open_url,
        });
    }

    if let Some(loc) = locator_clean
        && let Some(formatted) = format_url(loc)
    {
        let label = if disambiguate {
            formatted.short_title.clone()
        } else {
            formatted.compact_title.clone()
        };
        return Some(RepoDisplay {
            label,
            context_title: formatted.context_title,
            tooltip_target: Some(formatted.tooltip_url),
            open_url: formatted.open_url,
        });
    }

    let raw_label = if let Some(n) = name_clean {
        if looks_like_path_or_url(n) {
            format_local_repo_path(n).map(|f| f.compact_title)
        } else {
            Some(strip_git_suffix(n).to_string())
        }
    } else {
        locator_clean.and_then(|loc| format_local_repo_path(loc).map(|f| f.compact_title))
    }?;

    if raw_label.is_empty() {
        return None;
    }

    let tooltip_target = locator_clean
        .filter(|loc| !loc.starts_with("folder:") && looks_like_path_or_url(loc))
        .map(str::to_string)
        .or_else(|| {
            name_clean
                .filter(|n| looks_like_path_or_url(n))
                .map(str::to_string)
        })
        .filter(|target| target != &raw_label);

    Some(RepoDisplay {
        context_title: raw_label.clone(),
        label: raw_label,
        tooltip_target,
        open_url: None,
    })
}

/// Fast-path check for whether `text` may contain an inline URL.
pub fn contains_inline_url(text: &str) -> bool {
    text.contains("https://")
        || text.contains("http://")
        || text.contains("git@")
        || text.contains("ssh://")
}

fn is_url_boundary_before(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '(' | '[' | '{' | '<' | '"' | '\'' | '`' | ':' | ',' | ';' | '='
        )
}

/// End of the whitespace-delimited token at `start`. When the token opens right
/// after a quote/backtick, the matching quote ends it instead, so quoted paths
/// containing spaces (`"C:\Program Files\app.exe"`) stay one token.
fn raw_token_end(text: &str, start: usize) -> usize {
    let rest = &text[start..];
    let quote = (start > 0)
        .then(|| text[..start].chars().next_back())
        .flatten()
        .filter(|c| matches!(c, '"' | '\'' | '`'));
    if let Some(quote) = quote
        && let Some(rel) = rest.find(quote)
    {
        return start + rel;
    }
    rest.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`'))
        .map_or(text.len(), |rel| start + rel)
}

fn find_next_url_start(text: &str, from: usize) -> Option<usize> {
    let slice = &text[from..];
    let candidates = [
        slice.find("https://"),
        slice.find("http://"),
        slice.find("ssh://"),
        slice.find("git@"),
    ];
    candidates.into_iter().flatten().min().map(|rel| from + rel)
}

fn trim_trailing_url_punctuation(mut url: &str) -> &str {
    loop {
        let Some(last) = url.chars().last() else {
            break;
        };
        let should_trim = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' => true,
            ')' => {
                let opens = url.bytes().filter(|&b| b == b'(').count();
                let closes = url.bytes().filter(|&b| b == b')').count();
                closes > opens
            }
            ']' => {
                let opens = url.bytes().filter(|&b| b == b'[').count();
                let closes = url.bytes().filter(|&b| b == b']').count();
                closes > opens
            }
            '}' => {
                let opens = url.bytes().filter(|&b| b == b'{').count();
                let closes = url.bytes().filter(|&b| b == b'}').count();
                closes > opens
            }
            _ => false,
        };
        if !should_trim {
            break;
        }
        url = &url[..url.len() - last.len_utf8()];
    }
    url
}

/// Maximum characters inside a backtick span still rendered as inline code.
const INLINE_CODE_MAX_CHARS: usize = 48;

/// Whether `text` holds at least one paired single-backtick span.
pub fn contains_backticked_span(text: &str) -> bool {
    let Some(open) = text.find('`') else {
        return false;
    };
    text[open + 1..].contains('`')
}

/// Splits one plain run into plain and inline-code segments. A span is inline
/// code when its backtick pair encloses short, single-line, non-empty text;
/// unmatched or over-long backticks stay plain prose.
fn push_text_parts<'a>(parts: &mut Vec<TextPart<'a>>, text: &'a str) {
    let mut rest = text;
    loop {
        let Some(open_rel) = rest.find('`') else {
            if !rest.is_empty() {
                parts.push(TextPart::Plain(rest));
            }
            return;
        };
        let after_open = &rest[open_rel + 1..];
        let Some(close_rel) = after_open.find('`') else {
            parts.push(TextPart::Plain(rest));
            return;
        };
        let inner = &after_open[..close_rel];
        let inner_chars = inner.chars().count();
        if inner.is_empty() || inner_chars > INLINE_CODE_MAX_CHARS || inner.contains(['\n', '\r']) {
            // Not a code span: keep through the opening backtick as plain and
            // rescan after it so a later pair can still match.
            parts.push(TextPart::Plain(&rest[..=open_rel]));
            rest = after_open;
            continue;
        }
        if open_rel > 0 {
            parts.push(TextPart::Plain(&rest[..open_rel]));
        }
        parts.push(TextPart::InlineCode(inner));
        rest = &after_open[close_rel + 1..];
    }
}

/// Splits one plain run into plain and inline-code segments (path-aware twin
/// of [`push_text_parts`]).
fn push_inline_target_parts<'a>(parts: &mut Vec<InlineTargetPart<'a>>, text: &'a str) {
    let mut rest = text;
    loop {
        let Some(open_rel) = rest.find('`') else {
            if !rest.is_empty() {
                parts.push(InlineTargetPart::Plain(rest));
            }
            return;
        };
        let after_open = &rest[open_rel + 1..];
        let Some(close_rel) = after_open.find('`') else {
            parts.push(InlineTargetPart::Plain(rest));
            return;
        };
        let inner = &after_open[..close_rel];
        let inner_chars = inner.chars().count();
        if inner.is_empty() || inner_chars > INLINE_CODE_MAX_CHARS || inner.contains(['\n', '\r']) {
            parts.push(InlineTargetPart::Plain(&rest[..=open_rel]));
            rest = after_open;
            continue;
        }
        if open_rel > 0 {
            parts.push(InlineTargetPart::Plain(&rest[..open_rel]));
        }
        parts.push(InlineTargetPart::InlineCode(inner));
        rest = &after_open[close_rel + 1..];
    }
}

/// Splits `text` into plain prose runs and inline URLs, keeping trailing punctuation
/// like `.`, `,`, `)`, `]`, `;`, `:`, `'`, `"` outside the URL span. A URL wrapped
/// in a backtick pair consumes both backticks, and other short backtick spans become
/// [`TextPart::InlineCode`] segments without their backticks.
pub fn split_inline_urls(text: &str) -> Vec<TextPart<'_>> {
    if !contains_inline_url(text) {
        if text.is_empty() {
            return Vec::new();
        }
        let mut parts = Vec::new();
        push_text_parts(&mut parts, text);
        return parts;
    }

    let mut parts = Vec::new();
    let mut cursor = 0usize;
    let mut search_from = 0usize;

    while let Some(start) = find_next_url_start(text, search_from) {
        let boundary_ok = start == 0
            || text[..start]
                .chars()
                .next_back()
                .is_some_and(is_url_boundary_before);
        if !boundary_ok {
            search_from = start + 1;
            while search_from < text.len() && !text.is_char_boundary(search_from) {
                search_from += 1;
            }
            continue;
        }

        let rest = &text[start..];
        let raw_end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`'))
            .unwrap_or(rest.len());
        let candidate = trim_trailing_url_punctuation(&rest[..raw_end]);
        if !candidate.is_empty() && format_url(candidate).is_some() {
            // Consume an enclosing backtick pair so no stray '`' hugs the chip.
            let plain_end = if start > cursor && text.as_bytes().get(start - 1) == Some(&b'`') {
                start - 1
            } else {
                start
            };
            if plain_end > cursor {
                push_text_parts(&mut parts, &text[cursor..plain_end]);
            }
            parts.push(TextPart::Url(candidate));
            cursor = start + candidate.len();
            if text.as_bytes().get(cursor) == Some(&b'`') && plain_end != start {
                cursor += 1;
            }
            search_from = cursor;
        } else {
            search_from = start + raw_end.max(1);
            while search_from < text.len() && !text.is_char_boundary(search_from) {
                search_from += 1;
            }
        }
    }

    if cursor < text.len() {
        push_text_parts(&mut parts, &text[cursor..]);
    }
    parts
}

fn find_next_local_path_start(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = from;
    while i < bytes.len() {
        let boundary_ok = i == 0
            || text[..i]
                .chars()
                .next_back()
                .is_some_and(is_url_boundary_before);
        if boundary_ok {
            let rest = &text[i..];
            // `file://` URI
            if rest.starts_with("file://") {
                return Some(i);
            }
            // Windows drive path: `c:/...` or `C:\...`
            if bytes.len().saturating_sub(i) >= 3
                && bytes[i].is_ascii_alphabetic()
                && bytes[i + 1] == b':'
                && matches!(bytes[i + 2], b'/' | b'\\')
            {
                return Some(i);
            }
            // Home-prefixed path: `~/...` or `~\...`
            if bytes.len().saturating_sub(i) >= 3
                && bytes[i] == b'~'
                && matches!(bytes[i + 1], b'/' | b'\\')
                && !bytes[i + 2].is_ascii_whitespace()
            {
                return Some(i);
            }
            // POSIX absolute path with at least two segments: `/seg1/seg2...`
            if bytes[i] == b'/'
                && bytes.len().saturating_sub(i) >= 4
                && matches!(
                    bytes[i + 1],
                    b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'_' | b'-'
                )
            {
                let end = raw_token_end(text, i);
                let token = trim_trailing_url_punctuation(&text[i..end]);
                if token.len() > 1 && token[1..].contains('/') && !token.starts_with("//") {
                    return Some(i);
                }
            }
            // Relative multi-segment file path: `a/b/c.rs` (3+ segments, file leaf).
            // Single-slash prose (`and/or`, `24/7`) never qualifies.
            if matches!(
                bytes[i],
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'_' | b'-'
            ) {
                let window_end = text.floor_char_boundary((i + 64).min(text.len()));
                if text[i..window_end].contains(['/', '\\']) {
                    let end = raw_token_end(text, i);
                    let token = trim_trailing_url_punctuation(&text[i..end]);
                    let segs: Vec<&str> =
                        token.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
                    // `--flag=value` prefixes must not swallow the path after `=`.
                    if segs.len() >= 3
                        && !token.contains('=')
                        && segs.first().is_some_and(|first| {
                            first.chars().next().is_some_and(|c| {
                                c.is_ascii_alphanumeric() || matches!(c, '.' | '_')
                            })
                        })
                        && segs.last().is_some_and(|leaf| looks_like_file_leaf(leaf))
                    {
                        return Some(i);
                    }
                }
            }
        }
        i += 1;
        while i < text.len() && !text.is_char_boundary(i) {
            i += 1;
        }
    }
    None
}

/// Fast-path check for whether `text` may contain an inline URL or local absolute/home path.
pub fn contains_inline_url_or_path(text: &str) -> bool {
    contains_inline_url(text) || find_next_local_path_start(text, 0).is_some()
}

/// Splits `text` into plain prose runs, inline URLs, and inline local absolute/home paths
/// (`c:/...`, `C:\...`, `~/...`, `/Users/...`, `file://...`), preserving trailing sentence
/// punctuation outside the chip span.
pub fn split_inline_urls_and_paths(text: &str) -> Vec<InlineTargetPart<'_>> {
    if !contains_inline_url_or_path(text) {
        if text.is_empty() {
            return Vec::new();
        }
        let mut parts = Vec::new();
        push_inline_target_parts(&mut parts, text);
        return parts;
    }

    let mut parts = Vec::new();
    let mut cursor = 0usize;
    let mut search_from = 0usize;

    loop {
        let next_url = find_next_url_start(text, search_from);
        let next_path = find_next_local_path_start(text, search_from);
        let (start, is_url) = match (next_url, next_path) {
            (Some(u), Some(p)) if u <= p => (u, true),
            (Some(u), None) => (u, true),
            (_, Some(p)) => (p, false),
            (None, None) => break,
        };

        let boundary_ok = start == 0
            || text[..start]
                .chars()
                .next_back()
                .is_some_and(is_url_boundary_before);
        if !boundary_ok {
            search_from = start + 1;
            while search_from < text.len() && !text.is_char_boundary(search_from) {
                search_from += 1;
            }
            continue;
        }

        let raw_end = raw_token_end(text, start) - start;
        let candidate = trim_trailing_url_punctuation(&text[start..start + raw_end]);
        let matched = if is_url {
            (!candidate.is_empty() && format_url(candidate).is_some())
                .then_some(InlineTargetPart::Url(candidate))
        } else {
            (!candidate.is_empty()
                && candidate.contains(['/', '\\'])
                && compact_path_title(candidate).is_some())
            .then_some(InlineTargetPart::Path(candidate))
        };

        if let Some(part) = matched {
            // Consume an enclosing backtick pair so no stray '`' hugs the chip.
            let plain_end = if start > cursor && text.as_bytes().get(start - 1) == Some(&b'`') {
                start - 1
            } else {
                start
            };
            if plain_end > cursor {
                push_inline_target_parts(&mut parts, &text[cursor..plain_end]);
            }
            parts.push(part);
            cursor = start + candidate.len();
            if text.as_bytes().get(cursor) == Some(&b'`') && plain_end != start {
                cursor += 1;
            }
            search_from = cursor;
        } else {
            search_from = start + raw_end.max(1);
            while search_from < text.len() && !text.is_char_boundary(search_from) {
                search_from += 1;
            }
        }
    }

    if cursor < text.len() {
        push_inline_target_parts(&mut parts, &text[cursor..]);
    }
    parts
}

/// Like [`split_inline_urls_and_paths`], but also recognizes an exact `known_path` verbatim
/// even when the path contains spaces (e.g. `C:/Program Files/My Repo`).
pub fn split_inline_urls_and_paths_with_known<'a>(
    text: &'a str,
    known_path: Option<&str>,
) -> Vec<InlineTargetPart<'a>> {
    let Some(known) = known_path
        .map(str::trim)
        .filter(|p| !p.is_empty() && format_local_notice_path(p).is_some())
    else {
        return split_inline_urls_and_paths(text);
    };
    let Some(pos) = text.find(known) else {
        return split_inline_urls_and_paths(text);
    };
    let mut parts = Vec::new();
    let before = &text[..pos];
    if !before.is_empty() {
        parts.extend(split_inline_urls_and_paths(before));
    }
    parts.push(InlineTargetPart::Path(&text[pos..pos + known.len()]));
    let after = &text[pos + known.len()..];
    if !after.is_empty() {
        parts.extend(split_inline_urls_and_paths_with_known(after, Some(known)));
    }
    parts
}

/// Replaces inline URLs in a single-line string with their short titles and returns
/// all extracted [`FormattedTarget`]s so callers can attach a full-URL tooltip.
pub fn shorten_inline_urls_text(text: &str) -> (String, Vec<FormattedTarget>) {
    if !contains_inline_url(text) && !contains_backticked_span(text) {
        return (text.to_string(), Vec::new());
    }
    let mut out = String::with_capacity(text.len());
    let mut targets = Vec::new();
    for part in split_inline_urls(text) {
        match part {
            TextPart::Plain(s) | TextPart::InlineCode(s) => out.push_str(s),
            TextPart::Url(raw) => {
                if let Some(target) = format_url(raw) {
                    out.push_str(&target.short_title);
                    targets.push(target);
                } else {
                    out.push_str(raw);
                }
            }
        }
    }
    (out, targets)
}

/// Replaces every inline URL or embedded local path in a single-line string with its
/// [`compact_path_title`] form and returns the shortened targets (only where the
/// display form differs) so callers can attach full-target copyable tooltips.
/// Non-path prose is preserved byte-for-byte.
pub fn shorten_inline_targets_text(text: &str) -> (String, Vec<FormattedTarget>) {
    if !contains_inline_url_or_path(text) && !contains_backticked_span(text) {
        return (text.to_string(), Vec::new());
    }
    let mut out = String::with_capacity(text.len());
    let mut targets = Vec::new();
    for part in split_inline_urls_and_paths(text) {
        match part {
            InlineTargetPart::Plain(s) | InlineTargetPart::InlineCode(s) => out.push_str(s),
            InlineTargetPart::Url(raw) => {
                if let Some(target) = format_url(raw) {
                    out.push_str(&target.short_title);
                    targets.push(target);
                } else {
                    out.push_str(raw);
                }
            }
            InlineTargetPart::Path(raw) => {
                if let Some(target) = compact_path_title(raw) {
                    out.push_str(&target.short_title);
                    if target.tooltip_url != target.short_title {
                        targets.push(target);
                    }
                } else {
                    out.push_str(raw);
                }
            }
        }
    }
    (out, targets)
}

/// Wraps a long unbroken URL or path into newline-delimited lines of at most `max_cols`
/// characters, preferring breaks after `/`, `?`, `&`, `#`, `-`, `_`, `.`, or `\`, so
/// monospace tooltips wrap crisply without horizontal clipping or dropping characters.
pub fn wrap_url_for_tooltip(url: &str, max_cols: usize) -> String {
    let max_cols = max_cols.max(12);
    if url.chars().count() <= max_cols {
        return url.to_string();
    }

    let chars: Vec<char> = url.chars().collect();
    let mut lines: Vec<String> = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        let remaining = chars.len() - start;
        if remaining <= max_cols {
            lines.push(chars[start..].iter().collect());
            break;
        }
        let end = start + max_cols;
        let min_break = start + (max_cols / 3).max(1);
        let split_at = (min_break..end)
            .rev()
            .find(|&idx| {
                matches!(
                    chars[idx - 1],
                    '/' | '\\' | '?' | '&' | '#' | '-' | '_' | '.' | '=' | ':'
                )
            })
            .unwrap_or(end);
        lines.push(chars[start..split_at].iter().collect());
        start = split_at;
    }
    lines.join("\n")
}

/// Localized secondary tooltip action label for clickable web links.
pub fn open_link_label(lang: UiLang) -> &'static str {
    workspace_text(lang, "Open link", "Buka tautan")
}

/// Builds an element-anchored [`TooltipSpec`] pointing to the exact full URL or path.
pub fn url_tooltip_spec(lang: UiLang, target: &FormattedTarget) -> TooltipSpec {
    let primary = if target.open_url.is_some() {
        format!(
            "{} \u{00b7} {}",
            target.context_title,
            open_link_label(lang)
        )
    } else {
        target.context_title.clone()
    };
    let wrapped = wrap_url_for_tooltip(&target.tooltip_url, TOOLTIP_URL_WRAP_COLS);
    TooltipSpec::from_rows(vec![
        TooltipRow::Text {
            text: primary,
            code: None,
        },
        TooltipRow::Mono(wrapped),
    ])
    .with_copy_target(target.tooltip_url.clone(), lang)
    .with_max_width(TOOLTIP_URL_MAX_W_PX)
}

/// Builds a [`TooltipSpec`] for a repository row/badge with optional full URL or path.
pub fn repo_tooltip_spec(
    title: impl Into<String>,
    full_target: Option<&str>,
    tone: crate::ui::tooltip::TooltipTone,
    lang: UiLang,
) -> TooltipSpec {
    let mut spec = TooltipSpec::text(title).with_tone(tone).with_lang(lang);
    if let Some(target) = full_target.filter(|t| !t.trim().is_empty()) {
        spec = spec
            .with_mono(wrap_url_for_tooltip(target, TOOLTIP_URL_WRAP_COLS))
            .with_copy_target(target.to_string(), lang)
            .with_max_width(TOOLTIP_URL_MAX_W_PX);
    }
    spec
}

fn chip_colors(theme: &ThemePalette) -> (u32, u32) {
    match theme.mode() {
        ThemeMode::Dark => (0x1A202C, 0x212836),
        ThemeMode::Light => (0xEEF3F9, 0xFFFFFF),
    }
}

/// Renders a t3code/Orca-style short project/repo title pill wrapped in an animated
/// `RockyTooltip` pointing to the full URL. Clickable `http(s)://` links open in the
/// default browser without triggering enclosing card/row click handlers.
pub(crate) fn url_chip(
    id: impl Into<SharedString>,
    theme: &'static ThemePalette,
    lang: UiLang,
    target: &FormattedTarget,
    placement: TooltipPlacement,
    size_px: f32,
) -> AnyElement {
    let id = id.into();
    let tooltip_id = SharedString::from(format!("{id}:tooltip"));
    let (bg_rest, bg_hover) = chip_colors(theme);
    let clickable = target.open_url.is_some();

    let mut chip = div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.0))
        .max_w_full()
        .px(px(6.0))
        .py(px(1.5))
        .rounded(px(5.0))
        .bg(rgb(bg_rest))
        .border_hairline()
        .border_color(theme.border_control_rest)
        .text_size(px(size_px))
        .font_weight(FontWeight::MEDIUM)
        .line_height(relative(1.3))
        .text_color(rgb(theme.text_primary));

    let icon_size = (size_px - 1.5).clamp(10.0, 12.0);
    if target.kind == UrlKind::LocalPath {
        let icon_path = if looks_like_file_leaf(&target.compact_title) {
            "icons/file.svg"
        } else {
            "icons/folder.svg"
        };
        chip = chip.child(
            svg()
                .path(icon_path)
                .size(px(icon_size))
                .flex_shrink_0()
                .text_color(rgb(theme.text_secondary)),
        );
    }

    chip = chip.child(
        div()
            .min_w_0()
            .whitespace_nowrap()
            .truncate()
            .child(target.short_title.clone()),
    );

    if clickable {
        chip = chip.child(
            svg()
                .path("icons/external-link.svg")
                .size(px(icon_size))
                .flex_shrink_0()
                .text_color(rgb(theme.text_secondary)),
        );
    }

    if let Some(open_url) = target.open_url.clone() {
        chip = chip
            .tab_index(0)
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(bg_hover)).border_color(theme.border_control_hover))
            .focus(move |s| theme.focus_style(s))
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.open_url(&open_url);
            });
    } else if target.kind == UrlKind::LocalPath {
        chip = chip.hover(move |s| s.bg(rgb(bg_hover)).border_color(theme.border_control_hover));
    }

    with_rocky_tooltip(
        tooltip_id,
        placement,
        theme,
        url_tooltip_spec(lang, target),
        chip,
    )
}

/// Renders prose text where inline URLs and local absolute/home paths (`c:/...`, `C:\...`,
/// `~/...`, `/Users/...`) become short-title chips with full-path animated Rocky tooltips.
pub(crate) fn inline_url_or_path_text(
    id_prefix: &str,
    theme: &'static ThemePalette,
    lang: UiLang,
    text: &str,
    style: InlineTextStyle,
) -> Div {
    inline_url_or_path_text_with_known(id_prefix, theme, lang, text, None, style)
}

/// Like [`inline_url_or_path_text`], with an optional known path hint so paths containing
/// spaces remain a single chip.
pub(crate) fn inline_url_or_path_text_with_known(
    id_prefix: &str,
    theme: &'static ThemePalette,
    lang: UiLang,
    text: &str,
    known_path: Option<&str>,
    style: InlineTextStyle,
) -> Div {
    let apply_text = |mut el: Div| {
        el = el
            .text_size(px(style.size_px))
            .font_weight(style.weight)
            .text_color(rgb(style.color));
        if let Some(lh) = style.line_height {
            el = el.line_height(relative(lh));
        }
        if style.italic {
            el = el.italic();
        }
        el
    };

    let has_known = known_path
        .map(str::trim)
        .is_some_and(|p| !p.is_empty() && text.contains(p));
    if !has_known && !contains_inline_url_or_path(text) && !contains_backticked_span(text) {
        return apply_text(div()).child(text.to_string());
    }

    let chip_size = (style.size_px - 1.0).clamp(11.0, 12.5);
    let mut block = div().flex().flex_col().gap(px(4.0)).min_w_0();
    let mut target_idx = 0usize;

    for raw_line in text.split('\n') {
        if raw_line.trim().is_empty() {
            block = block.child(div().h(px(6.0)));
            continue;
        }
        let parts = split_inline_urls_and_paths_with_known(raw_line, known_path);
        let has_target = parts.iter().any(|p| {
            matches!(
                p,
                InlineTargetPart::Url(_)
                    | InlineTargetPart::Path(_)
                    | InlineTargetPart::InlineCode(_)
            )
        });
        if !has_target {
            block = block.child(apply_text(div().min_w_0()).child(raw_line.to_string()));
            continue;
        }

        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .w_full()
            .min_w_0()
            .gap_x(px(4.5))
            .gap_y(px(3.0));
        for part in parts {
            match part {
                InlineTargetPart::Plain(plain) => {
                    for word in plain.split_whitespace() {
                        let token = if word.chars().count() <= 28 {
                            apply_text(div().flex_none().whitespace_nowrap())
                                .child(word.to_string())
                        } else {
                            apply_text(div().min_w_0().max_w_full()).child(word.to_string())
                        };
                        row = row.child(token);
                    }
                }
                InlineTargetPart::InlineCode(code) => {
                    row = row.child(
                        apply_text(
                            div()
                                .flex_none()
                                .whitespace_nowrap()
                                .px(px(4.0))
                                .rounded(px(4.0))
                                .bg(rgb(theme.bg_surface_hover))
                                .font_family(mono_font()),
                        )
                        .child(code.to_string()),
                    );
                }
                InlineTargetPart::Url(raw_url) => {
                    if let Some(target) = format_url(raw_url) {
                        let chip_id = SharedString::from(format!("{id_prefix}:url:{target_idx}"));
                        target_idx += 1;
                        row = row.child(url_chip(
                            chip_id,
                            theme,
                            lang,
                            &target,
                            TooltipPlacement::Top,
                            chip_size,
                        ));
                    } else {
                        row = row.child(
                            apply_text(div().min_w_0().max_w_full()).child(raw_url.to_string()),
                        );
                    }
                }
                InlineTargetPart::Path(raw_path) => {
                    if let Some(target) = compact_path_title(raw_path) {
                        let chip_id = SharedString::from(format!("{id_prefix}:path:{target_idx}"));
                        target_idx += 1;
                        row = row.child(url_chip(
                            chip_id,
                            theme,
                            lang,
                            &target,
                            TooltipPlacement::Top,
                            chip_size,
                        ));
                    } else {
                        row = row.child(
                            apply_text(div().min_w_0().max_w_full()).child(raw_path.to_string()),
                        );
                    }
                }
            }
        }
        block = block.child(row);
    }

    block
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_repo_https_and_ssh_format_to_short_project_titles() {
        let https = format_url("https://github.com/poggufanz/rocky").expect("github repo");
        assert_eq!(https.short_title, "poggufanz/rocky");
        assert_eq!(https.compact_title, "rocky");
        assert_eq!(https.tooltip_url, "https://github.com/poggufanz/rocky");
        assert_eq!(
            https.open_url.as_deref(),
            Some("https://github.com/poggufanz/rocky")
        );

        let ssh = format_url("git@github.com:poggufanz/rocky.git").expect("ssh repo");
        assert_eq!(ssh.short_title, "poggufanz/rocky");
        assert_eq!(ssh.compact_title, "rocky");
        assert_eq!(ssh.tooltip_url, "https://github.com/poggufanz/rocky");
        assert_eq!(
            ssh.open_url.as_deref(),
            Some("https://github.com/poggufanz/rocky")
        );

        let ssh_scheme =
            format_url("ssh://git@github.com/poggufanz/rocky.git").expect("ssh:// repo");
        assert_eq!(ssh_scheme.short_title, "poggufanz/rocky");
        assert_eq!(ssh_scheme.compact_title, "rocky");
        assert_eq!(ssh_scheme.tooltip_url, "https://github.com/poggufanz/rocky");
    }

    #[test]
    fn github_pr_issue_commit_and_blob_format_concisely() {
        let pr = format_url("https://github.com/poggufanz/rocky/pull/125").expect("pr");
        assert_eq!(pr.short_title, "rocky #125");
        assert_eq!(pr.context_title, "poggufanz/rocky #125");
        assert_eq!(
            pr.tooltip_url,
            "https://github.com/poggufanz/rocky/pull/125"
        );

        let issue = format_url("https://github.com/poggufanz/rocky/issues/7").expect("issue");
        assert_eq!(issue.short_title, "rocky #7");
        assert_eq!(issue.context_title, "poggufanz/rocky #7");

        let commit =
            format_url("https://github.com/poggufanz/rocky/commit/0a7bb4e9991234").expect("commit");
        assert_eq!(commit.short_title, "rocky @ 0a7bb4e");
        assert_eq!(commit.context_title, "poggufanz/rocky @ 0a7bb4e");

        let blob = format_url(
            "https://github.com/poggufanz/rocky/blob/main/crates/rocky-desk/src/ui/tooltip.rs",
        )
        .expect("blob");
        assert_eq!(blob.short_title, "rocky \u{00b7} tooltip.rs");
        assert_eq!(
            blob.tooltip_url,
            "https://github.com/poggufanz/rocky/blob/main/crates/rocky-desk/src/ui/tooltip.rs"
        );
    }

    #[test]
    fn gitlab_merge_request_and_nested_group_format_cleanly() {
        let mr = format_url("https://gitlab.com/acme/tools/rocky/-/merge_requests/18").expect("mr");
        assert_eq!(mr.short_title, "rocky !18");
        assert_eq!(mr.context_title, "acme/tools/rocky !18");
        assert_eq!(
            mr.tooltip_url,
            "https://gitlab.com/acme/tools/rocky/-/merge_requests/18"
        );
    }

    #[test]
    fn general_web_and_localhost_urls_strip_noise_and_keep_full_tooltip_url() {
        let root = format_url("https://www.roadmap.sh/").expect("root");
        assert_eq!(root.short_title, "roadmap.sh");
        assert_eq!(root.tooltip_url, "https://www.roadmap.sh/");

        let article =
            format_url("https://vercel.com/blog/design-engineering-at-vercel?utm_source=feed#top")
                .expect("article");
        assert!(
            article
                .short_title
                .starts_with("vercel.com / design-engineering")
        );
        assert!(!article.short_title.contains('?'));
        assert!(!article.short_title.contains('#'));
        assert!(article.short_title.chars().count() <= MAX_WEB_SHORT_TITLE_CHARS);
        assert_eq!(
            article.tooltip_url,
            "https://vercel.com/blog/design-engineering-at-vercel?utm_source=feed#top"
        );

        let local = format_url("http://localhost:3000/dashboard?tab=1").expect("localhost");
        assert_eq!(local.short_title, "localhost:3000/dashboard");
        assert_eq!(local.tooltip_url, "http://localhost:3000/dashboard?tab=1");
    }

    #[test]
    fn local_windows_posix_and_file_paths_extract_clean_folder_name() {
        let win = format_local_repo_path(r"C:\SharredData\project\rocky-cli\rocky").expect("win");
        assert_eq!(win.short_title, "rocky");
        assert_eq!(win.tooltip_url, r"C:\SharredData\project\rocky-cli\rocky");
        assert_eq!(win.open_url, None);

        let posix = format_local_repo_path("/Users/faiq/work/swe-ui-ux/").expect("posix");
        assert_eq!(posix.short_title, "swe-ui-ux");

        let file_uri = format_local_repo_path("file:///C:/Users/faiq/rocky.git").expect("file");
        assert_eq!(file_uri.short_title, "rocky");

        assert!(format_local_repo_path("C:\\").is_none());
        assert!(format_local_repo_path("   ").is_none());
    }

    #[test]
    fn repo_display_handles_urls_paths_and_unknown_fallback() {
        let url_repo = format_repo_display(Some("https://github.com/poggufanz/rocky"), None, false)
            .expect("url repo");
        assert_eq!(url_repo.label, "rocky");
        assert_eq!(
            url_repo.tooltip_target.as_deref(),
            Some("https://github.com/poggufanz/rocky")
        );

        let disambig = format_repo_display(Some("https://github.com/poggufanz/rocky"), None, true)
            .expect("disambiguated");
        assert_eq!(disambig.label, "poggufanz/rocky");

        let local = format_repo_display(
            Some("rocky"),
            Some(r"C:\SharredData\project\rocky-cli\rocky"),
            false,
        )
        .expect("local");
        assert_eq!(local.label, "rocky");
        assert_eq!(
            local.tooltip_target.as_deref(),
            Some(r"C:\SharredData\project\rocky-cli\rocky")
        );

        let unknown = format_repo_display(None, Some(""), false);
        assert!(unknown.is_none());
    }

    #[test]
    fn split_inline_urls_preserves_trailing_punctuation_and_balanced_parens() {
        let parts = split_inline_urls(
            "Check (https://github.com/poggufanz/rocky). Also see https://en.wikipedia.org/wiki/Rust_(programming_language), ok?",
        );
        assert_eq!(
            parts,
            vec![
                TextPart::Plain("Check ("),
                TextPart::Url("https://github.com/poggufanz/rocky"),
                TextPart::Plain("). Also see "),
                TextPart::Url("https://en.wikipedia.org/wiki/Rust_(programming_language)"),
                TextPart::Plain(", ok?"),
            ]
        );
    }

    #[test]
    fn shorten_inline_urls_replaces_urls_and_collects_targets() {
        let (short, targets) = shorten_inline_urls_text(
            "Review https://github.com/poggufanz/rocky/pull/125 before release",
        );
        assert_eq!(short, "Review rocky #125 before release");
        assert_eq!(targets.len(), 1);
        assert_eq!(
            targets[0].tooltip_url,
            "https://github.com/poggufanz/rocky/pull/125"
        );
    }

    #[test]
    fn wrap_url_for_tooltip_preserves_all_characters_within_column_cap() {
        let long = "https://github.com/poggufanz/rocky/blob/main/crates/rocky-desk/src/ui/tooltip.rs?plain=1#L120";
        let wrapped = wrap_url_for_tooltip(long, 40);
        assert!(wrapped.contains('\n'));
        for line in wrapped.lines() {
            assert!(line.chars().count() <= 40, "line too long: {line}");
        }
        assert_eq!(wrapped.replace('\n', ""), long);
    }

    #[test]
    fn url_tooltip_spec_localizes_open_link_in_both_languages() {
        let target = format_url("https://github.com/poggufanz/rocky/pull/125").unwrap();
        let en = url_tooltip_spec(UiLang::En, &target);
        let id = url_tooltip_spec(UiLang::Id, &target);
        assert_eq!(en.max_width_px, Some(TOOLTIP_URL_MAX_W_PX));
        assert_eq!(
            en.rows[0],
            TooltipRow::Text {
                text: "poggufanz/rocky #125 \u{00b7} Open link".into(),
                code: None
            }
        );
        assert_eq!(
            id.rows[0],
            TooltipRow::Text {
                text: "poggufanz/rocky #125 \u{00b7} Buka tautan".into(),
                code: None
            }
        );
        assert_eq!(
            en.rows[1],
            TooltipRow::Mono("https://github.com/poggufanz/rocky/pull/125".into())
        );
    }

    #[test]
    fn split_inline_urls_and_paths_handles_windows_home_posix_and_ignores_prose_slashes() {
        let notice_a =
            "Capture for c:/sharreddata/project/rocky-cli failed: Git could not list the files.";
        assert_eq!(
            split_inline_urls_and_paths(notice_a),
            vec![
                InlineTargetPart::Plain("Capture for "),
                InlineTargetPart::Path("c:/sharreddata/project/rocky-cli"),
                InlineTargetPart::Plain(" failed: Git could not list the files."),
            ]
        );

        let notice_b = "Capture for c:/users/mfaiq/appdata/local/temp/claude/1f84881f362c56c6/2c2ea3c3-13b6-4a75-a1ae-2ea63899549e/scratchpad/fixture-repo failed: The repo folder cannot be read.";
        assert_eq!(
            split_inline_urls_and_paths(notice_b),
            vec![
                InlineTargetPart::Plain("Capture for "),
                InlineTargetPart::Path(
                    "c:/users/mfaiq/appdata/local/temp/claude/1f84881f362c56c6/2c2ea3c3-13b6-4a75-a1ae-2ea63899549e/scratchpad/fixture-repo"
                ),
                InlineTargetPart::Plain(" failed: The repo folder cannot be read."),
            ]
        );

        let mixed = r"Check C:\Users\me\.claude\settings.json, ~/orca/workspaces/rocky/rocky-desk-polish, /Users/faiq/work/demo, and https://github.com/poggufanz/rocky.";
        assert_eq!(
            split_inline_urls_and_paths(mixed),
            vec![
                InlineTargetPart::Plain("Check "),
                InlineTargetPart::Path(r"C:\Users\me\.claude\settings.json"),
                InlineTargetPart::Plain(", "),
                InlineTargetPart::Path("~/orca/workspaces/rocky/rocky-desk-polish"),
                InlineTargetPart::Plain(", "),
                InlineTargetPart::Path("/Users/faiq/work/demo"),
                InlineTargetPart::Plain(", and "),
                InlineTargetPart::Url("https://github.com/poggufanz/rocky"),
                InlineTargetPart::Plain("."),
            ]
        );

        let prose_only = "Read and/or write 24/7 (A/B) with 1 late event.";
        assert_eq!(
            split_inline_urls_and_paths(prose_only),
            vec![InlineTargetPart::Plain(prose_only)]
        );

        let with_spaces = "Capture for C:/Program Files/My Repo failed: permission denied.";
        assert_eq!(
            split_inline_urls_and_paths_with_known(with_spaces, Some("C:/Program Files/My Repo")),
            vec![
                InlineTargetPart::Plain("Capture for "),
                InlineTargetPart::Path("C:/Program Files/My Repo"),
                InlineTargetPart::Plain(" failed: permission denied."),
            ]
        );
    }

    #[test]
    fn settings_repo_and_worktree_path_formatters_stay_short_and_keep_exact_full_paths() {
        let rocky_main =
            format_settings_repo_path("c:/sharreddata/project/rocky-cli/rocky").expect("rocky");
        assert_eq!(rocky_main.short_title, "rocky-cli/rocky");
        assert_eq!(
            rocky_main.tooltip_url,
            "c:/sharreddata/project/rocky-cli/rocky"
        );

        let temp_fixture = format_settings_repo_path(
            "c:/users/mfaiq/appdata/local/temp/claude/1f84881f362c56c6/2c2ea3c3-13b6-4a75-a1ae-2ea63899549e/scratchpad/fixture-repo",
        )
        .expect("fixture");
        assert_eq!(temp_fixture.short_title, "fixture-repo");
        assert_eq!(
            temp_fixture.tooltip_url,
            "c:/users/mfaiq/appdata/local/temp/claude/1f84881f362c56c6/2c2ea3c3-13b6-4a75-a1ae-2ea63899549e/scratchpad/fixture-repo"
        );

        let home_direct = format_settings_repo_path(r"C:\Users\mfaiq\rocky").expect("home");
        assert_eq!(home_direct.short_title, "rocky");

        let wt1 = format_worktree_path(
            "C:/SharredData/project/rocky-cli/.superpowers/droid-adapter-remediation",
            false,
        )
        .expect("wt1");
        assert_eq!(wt1.short_title, "droid-adapter-remediation");
        assert_eq!(
            wt1.tooltip_url,
            "C:/SharredData/project/rocky-cli/.superpowers/droid-adapter-remediation"
        );

        let wt2 = format_worktree_path(
            "C:/SharredData/project/rocky-cli/.worktrees/benchmark-v5",
            false,
        )
        .expect("wt2");
        assert_eq!(wt2.short_title, "benchmark-v5");

        let wt_dup = format_worktree_path(
            "C:/SharredData/project/rocky-cli/.worktrees/benchmark-v5",
            true,
        )
        .expect("wt_dup");
        assert_eq!(wt_dup.short_title, ".worktrees/benchmark-v5");

        let wt_home =
            format_worktree_path("~/orca/workspaces/rocky/rocky-desk-polish", false).expect("wt3");
        assert_eq!(wt_home.short_title, "rocky-desk-polish");
        assert_eq!(
            wt_home.tooltip_url,
            "~/orca/workspaces/rocky/rocky-desk-polish"
        );

        let cfg = format_local_notice_path(r"C:\Users\me\.claude\settings.json").expect("cfg");
        assert_eq!(cfg.short_title, ".claude/settings.json");
        assert_eq!(cfg.tooltip_url, r"C:\Users\me\.claude\settings.json");
    }

    #[test]
    fn compact_path_title_shortens_windows_unix_relative_and_unc_paths() {
        let exe = compact_path_title(
            r"C:\Users\mfaiq\orca\workspaces\rocky\leatherback\target\release\rocky-desk.exe",
        )
        .expect("exe");
        assert_eq!(exe.short_title, "rocky-desk.exe");
        assert_eq!(
            exe.tooltip_url,
            r"C:\Users\mfaiq\orca\workspaces\rocky\leatherback\target\release\rocky-desk.exe"
        );

        let fwd = compact_path_title("C:/rocky-eval/wt-v12").expect("fwd");
        assert_eq!(fwd.short_title, "wt-v12");
        assert_eq!(fwd.tooltip_url, "C:/rocky-eval/wt-v12");

        let generic = compact_path_title(r"C:\Users\me\.claude\settings.json").expect("generic");
        assert_eq!(generic.short_title, ".claude/settings.json");

        let unc = compact_path_title(r"\\server\share\repo\file.rs").expect("unc");
        assert_eq!(unc.short_title, "file.rs");
        assert_eq!(unc.tooltip_url, r"\\server\share\repo\file.rs");

        let relative = compact_path_title("crates/rocky-desk/src/ui/tooltip.rs").expect("rel");
        assert_eq!(relative.short_title, "\u{2026}/ui/tooltip.rs");
        assert_eq!(relative.tooltip_url, "crates/rocky-desk/src/ui/tooltip.rs");

        let short_relative = compact_path_title("src/a.ts").expect("short rel");
        assert_eq!(short_relative.short_title, "src/a.ts");

        let single = compact_path_title("a.rs").expect("single");
        assert_eq!(single.short_title, "a.rs");
        assert_eq!(single.tooltip_url, "a.rs");

        assert!(compact_path_title("C:\\").is_none());
        assert!(compact_path_title("   ").is_none());
        assert!(compact_path_title("~").is_none());
    }

    #[test]
    fn shorten_inline_targets_shortens_quoted_and_embedded_paths_keeping_prose() {
        let quoted = "Run \"C:\\Program Files\\Rocky\\rocky-desk.exe\" --foreground now";
        let (short, targets) = shorten_inline_targets_text(quoted);
        assert_eq!(short, "Run \"rocky-desk.exe\" --foreground now");
        assert_eq!(targets.len(), 1);
        assert_eq!(
            targets[0].tooltip_url,
            "C:\\Program Files\\Rocky\\rocky-desk.exe"
        );

        let backticked = "Open `C:\\a b\\c.rs` please";
        let (short, targets) = shorten_inline_targets_text(backticked);
        assert_eq!(short, "Open c.rs please");
        assert_eq!(targets[0].tooltip_url, "C:\\a b\\c.rs");

        let assigned = r"launch --config=C:\Users\me\app\config.toml --verbose";
        let (short, targets) = shorten_inline_targets_text(assigned);
        assert_eq!(short, r"launch --config=app/config.toml --verbose");
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].tooltip_url, r"C:\Users\me\app\config.toml");

        let both = "Copy C:/a/b/c.rs and https://github.com/poggufanz/rocky/pull/9 done";
        let (short, targets) = shorten_inline_targets_text(both);
        assert_eq!(short, "Copy c.rs and rocky #9 done");
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].tooltip_url, "C:/a/b/c.rs");
        assert_eq!(
            targets[1].tooltip_url,
            "https://github.com/poggufanz/rocky/pull/9"
        );

        let relative = "See crates/rocky-desk/src/ui/tooltip.rs for the bridge.";
        let (short, targets) = shorten_inline_targets_text(relative);
        assert_eq!(short, "See \u{2026}/ui/tooltip.rs for the bridge.");
        assert_eq!(
            targets[0].tooltip_url,
            "crates/rocky-desk/src/ui/tooltip.rs"
        );

        let prose = "Read and/or write 24/7 (A/B) with 1 late event.";
        let (short, targets) = shorten_inline_targets_text(prose);
        assert_eq!(short, prose);
        assert!(targets.is_empty());
    }

    #[test]
    fn url_and_repo_tooltip_specs_carry_bilingual_copy_targets() {
        let link = format_url("https://github.com/poggufanz/rocky/pull/125").unwrap();
        let en = url_tooltip_spec(UiLang::En, &link);
        assert_eq!(
            en.copy_target.as_deref(),
            Some("https://github.com/poggufanz/rocky/pull/125")
        );
        assert_eq!(en.copy_label, "Copy link");
        assert_eq!(en.copied_label, "Copied");
        let id = url_tooltip_spec(UiLang::Id, &link);
        assert_eq!(id.copy_label, "Salin tautan");
        assert_eq!(id.copied_label, "Disalin");

        let local = compact_path_title(r"C:\Users\me\deep\repo\file.rs").unwrap();
        let path_spec = url_tooltip_spec(UiLang::Id, &local);
        assert_eq!(path_spec.copy_label, "Salin jalur");
        assert_eq!(path_spec.copied_label, "Disalin");
        assert_eq!(
            path_spec.copy_target.as_deref(),
            Some(r"C:\Users\me\deep\repo\file.rs")
        );

        let repo = repo_tooltip_spec(
            "rocky",
            Some(r"C:\Users\me\repos\rocky"),
            crate::ui::tooltip::TooltipTone::Neutral,
            UiLang::En,
        );
        assert_eq!(
            repo.copy_target.as_deref(),
            Some(r"C:\Users\me\repos\rocky")
        );
        assert_eq!(repo.copy_label, "Copy path");

        let bare = repo_tooltip_spec(
            "rocky",
            None,
            crate::ui::tooltip::TooltipTone::Neutral,
            UiLang::En,
        );
        assert_eq!(bare.copy_target, None);
        assert!(bare.rows.len() == 1);
    }

    #[test]
    fn backticked_url_and_path_chips_consume_surrounding_backticks() {
        let url_text = "See `https://github.com/poggufanz/rocky` now";
        assert_eq!(
            split_inline_urls(url_text),
            vec![
                TextPart::Plain("See "),
                TextPart::Url("https://github.com/poggufanz/rocky"),
                TextPart::Plain(" now")
            ]
        );
        let (short, targets) = shorten_inline_urls_text(url_text);
        assert_eq!(short, "See poggufanz/rocky now");
        assert_eq!(targets.len(), 1);

        let path_text = r"Open `C:\Users\me\deep\proposals-audit.json` please";
        assert_eq!(
            split_inline_urls_and_paths(path_text),
            vec![
                InlineTargetPart::Plain("Open "),
                InlineTargetPart::Path(r"C:\Users\me\deep\proposals-audit.json"),
                InlineTargetPart::Plain(" please")
            ]
        );
        let (short, targets) = shorten_inline_targets_text(path_text);
        assert_eq!(short, "Open proposals-audit.json please");
        assert!(!short.contains('`'));
        assert_eq!(targets.len(), 1);
        assert_eq!(
            targets[0].tooltip_url,
            r"C:\Users\me\deep\proposals-audit.json"
        );

        // Relative multi-segment path in backticks: no stray backtick remains.
        let rel = "Read `crates/rocky-desk/src/ui/tooltip.rs` first";
        let parts = split_inline_urls_and_paths(rel);
        assert!(
            parts
                .iter()
                .all(|p| !matches!(p, InlineTargetPart::Plain(s) if s.contains('`'))),
            "stray backtick in parts: {parts:?}"
        );
    }

    #[test]
    fn short_backtick_spans_become_inline_code_without_backticks() {
        let text = "Set `auditId` and `B_start` now";
        assert_eq!(
            split_inline_urls(text),
            vec![
                TextPart::Plain("Set "),
                TextPart::InlineCode("auditId"),
                TextPart::Plain(" and "),
                TextPart::InlineCode("B_start"),
                TextPart::Plain(" now")
            ]
        );
        assert_eq!(
            split_inline_urls_and_paths(text),
            vec![
                InlineTargetPart::Plain("Set "),
                InlineTargetPart::InlineCode("auditId"),
                InlineTargetPart::Plain(" and "),
                InlineTargetPart::InlineCode("B_start"),
                InlineTargetPart::Plain(" now")
            ]
        );
        let (short, targets) = shorten_inline_targets_text(text);
        assert_eq!(short, "Set auditId and B_start now");
        assert!(targets.is_empty());

        // Unmatched backtick stays plain prose.
        assert_eq!(
            split_inline_urls("a ` lone tick"),
            vec![TextPart::Plain("a ` lone tick")]
        );
        // Over-long spans stay plain.
        let long = format!("x `{}` y", "a".repeat(60));
        assert!(
            split_inline_urls(&long)
                .iter()
                .all(|p| matches!(p, TextPart::Plain(_)))
        );
    }
}
