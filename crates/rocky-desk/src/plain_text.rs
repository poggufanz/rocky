//! Plain text for Desk titles and agent quotes.

use rocky_proto::cards::parse_prompt_envelope;

use crate::i18n::{CardMsg, UiLang, card_text};

pub(crate) const TITLE_MAX_CHARS: usize = 80;

/// Makes a display title from a recorded prompt.
///
/// Deterministic pipeline (zero LLM): strip harness wrappers (`[T3 Code: ...]`,
/// `[Orca: ...]`, XML envelopes) and generic role preambles via
/// [`parse_prompt_envelope`], take the first sentence of the task body, then
/// append a differentiating contextual anchor from the preamble (e.g.
/// `(Rater 1)`, `Benchmark v9`) when the task body does not already carry it,
/// so parallel sessions never produce identical duplicate titles.
pub(crate) fn clean_display_title(text: &str, lang: UiLang) -> String {
    let parsed = parse_prompt_envelope(text);
    let wrapped = !parsed.stripped_wrappers.is_empty();
    let has_preamble = parsed.role_preamble.is_some();

    // Source text: the task body after preamble removal, falling back to the
    // clean body, then to the preamble itself.
    let source = if !parsed.task_body.trim().is_empty() {
        parsed.task_body.as_str()
    } else if !parsed.clean_body.trim().is_empty() {
        parsed.clean_body.as_str()
    } else {
        parsed.role_preamble.as_deref().unwrap_or_default()
    };

    let first_sentence_only = wrapped || has_preamble;
    let mut lines = source.split(['\r', '\n']);
    let first_line = lines.next().unwrap_or_default();
    let rest_lines: Vec<&str> = if first_sentence_only {
        // Wrapped prompts may run on after the first line; the first sentence
        // still ends the title. Trailing instruction blocks are already gone.
        lines.collect()
    } else {
        Vec::new()
    };
    let normalized = std::iter::once(first_line)
        .chain(rest_lines.iter().copied())
        .flat_map(|line| line.split(|c: char| c.is_whitespace() || c.is_control()))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut title = strip_block_markers(&normalized);
    let after_number = title.trim_start_matches(|c: char| c.is_ascii_digit());
    if wrapped
        && after_number.len() < title.len()
        && let Some(rest) = after_number.strip_prefix(['.', ')'])
        && (rest.is_empty() || rest.starts_with(' '))
    {
        title = rest.trim_start();
    }
    if title.is_empty() {
        return card_text(lang, &CardMsg::AgentSession);
    }
    // shortcut: punctuation before a space ends a sentence, refine if abbreviations need special handling.
    if first_sentence_only
        && let Some((end, _)) = title
            .match_indices(['.', '!', '?'])
            .find(|(i, _)| title[i + 1..].starts_with(' '))
    {
        title = &title[..=end];
    }
    let anchor = parsed
        .role_preamble
        .as_deref()
        .and_then(extract_contextual_anchor)
        .filter(|anchor| !title.to_lowercase().contains(&anchor.to_lowercase()));
    match anchor {
        Some(anchor) => {
            let budget = TITLE_MAX_CHARS.saturating_sub(anchor.chars().count() + 1);
            let head = truncate_title(title, budget.max(1));
            let head = head.trim_end_matches('…');
            truncate_title(&format!("{head} {anchor}"), TITLE_MAX_CHARS)
        }
        None => truncate_title(title, TITLE_MAX_CHARS),
    }
}

/// Extracts a differentiating anchor from a role preamble: a parenthesized
/// group (`(Rater 1)`), a versioned label (`Benchmark v9`), or a rater-style
/// identifier (`Rater 2`). Returns `None` for purely generic preambles.
fn extract_contextual_anchor(preamble: &str) -> Option<String> {
    if let Some(open) = preamble.find('(') {
        let after = &preamble[open + 1..];
        if let Some(close) = after.find(')') {
            let inner = after[..close].trim();
            if !inner.is_empty() && inner.chars().count() <= 24 && !inner.contains('(') {
                return Some(format!("({inner})"));
            }
        }
    }
    let words: Vec<&str> = preamble.split_whitespace().collect();
    for pair in words.windows(2) {
        let [head, tail] = pair else { continue };
        let head_clean = head.trim_matches(|c: char| !c.is_alphanumeric());
        let tail_clean = tail.trim_matches(|c: char| !c.is_alphanumeric());
        let is_version = tail_clean.len() >= 2
            && tail_clean.starts_with(['v', 'V'])
            && tail_clean[1..].chars().all(|c| c.is_ascii_digit())
            && head_clean
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic());
        let is_numbered_role = tail_clean.chars().all(|c| c.is_ascii_digit())
            && !tail_clean.is_empty()
            && head_clean.eq_ignore_ascii_case("rater");
        if is_version || is_numbered_role {
            return Some(format!("{head_clean} {tail_clean}"));
        }
    }
    None
}

/// Keeps up to `max_chars` visual characters and appends an ellipsis when shortened.
///
/// Inline URLs are measured by their short display title length so prompts carrying
/// long URLs are never sliced mid-URL before the UI renders them as short-title chips.
pub(crate) fn truncate_title(title: &str, max_chars: usize) -> String {
    if crate::ui::url_label::contains_inline_url(title) {
        return truncate_title_with_urls(title, max_chars);
    }
    truncate_plain_title(title, max_chars)
}

fn truncate_plain_title(title: &str, max_chars: usize) -> String {
    if let Some((end, next)) = title.char_indices().nth(max_chars) {
        let head = &title[..end];
        let whole_words = if next.is_whitespace() {
            head
        } else {
            head.rsplit_once(char::is_whitespace)
                .map_or(head, |(whole, _)| whole)
        };
        format!("{}…", whole_words.trim_end())
    } else {
        title.to_string()
    }
}

fn truncate_title_with_urls(title: &str, max_chars: usize) -> String {
    use crate::ui::url_label::{TextPart, format_url, split_inline_urls};

    let parts = split_inline_urls(title);
    let mut out = String::with_capacity(title.len());
    let mut used = 0usize;
    let mut truncated = false;

    for part in parts {
        match part {
            TextPart::Plain(plain) | TextPart::InlineCode(plain) => {
                let len = plain.chars().count();
                if used + len <= max_chars {
                    out.push_str(plain);
                    used += len;
                } else {
                    let rem = max_chars.saturating_sub(used);
                    if rem > 0 {
                        let cut = truncate_plain_title(plain, rem);
                        out.push_str(cut.trim_end_matches('…'));
                    }
                    truncated = true;
                    break;
                }
            }
            TextPart::Url(raw) => {
                let visual_len = format_url(raw)
                    .map_or_else(|| raw.chars().count(), |f| f.short_title.chars().count());
                if used + visual_len <= max_chars || out.trim().is_empty() {
                    out.push_str(raw);
                    used += visual_len;
                } else {
                    truncated = true;
                    break;
                }
            }
        }
    }

    if truncated {
        format!("{}…", out.trim_end())
    } else {
        out
    }
}

/// Strips markdown markup from an agent's words so the card shows prose:
/// no `**`, backticks, `#`, `>`, `-`/`*` list markers, code fences or link
/// syntax. Each list item keeps its own line. Characters that belong to the
/// content (`/`, `_` in names, quotes, braces) stay.
pub fn plain_quote(text: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            continue;
        }
        let line = clean_inline(strip_block_markers(trimmed));
        let line = line.trim();
        if !line.is_empty() {
            lines.push(line.to_string());
        } else if trimmed.is_empty() && lines.last().is_some_and(|l| !l.is_empty()) {
            // One blank line keeps a paragraph break; a line that only held
            // markup (a cut-off "- *") is dropped.
            lines.push(String::new());
        }
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines.join("\n")
}

/// Drops leading heading `#`s, blockquote `>`s and one `-`/`*`/`+` list marker.
fn strip_block_markers(mut line: &str) -> &str {
    loop {
        let hashes = line.len() - line.trim_start_matches('#').len();
        if (1..=6).contains(&hashes) && line[hashes..].chars().next().is_none_or(|c| c == ' ') {
            line = line[hashes..].trim_start();
        } else if let Some(rest) = line.strip_prefix('>') {
            line = rest.trim_start();
        } else {
            break;
        }
    }
    for marker in ["- ", "* ", "+ "] {
        if let Some(rest) = line.strip_prefix(marker) {
            return rest.trim_start();
        }
    }
    line
}

/// Drops emphasis and code markup, and keeps only a link's label.
// ponytail: `__` bold is left alone so `__init__`-style names survive.
fn clean_inline(line: &str) -> String {
    let text = unlink(line)
        .replace("~~", "")
        .replace("**", "")
        .replace('`', "");
    let chars: Vec<char> = text.chars().collect();
    chars
        .iter()
        .enumerate()
        .filter(|&(i, &c)| c != '*' || is_operator_star(&chars, i))
        .map(|(_, &c)| c)
        .collect()
}

/// A `*` with whitespace on both sides (`a * b`) or word characters on both
/// sides (`2*3`) is content; one that opens or closes emphasis is markup.
fn is_operator_star(chars: &[char], i: usize) -> bool {
    let before = i.checked_sub(1).and_then(|j| chars.get(j));
    let after = chars.get(i + 1);
    match (before, after) {
        (Some(b), Some(a)) => {
            (b.is_whitespace() && a.is_whitespace()) || (b.is_alphanumeric() && a.is_alphanumeric())
        }
        _ => false,
    }
}

/// `[label](url)` becomes `label`; anything else stays as written.
fn unlink(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        if let Some(close) = after.find("](") {
            let label = &after[..close];
            let tail = &after[close + 2..];
            if let Some(end) = tail.find(')')
                && !label.contains('[')
            {
                out.push_str(&rest[..open]);
                out.push_str(label);
                rest = &tail[end + 1..];
                continue;
            }
        }
        out.push_str(&rest[..=open]);
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::{UiLang, clean_display_title, plain_quote};

    #[test]
    fn forwarded_title_uses_the_first_sentence_of_the_message() {
        let text = r#"[T3 Code: the agent in T3 thread "802a7903-f216-4b4b-92a6-6ca2b1c0cad5" sent this message, not the user.]

Fix the parser in src/cart.rs. Run the tests afterward."#;
        assert_eq!(
            clean_display_title(text, UiLang::En),
            "Fix the parser in src/cart.rs."
        );
    }

    #[test]
    fn forwarded_title_ignores_an_indented_instruction_block() {
        let text = r#"[T3 Code: the agent in T3 thread "802a7903-f216-4b4b-92a6-6ca2b1c0cad5" sent this message, not the user.]
Fix checkout
  <t3_code_instructions>Internal note</t3_code_instructions>"#;
        assert_eq!(clean_display_title(text, UiLang::En), "Fix checkout");
    }

    #[test]
    fn forwarded_title_uses_the_text_of_the_first_numbered_item() {
        let text = r#"[T3 Code: the agent in T3 thread "802a7903-f216-4b4b-92a6-6ca2b1c0cad5" sent this message, not the user.]
1. Fix checkout totals. 2. Run tests."#;
        assert_eq!(
            clean_display_title(text, UiLang::En),
            "Fix checkout totals."
        );
    }

    #[test]
    fn title_keeps_request_text_and_collapses_whitespace() {
        let text = "<t3_code_instructions>Use the orchestration tool.</t3_code_instructions>\n\
                    <user_request>\t## Perbaiki\n parser\t dan  jalankan uji </user_request>\n\
                    <t3_code_instructions>More metadata.</t3_code_instructions>";
        assert_eq!(
            clean_display_title(text, UiLang::Id),
            "Perbaiki parser dan jalankan uji"
        );
    }

    #[test]
    fn title_keeps_short_prompts_and_truncates_long_prompts_between_words() {
        let short = "Fix cart.rs. Keep the API stable.";
        assert_eq!(clean_display_title(short, UiLang::En), short);
        assert_eq!(
            clean_display_title("Add sky chart\r\nmore detail", UiLang::En),
            "Add sky chart"
        );
        assert_eq!(
            clean_display_title(
                "Explain how the café uses the current discount calculation for online orders before writing tests",
                UiLang::En
            ),
            "Explain how the café uses the current discount calculation for online orders…"
        );
    }

    #[test]
    fn title_uses_localized_fallback_when_no_request_is_captured() {
        assert_eq!(
            clean_display_title("<user_request>\n</user_request>", UiLang::En),
            "Agent session"
        );
        assert_eq!(
            clean_display_title("<t3_code_instructions>Truncated metadata", UiLang::Id),
            "Sesi agen"
        );
    }

    #[test]
    fn strips_bold_code_and_list_markers() {
        let text = "Tugas selesai. Di `C:/repo`:\n\n- **Validasi baru:** `scripts/check.js` wajib `host`.\n- **Merah:** gagal.\n- *";
        assert_eq!(
            plain_quote(text),
            "Tugas selesai. Di C:/repo:\n\nValidasi baru: scripts/check.js wajib host.\nMerah: gagal."
        );
    }

    #[test]
    fn strips_headings_quotes_fences_and_links() {
        let text = "## Ringkas\n> catatan\n```js\nconst a = 1;\n```\nLihat [docs](https://x.dev/a) dan ~~lama~~.";
        assert_eq!(
            plain_quote(text),
            "Ringkas\ncatatan\nconst a = 1;\nLihat docs dan lama."
        );
    }

    #[test]
    fn keeps_content_characters() {
        let text = "1. set `{\"port\": 8080}` in snake_case_name/path";
        assert_eq!(
            plain_quote(text),
            "1. set {\"port\": 8080} in snake_case_name/path"
        );
    }

    #[test]
    fn keeps_an_asterisk_that_is_an_operator() {
        assert_eq!(plain_quote("diedit menjadi a * b"), "diedit menjadi a * b");
        assert_eq!(
            plain_quote("hasil 2*3 dan *miring*"),
            "hasil 2*3 dan miring"
        );
    }

    #[test]
    fn collapses_blank_lines_and_trims() {
        assert_eq!(plain_quote("\n\na\n\n\n\nb\n\n"), "a\n\nb");
        assert_eq!(plain_quote("- *"), "");
    }

    #[test]
    fn role_preamble_is_stripped_and_anchor_differentiates_duplicate_titles() {
        let rater1 =
            "Act as the review sub-agent (Rater 1) for this task.\n\nAudit 20 proposed rules.";
        let rater2 =
            "Act as the review sub-agent (Rater 2) for this task.\n\nAudit 20 proposed rules.";
        let t1 = clean_display_title(rater1, UiLang::En);
        let t2 = clean_display_title(rater2, UiLang::En);
        assert_eq!(t1, "Audit 20 proposed rules. (Rater 1)");
        assert_eq!(t2, "Audit 20 proposed rules. (Rater 2)");
        assert_ne!(t1, t2);

        let generic = "Act as the review sub-agent for this task.\n\nAudit rules.";
        assert_eq!(clean_display_title(generic, UiLang::En), "Audit rules.");

        let versioned = "You are a careful reviewer for Benchmark v9.\n\nRun the suite.";
        assert_eq!(
            clean_display_title(versioned, UiLang::En),
            "Run the suite. Benchmark v9"
        );
    }

    #[test]
    fn orca_block_and_t3_wrapper_are_stripped_from_title() {
        let orca = "[Orca: your other chats active in the last 48 h, newest first.]\n<<<\n- chat-1: working\n>>>\nFix the flaky timeout.";
        assert_eq!(
            clean_display_title(orca, UiLang::En),
            "Fix the flaky timeout."
        );

        let t3 = "[T3 Code: the agent in T3 thread \"abc\" sent this message, not the user.]\nCheck redact.ts for CRLF bypasses. Then run tests.";
        assert_eq!(
            clean_display_title(t3, UiLang::En),
            "Check redact.ts for CRLF bypasses."
        );
    }

    #[test]
    fn title_with_long_urls_preserves_full_urls_using_short_visual_budget() {
        let prompt = "Review https://github.com/poggufanz/rocky/pull/125 and check https://vercel.com/blog/design-engineering-at-vercel";
        assert_eq!(clean_display_title(prompt, UiLang::En), prompt);
    }
}
