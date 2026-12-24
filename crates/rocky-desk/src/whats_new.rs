//! Local-first, deterministic What's New parser (`CHANGELOG.md`) and version
//! notification state (`last_seen_version`, `last_presented_version`).

use std::cmp::Ordering;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::i18n::{UiLang, workspace_text};

include!(concat!(env!("OUT_DIR"), "/changelog_embedded.rs"));

/// Normalized release-note category in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReleaseCategory {
    Features,
    Fixes,
    Performance,
    Usability,
    OtherChanges,
}

impl ReleaseCategory {
    pub const ALL: [Self; 5] = [
        Self::Features,
        Self::Fixes,
        Self::Performance,
        Self::Usability,
        Self::OtherChanges,
    ];

    pub fn label(self, lang: UiLang) -> &'static str {
        match self {
            Self::Features => workspace_text(lang, "Features", "Fitur baru"),
            Self::Fixes => workspace_text(lang, "Fixes", "Perbaikan"),
            Self::Performance => workspace_text(lang, "Performance", "Kinerja"),
            Self::Usability => workspace_text(lang, "Usability", "Kemudahan penggunaan"),
            Self::OtherChanges => workspace_text(lang, "Other changes", "Perubahan lain"),
        }
    }
}

/// Parsed Semantic Version (`major.minor.patch[-pre][+build]`).
/// Ordering follows SemVer 2.0.0: build metadata is ignored in comparisons,
/// numeric prerelease identifiers compare numerically, and final > prerelease.
#[derive(Debug, Clone, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Vec<PreId>,
    pub raw_canonical: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreId {
    Num(u64),
    Alpha(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Num(a), Self::Num(b)) => a.cmp(b),
            (Self::Num(_), Self::Alpha(_)) => Ordering::Less,
            (Self::Alpha(_), Self::Num(_)) => Ordering::Greater,
            (Self::Alpha(a), Self::Alpha(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for SemVer {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(
                || match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
                    (true, true) => Ordering::Equal,
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    (false, false) => {
                        for (a, b) in self.prerelease.iter().zip(&other.prerelease) {
                            let ord = a.cmp(b);
                            if ord != Ordering::Equal {
                                return ord;
                            }
                        }
                        self.prerelease.len().cmp(&other.prerelease.len())
                    }
                },
            )
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl SemVer {
    /// Parses a version string such as `2.3.0`, `v2.3.0`, `2.10.0-rc.10`, `2.1.0+build.3`.
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw
            .trim()
            .strip_prefix('v')
            .or_else(|| raw.trim().strip_prefix('V'))
            .unwrap_or(raw.trim());
        let without_build = s.split('+').next()?.trim();
        if without_build.is_empty() {
            return None;
        }
        let (core, pre_str) = match without_build.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p)),
            Some(_) => return None,
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let major: u64 = parts.next()?.parse().ok()?;
        let minor: u64 = parts.next()?.parse().ok()?;
        let patch: u64 = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        let mut prerelease = Vec::new();
        if let Some(pre) = pre_str {
            for seg in pre.split('.') {
                if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return None;
                }
                if seg.bytes().all(|b| b.is_ascii_digit()) {
                    prerelease.push(PreId::Num(seg.parse().ok()?));
                } else {
                    prerelease.push(PreId::Alpha(seg.to_string()));
                }
            }
        }
        let raw_canonical = if let Some(pre) = pre_str {
            format!("{major}.{minor}.{patch}-{pre}")
        } else {
            format!("{major}.{minor}.{patch}")
        };
        Some(Self {
            major,
            minor,
            patch,
            prerelease,
            raw_canonical,
        })
    }

    pub fn is_prerelease(&self) -> bool {
        !self.prerelease.is_empty()
    }
}

/// One human-readable changelog item inside a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseItem {
    pub category: ReleaseCategory,
    pub text: String,
    pub breaking: bool,
}

/// One parsed release section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseSection {
    pub version: Option<SemVer>,
    pub title: String,
    pub date: Option<String>,
    pub items: Vec<ReleaseItem>,
}

impl ReleaseSection {
    pub fn items_for(&self, cat: ReleaseCategory) -> Vec<&ReleaseItem> {
        self.items.iter().filter(|i| i.category == cat).collect()
    }
}

/// Full deterministic parse result of `CHANGELOG.md`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedChangelog {
    pub unreleased: Option<ReleaseSection>,
    pub releases: Vec<ReleaseSection>,
}

impl ParsedChangelog {
    /// Loads and parses the compile-time embedded `CHANGELOG.md`.
    pub fn embedded() -> Self {
        EMBEDDED_CHANGELOG.map(parse_changelog).unwrap_or_default()
    }

    /// Returns the release matching `installed` (ignoring build metadata), if present.
    pub fn matching_release(&self, installed: &str) -> Option<&ReleaseSection> {
        let target = SemVer::parse(installed)?;
        self.releases
            .iter()
            .find(|r| r.version.as_ref() == Some(&target))
    }

    /// Returns releases at or older than `installed` in descending SemVer order.
    pub fn visible_releases(&self, installed: &str) -> Vec<&ReleaseSection> {
        let Some(target) = SemVer::parse(installed) else {
            return self.releases.iter().collect();
        };
        self.releases
            .iter()
            .filter(|r| {
                r.version
                    .as_ref()
                    .is_some_and(|v| v <= &target && (target.is_prerelease() || !v.is_prerelease()))
            })
            .collect()
    }
}

/// Local notification state persisted atomically in `ROCKY_HOME/desk/whats-new.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WhatsNewState {
    pub last_seen_version: Option<String>,
    pub last_presented_version: Option<String>,
}

impl WhatsNewState {
    pub fn load(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return Self::default();
        };
        Self {
            last_seen_version: val
                .get("last_seen_version")
                .and_then(|v| v.as_str())
                .filter(|s| SemVer::parse(s).is_some())
                .map(ToOwned::to_owned),
            last_presented_version: val
                .get("last_presented_version")
                .and_then(|v| v.as_str())
                .filter(|s| SemVer::parse(s).is_some())
                .map(ToOwned::to_owned),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let body = serde_json::json!({
            "last_seen_version": self.last_seen_version,
            "last_presented_version": self.last_presented_version,
        })
        .to_string();
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        let written = std::fs::File::create(&tmp)?.write_all(body.as_bytes());
        written
            .and_then(|()| std::fs::rename(&tmp, path))
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&tmp);
            })
    }

    /// True when the What's New dialog should auto-open once for `installed_version`.
    pub fn should_auto_open(
        &self,
        installed_version: &str,
        changelog: &ParsedChangelog,
        onboarding_completed: bool,
    ) -> bool {
        if !onboarding_completed {
            return false;
        }
        let Some(installed) = SemVer::parse(installed_version) else {
            return false;
        };
        let Some(release) = changelog.matching_release(installed_version) else {
            return false;
        };
        if release.items.is_empty() {
            return false;
        }
        if let Some(seen) = self.last_seen_version.as_deref().and_then(SemVer::parse)
            && installed <= seen
        {
            return false;
        }
        if let Some(presented) = self
            .last_presented_version
            .as_deref()
            .and_then(SemVer::parse)
            && installed <= presented
        {
            return false;
        }
        true
    }

    /// Records the initial baseline after first-run onboarding completes or is skipped,
    /// without opening What's New automatically. Never lowers an existing version.
    pub fn record_onboarding_baseline(&mut self, installed_version: &str) -> bool {
        let Some(installed) = SemVer::parse(installed_version) else {
            return false;
        };
        if let Some(seen) = self.last_seen_version.as_deref().and_then(SemVer::parse)
            && installed <= seen
        {
            return false;
        }
        self.last_seen_version = Some(installed.raw_canonical);
        true
    }

    /// Records that the first frame of What's New for `installed_version` was actually shown.
    pub fn mark_presented(&mut self, installed_version: &str) -> bool {
        let Some(installed) = SemVer::parse(installed_version) else {
            return false;
        };
        if let Some(prev) = self
            .last_presented_version
            .as_deref()
            .and_then(SemVer::parse)
            && installed <= prev
        {
            return false;
        }
        self.last_presented_version = Some(installed.raw_canonical);
        true
    }

    /// Records that the user closed or completed What's New for `installed_version`.
    /// Never lowers `last_seen_version` on rollback.
    pub fn mark_seen(&mut self, installed_version: &str) -> bool {
        let Some(installed) = SemVer::parse(installed_version) else {
            return false;
        };
        if let Some(prev) = self.last_seen_version.as_deref().and_then(SemVer::parse)
            && installed <= prev
        {
            return false;
        }
        self.last_seen_version = Some(installed.raw_canonical.clone());
        let presented_older = self
            .last_presented_version
            .as_deref()
            .and_then(SemVer::parse)
            .is_none_or(|prev| installed > prev);
        if presented_older {
            self.last_presented_version = Some(installed.raw_canonical);
        }
        true
    }
}

/// Deterministic parser for git-cliff / Keep-a-Changelog `CHANGELOG.md` files.
pub fn parse_changelog(raw: &str) -> ParsedChangelog {
    let cleaned = raw
        .strip_prefix('\u{feff}')
        .unwrap_or(raw)
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    let mut parsed = ParsedChangelog::default();
    let mut current: Option<ReleaseSection> = None;
    let mut current_cat: Option<ReleaseCategory> = None;
    let mut in_fence = false;
    let mut in_html_comment = false;
    let mut active_bullet: Option<String> = None;
    let mut active_para: Option<String> = None;

    let flush_bullet = |active: &mut Option<String>,
                        section: &mut Option<ReleaseSection>,
                        cat: Option<ReleaseCategory>| {
        if let Some(text) = active.take()
            && let Some(sec) = section.as_mut()
            && let Some(item) = build_release_item(&text, cat)
        {
            push_unique_item(&mut sec.items, item);
        }
    };

    let flush_para = |active: &mut Option<String>,
                      section: &mut Option<ReleaseSection>,
                      cat: Option<ReleaseCategory>| {
        if let Some(text) = active.take()
            && let Some(sec) = section.as_mut()
            && let Some(item) = build_release_item(&text, cat)
        {
            push_unique_item(&mut sec.items, item);
        }
    };

    let commit_section = |section: &mut Option<ReleaseSection>, parsed: &mut ParsedChangelog| {
        if let Some(sec) = section.take() {
            if sec.version.is_none() {
                if let Some(existing) = parsed.unreleased.as_mut() {
                    for item in sec.items {
                        push_unique_item(&mut existing.items, item);
                    }
                } else if !sec.items.is_empty() {
                    parsed.unreleased = Some(sec);
                }
            } else if let Some(existing) = parsed
                .releases
                .iter_mut()
                .find(|r| r.version == sec.version)
            {
                if existing.date.is_none() {
                    existing.date = sec.date;
                }
                for item in sec.items {
                    push_unique_item(&mut existing.items, item);
                }
            } else {
                parsed.releases.push(sec);
            }
        }
    };

    for line in cleaned.lines() {
        let trimmed = line.trim();

        if in_html_comment {
            if trimmed.contains("-->") {
                in_html_comment = false;
            }
            continue;
        }
        if trimmed.starts_with("<!--") {
            if !trimmed.contains("-->") {
                in_html_comment = true;
            }
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        // Ignore Markdown link reference definitions (`[1.0.0]: https://...`) and raw HTML tags.
        if is_link_reference_def(trimmed) || is_standalone_html_or_image(trimmed) {
            continue;
        }

        if let Some(heading) = trimmed.strip_prefix("## ") {
            flush_bullet(&mut active_bullet, &mut current, current_cat);
            flush_para(&mut active_para, &mut current, current_cat);
            commit_section(&mut current, &mut parsed);
            current_cat = None;
            current = parse_release_heading(heading.trim());
            continue;
        }

        if let Some(sub) = trimmed.strip_prefix("### ") {
            flush_bullet(&mut active_bullet, &mut current, current_cat);
            flush_para(&mut active_para, &mut current, current_cat);
            if current.is_some() {
                current_cat = Some(classify_heading(sub.trim()));
            }
            continue;
        }

        if current.is_none() {
            continue;
        }

        if trimmed.is_empty() {
            flush_bullet(&mut active_bullet, &mut current, current_cat);
            flush_para(&mut active_para, &mut current, current_cat);
            continue;
        }

        if let Some(bullet) = strip_bullet_prefix(trimmed) {
            flush_para(&mut active_para, &mut current, current_cat);
            let is_nested = line.starts_with("  ") || line.starts_with('\t');
            if is_nested && let Some(prev) = active_bullet.as_mut() {
                prev.push(' ');
                prev.push_str(bullet);
            } else {
                flush_bullet(&mut active_bullet, &mut current, current_cat);
                active_bullet = Some(bullet.to_string());
            }
        } else if let Some(prev) = active_bullet.as_mut() {
            prev.push(' ');
            prev.push_str(trimmed);
        } else if let Some(prev) = active_para.as_mut() {
            prev.push(' ');
            prev.push_str(trimmed);
        } else {
            active_para = Some(trimmed.to_string());
        }
    }

    flush_bullet(&mut active_bullet, &mut current, current_cat);
    flush_para(&mut active_para, &mut current, current_cat);
    commit_section(&mut current, &mut parsed);

    parsed.releases.sort_by(|a, b| b.version.cmp(&a.version));
    parsed
}

fn is_link_reference_def(trimmed: &str) -> bool {
    if !trimmed.starts_with('[') {
        return false;
    }
    let Some(close) = trimmed.find("]:") else {
        return false;
    };
    let rest = trimmed[close + 2..].trim();
    rest.starts_with("http://") || rest.starts_with("https://") || rest.starts_with('<')
}

fn is_standalone_html_or_image(trimmed: &str) -> bool {
    trimmed.starts_with("![") || (trimmed.starts_with('<') && trimmed.ends_with('>'))
}

fn strip_bullet_prefix(trimmed: &str) -> Option<&str> {
    trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
        .map(str::trim)
}

fn parse_release_heading(heading: &str) -> Option<ReleaseSection> {
    let head = heading.trim();
    // Extract label from `[label](url)`, `[label]`, or bare token before whitespace/`-`.
    let (label, rest) = if let Some(after_open) = head.strip_prefix('[') {
        let close = after_open.find(']')?;
        let label = after_open[..close].trim();
        let mut rem = after_open[close + 1..].trim();
        if let Some(after_paren) = rem.strip_prefix('(')
            && let Some(end_paren) = after_paren.find(')')
        {
            rem = after_paren[end_paren + 1..].trim();
        }
        (label, rem)
    } else {
        let split_at = head.find(|c: char| c.is_whitespace()).unwrap_or(head.len());
        (head[..split_at].trim(), head[split_at..].trim())
    };

    if label.eq_ignore_ascii_case("unreleased") {
        return Some(ReleaseSection {
            version: None,
            title: "Unreleased".to_string(),
            date: None,
            items: Vec::new(),
        });
    }

    // Invalid version heading returns None so subsequent lines do NOT leak into the previous release.
    let ver = SemVer::parse(label)?;
    let date = extract_valid_iso_date(rest);
    Some(ReleaseSection {
        title: format!("v{}", ver.raw_canonical),
        version: Some(ver),
        date,
        items: Vec::new(),
    })
}

fn extract_valid_iso_date(rest: &str) -> Option<String> {
    let cleaned = rest
        .trim()
        .trim_start_matches(['-', '–', '—', '(', '['])
        .trim_end_matches([')', ']'])
        .trim();
    for token in cleaned.split_whitespace() {
        let t = token.trim_matches(|c: char| !c.is_ascii_digit() && c != '-');
        if t.len() == 10 {
            let bytes = t.as_bytes();
            if bytes[4] == b'-' && bytes[7] == b'-' {
                let y: u32 = t[0..4].parse().ok()?;
                let m: u32 = t[5..7].parse().ok()?;
                let d: u32 = t[8..10].parse().ok()?;
                if (1970..=2100).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d) {
                    return Some(t.to_string());
                }
            }
        }
    }
    None
}

fn classify_heading(sub: &str) -> ReleaseCategory {
    let lower = sub.trim().to_ascii_lowercase();
    if lower.contains("feat") || lower.contains("added") || lower.contains("new") {
        ReleaseCategory::Features
    } else if lower.contains("fix") || lower.contains("bug") {
        ReleaseCategory::Fixes
    } else if lower.contains("perf") || lower.contains("speed") {
        ReleaseCategory::Performance
    } else if lower.contains("ux")
        || lower.contains("ui")
        || lower.contains("usability")
        || lower.contains("accessib")
    {
        ReleaseCategory::Usability
    } else {
        ReleaseCategory::OtherChanges
    }
}

fn build_release_item(raw: &str, heading_cat: Option<ReleaseCategory>) -> Option<ReleaseItem> {
    let cleaned = strip_markdown_inline(raw);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let breaking = trimmed.to_ascii_lowercase().starts_with("breaking:")
        || trimmed.to_ascii_lowercase().starts_with("breaking change:")
        || trimmed.contains("BREAKING CHANGE");

    let (detected_cat, body) = split_conventional_prefix(trimmed);
    let category = heading_cat
        .or(detected_cat)
        .unwrap_or_else(|| infer_category_from_text(body));
    let final_text = body.trim();
    if final_text.is_empty() {
        return None;
    }
    Some(ReleaseItem {
        category,
        text: final_text.to_string(),
        breaking,
    })
}

fn split_conventional_prefix(text: &str) -> (Option<ReleaseCategory>, &str) {
    let Some((prefix, rest)) = text.split_once(':') else {
        return (None, text);
    };
    let head = prefix.trim().trim_end_matches('!');
    let kind = head
        .split('(')
        .next()
        .unwrap_or(head)
        .trim()
        .to_ascii_lowercase();
    let cat = match kind.as_str() {
        "feat" | "feature" => Some(ReleaseCategory::Features),
        "fix" | "bugfix" => Some(ReleaseCategory::Fixes),
        "perf" => Some(ReleaseCategory::Performance),
        "ux" | "ui" | "a11y" => Some(ReleaseCategory::Usability),
        "chore" | "refactor" | "docs" | "build" | "ci" | "test" | "breaking" => {
            Some(ReleaseCategory::OtherChanges)
        }
        _ => None,
    };
    if cat.is_some() {
        (cat, rest.trim())
    } else {
        (None, text)
    }
}

fn infer_category_from_text(text: &str) -> ReleaseCategory {
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("fix") || lower.contains("no longer ") || lower.contains("fixes ") {
        ReleaseCategory::Fixes
    } else if lower.contains("faster")
        || lower.contains("dropped from")
        || lower.contains("latency")
    {
        ReleaseCategory::Performance
    } else if lower.contains("accessibility")
        || lower.contains("keyboard")
        || lower.contains("tooltip")
        || lower.contains("palette")
    {
        ReleaseCategory::Usability
    } else if lower.contains(" adds ") || lower.starts_with("add ") {
        ReleaseCategory::Features
    } else {
        ReleaseCategory::OtherChanges
    }
}

fn push_unique_item(items: &mut Vec<ReleaseItem>, item: ReleaseItem) {
    if !items.iter().any(|existing| existing.text == item.text) {
        items.push(item);
    }
}

/// Strips Markdown formatting (`**bold**`, `` `code` ``, `[label](url)`) into clean UI text
/// without dropping real punctuation or executing HTML/unsafe URLs.
pub fn strip_markdown_inline(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        // Strip Markdown links `[label](url)` -> `label` (discarding URL, balancing nested parens).
        if chars[i] == '['
            && let Some(close_br) = chars[i + 1..].iter().position(|&c| c == ']')
        {
            let close_idx = i + 1 + close_br;
            if close_idx + 1 < chars.len() && chars[close_idx + 1] == '(' {
                let mut depth = 0usize;
                let mut end_p = None;
                for (offset, &ch) in chars[close_idx + 1..].iter().enumerate() {
                    match ch {
                        '(' => depth += 1,
                        ')' => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                end_p = Some(close_idx + 1 + offset);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(end_p) = end_p {
                    let label: String = chars[i + 1..close_idx].iter().collect();
                    out.push_str(&strip_markdown_inline(&label));
                    i = end_p + 1;
                    continue;
                }
            }
        }
        // Strip inline `**` or `__` emphasis markers.
        if i + 1 < chars.len()
            && ((chars[i] == '*' && chars[i + 1] == '*')
                || (chars[i] == '_' && chars[i + 1] == '_'))
        {
            i += 2;
            continue;
        }
        // Strip inline backticks without touching content inside.
        if chars[i] == '`' {
            i += 1;
            continue;
        }
        // Strip HTML tags like `<span>` or `<script>` safely.
        if chars[i] == '<'
            && let Some(close_gt) = chars[i + 1..].iter().position(|&c| c == '>')
        {
            let tag_inner: String = chars[i + 1..i + 1 + close_gt].iter().collect();
            let looks_like_html_tag = tag_inner
                .trim_start_matches('/')
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic());
            if looks_like_html_tag && !tag_inner.contains(' ') {
                // Keep placeholder angle tokens like `<id>` or `<file>`, strip HTML tags like `<br>`/`<a>`.
                let lower = tag_inner.trim_matches('/').to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "br" | "a"
                        | "b"
                        | "i"
                        | "em"
                        | "strong"
                        | "code"
                        | "span"
                        | "div"
                        | "p"
                        | "script"
                        | "img"
                ) {
                    i = i + 1 + close_gt + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    // Collapse extra whitespace.
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn parses_bom_crlf_linked_headings_bold_and_nested_bullets() {
        let md = "\u{feff}# Changelog\r\n\r\n## [v2.3.0](https://example.invalid/compare) - 2026-04-03\r\n\r\n### Features\r\n- **Fast search** for `repos`\r\n  - keeps filter context\r\n";
        let parsed = parse_changelog(md);
        assert_eq!(parsed.releases.len(), 1);
        let rel = &parsed.releases[0];
        assert_eq!(rel.title, "v2.3.0");
        assert_eq!(rel.date.as_deref(), Some("2026-04-03"));
        assert_eq!(rel.items.len(), 1);
        assert_eq!(rel.items[0].category, ReleaseCategory::Features);
        assert_eq!(
            rel.items[0].text,
            "Fast search for repos keeps filter context"
        );
    }

    #[test]
    fn semver_ordering_matches_spec_and_ignores_build_metadata() {
        let md = "\
## 2.9.9
- Old fix
## 2.10.0-rc.2
- RC 2
## 2.10.0-rc.10
- RC 10
## 2.10.0
- Final
";
        let parsed = parse_changelog(md);
        let titles: Vec<&str> = parsed.releases.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(
            titles,
            vec!["v2.10.0", "v2.10.0-rc.10", "v2.10.0-rc.2", "v2.9.9"]
        );

        let a = SemVer::parse("2.1.0+build.2").unwrap();
        let b = SemVer::parse("2.1.0+build.3").unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn handles_unreleased_invalid_dates_malformed_headings_and_fences() {
        let md = "\
## [Unreleased]
- Pending work

## [1.2.0] - 2026-99-99
```markdown
## [9.9.9]
- Fake fenced release
```
- Real item with [safe label](javascript:alert(1)) and **café**

## [not-a-version]
- Must not leak into 1.2.0
";
        let parsed = parse_changelog(md);
        assert!(parsed.unreleased.is_some());
        assert_eq!(parsed.releases.len(), 1);
        let rel = &parsed.releases[0];
        assert_eq!(rel.title, "v1.2.0");
        assert_eq!(rel.date, None);
        assert_eq!(rel.items.len(), 1);
        assert_eq!(rel.items[0].text, "Real item with safe label and café");
    }

    #[test]
    fn lifecycle_handles_first_run_upgrade_rollback_and_crash_states() {
        let md = "\
## [1.3.0] - 2026-05-01
- New 1.3 feature
## [1.2.0] - 2026-04-01
- New 1.2 feature
## [1.1.0] - 2026-03-01
- New 1.1 feature
";
        let parsed = parse_changelog(md);
        let mut state = WhatsNewState::default();

        // First run: onboarding not completed -> never auto-open What's New.
        assert!(!state.should_auto_open("1.2.0", &parsed, false));

        // After Skip/Finish onboarding: baseline is recorded, still no auto-open.
        assert!(state.record_onboarding_baseline("1.2.0"));
        assert!(!state.should_auto_open("1.2.0", &parsed, true));

        // Rollback 1.2.0 -> 1.1.0: never auto-opens and never lowers last_seen_version.
        assert!(!state.should_auto_open("1.1.0", &parsed, true));
        assert!(!state.mark_seen("1.1.0"));
        assert_eq!(state.last_seen_version.as_deref(), Some("1.2.0"));

        // Upgrade 1.2.0 -> 1.3.0: auto-opens once.
        assert!(state.should_auto_open("1.3.0", &parsed, true));

        // Crash after first frame presented: last_presented_version prevents repeat auto-open.
        assert!(state.mark_presented("1.3.0"));
        assert!(!state.should_auto_open("1.3.0", &parsed, true));
        assert_eq!(state.last_seen_version.as_deref(), Some("1.2.0"));

        // Explicit close marks seen.
        assert!(state.mark_seen("1.3.0"));
        assert_eq!(state.last_seen_version.as_deref(), Some("1.3.0"));

        // Build metadata bump does not trigger auto-open.
        assert!(!state.should_auto_open("1.3.0+build.9", &parsed, true));
    }

    #[test]
    fn state_persists_atomically_and_handles_corrupt_json() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("desk").join("whats-new.json");

        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{bad json").unwrap();
        assert_eq!(WhatsNewState::load(&path), WhatsNewState::default());

        let state = WhatsNewState {
            last_seen_version: Some("1.2.0".into()),
            last_presented_version: Some("1.3.0".into()),
        };
        state.save(&path).unwrap();
        assert_eq!(WhatsNewState::load(&path), state);
    }

    #[test]
    fn embedded_workspace_changelog_parses_cleanly() {
        let parsed = ParsedChangelog::embedded();
        assert!(
            parsed.unreleased.is_some() || !parsed.releases.is_empty(),
            "workspace CHANGELOG.md should produce parsed entries"
        );
    }
}
