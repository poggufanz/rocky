//! Plain text for Desk titles and agent quotes.

use crate::i18n::{CardMsg, UiLang, card_text};

pub(crate) const TITLE_MAX_CHARS: usize = 80;

/// Makes a display title from a recorded prompt.
pub(crate) fn clean_display_title(text: &str, lang: UiLang) -> String {
    const T3_PREFIX: &str = "[T3 Code: the agent in T3 thread \"";
    const T3_SUFFIX: &str = "\" sent this message, not the user.]";
    const INSTRUCTIONS_OPEN: &str = "<t3_code_instructions>";
    const INSTRUCTIONS_CLOSE: &str = "</t3_code_instructions>";
    const REQUEST_OPEN: &str = "<user_request>";
    const REQUEST_CLOSE: &str = "</user_request>";

    let mut body = text.trim_start();
    let mut wrapped = false;
    loop {
        let rest = if let Some(rest) = body.strip_prefix(T3_PREFIX) {
            rest.split_once(T3_SUFFIX).map_or("", |(_, rest)| rest)
        } else if let Some(rest) = body.strip_prefix(INSTRUCTIONS_OPEN) {
            rest.split_once(INSTRUCTIONS_CLOSE)
                .map_or("", |(_, rest)| rest)
        } else if let Some(rest) = body.strip_prefix(REQUEST_OPEN) {
            rest.split_once(REQUEST_CLOSE)
                .map_or(rest, |(request, _)| request)
        } else {
            break;
        };
        wrapped = true;
        body = rest.trim_start();
    }
    let mut lines = body.split(['\r', '\n']);
    let normalized = std::iter::once(lines.next().unwrap_or_default())
        .chain(
            lines.take_while(|line| wrapped && !line.trim_start().starts_with(INSTRUCTIONS_OPEN)),
        )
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
    if wrapped
        && let Some((end, _)) = title
            .match_indices(['.', '!', '?'])
            .find(|(i, _)| title[i + 1..].starts_with(' '))
    {
        title = &title[..=end];
    }
    truncate_title(title, TITLE_MAX_CHARS)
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
            TextPart::Plain(plain) => {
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
    fn title_with_long_urls_preserves_full_urls_using_short_visual_budget() {
        let prompt = "Review https://github.com/poggufanz/rocky/pull/125 and check https://vercel.com/blog/design-engineering-at-vercel";
        assert_eq!(clean_display_title(prompt, UiLang::En), prompt);
    }
}
