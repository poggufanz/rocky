//! Short t3code/Orca-style project/repo titles for URLs and repository locators,
//! paired with element-anchored animated Rocky tooltips showing the full target URL.

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, MouseButton, SharedString, div, px, relative, rgb, svg};

use crate::i18n::{UiLang, workspace_text};
use crate::ui::theme::{HairlineExt, ThemeMode, ThemePalette};
use crate::ui::tooltip::{
    TOOLTIP_URL_MAX_W_PX, TooltipPlacement, TooltipRow, TooltipSpec, with_rocky_tooltip,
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
}

/// Text styling options for [`inline_url_text`].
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
            '(' | '[' | '{' | '<' | '"' | '\'' | '`' | ':' | ',' | ';'
        )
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

/// Splits `text` into plain prose runs and inline URLs, keeping trailing punctuation
/// like `.`, `,`, `)`, `]`, `;`, `:`, `'`, `"` outside the URL span.
pub fn split_inline_urls(text: &str) -> Vec<TextPart<'_>> {
    if !contains_inline_url(text) {
        return if text.is_empty() {
            Vec::new()
        } else {
            vec![TextPart::Plain(text)]
        };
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
            if start > cursor {
                parts.push(TextPart::Plain(&text[cursor..start]));
            }
            parts.push(TextPart::Url(candidate));
            cursor = start + candidate.len();
            search_from = cursor;
        } else {
            search_from = start + raw_end.max(1);
            while search_from < text.len() && !text.is_char_boundary(search_from) {
                search_from += 1;
            }
        }
    }

    if cursor < text.len() {
        parts.push(TextPart::Plain(&text[cursor..]));
    }
    parts
}

/// Replaces inline URLs in a single-line string with their short titles and returns
/// all extracted [`FormattedTarget`]s so callers can attach a full-URL tooltip.
pub fn shorten_inline_urls_text(text: &str) -> (String, Vec<FormattedTarget>) {
    if !contains_inline_url(text) {
        return (text.to_string(), Vec::new());
    }
    let mut out = String::with_capacity(text.len());
    let mut targets = Vec::new();
    for part in split_inline_urls(text) {
        match part {
            TextPart::Plain(s) => out.push_str(s),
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
    .with_max_width(TOOLTIP_URL_MAX_W_PX)
}

/// Builds a [`TooltipSpec`] for a repository row/badge with optional full URL or path.
pub fn repo_tooltip_spec(
    title: impl Into<String>,
    full_target: Option<&str>,
    tone: crate::ui::tooltip::TooltipTone,
) -> TooltipSpec {
    let mut spec = TooltipSpec::text(title).with_tone(tone);
    if let Some(target) = full_target.filter(|t| !t.trim().is_empty()) {
        spec = spec
            .with_mono(wrap_url_for_tooltip(target, TOOLTIP_URL_WRAP_COLS))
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
        .text_color(rgb(theme.text_primary))
        .child(
            div()
                .min_w_0()
                .whitespace_nowrap()
                .truncate()
                .child(target.short_title.clone()),
        );

    if clickable {
        let icon_size = (size_px - 1.5).clamp(10.0, 12.0);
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
    }

    with_rocky_tooltip(
        tooltip_id,
        placement,
        theme,
        url_tooltip_spec(lang, target),
        chip,
    )
}

/// Renders prose text where any inline `http(s)://`, `git@`, or `ssh://` URLs become
/// interactive short-title chips with full-URL animated Rocky tooltips.
///
/// When `text` contains no URLs, returns a plain single `div()` with zero extra nodes.
pub(crate) fn inline_url_text(
    id_prefix: &str,
    theme: &'static ThemePalette,
    lang: UiLang,
    text: &str,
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

    if !contains_inline_url(text) {
        return apply_text(div()).child(text.to_string());
    }

    let chip_size = (style.size_px - 1.0).clamp(11.0, 12.5);
    let mut block = div().flex().flex_col().gap(px(4.0)).min_w_0();
    let mut url_idx = 0usize;

    for raw_line in text.split('\n') {
        if raw_line.trim().is_empty() {
            block = block.child(div().h(px(6.0)));
            continue;
        }
        let parts = split_inline_urls(raw_line);
        let has_url = parts.iter().any(|p| matches!(p, TextPart::Url(_)));
        if !has_url {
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
                TextPart::Plain(plain) => {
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
                TextPart::Url(raw_url) => {
                    if let Some(target) = format_url(raw_url) {
                        let chip_id = SharedString::from(format!("{id_prefix}:url:{url_idx}"));
                        url_idx += 1;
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
}
