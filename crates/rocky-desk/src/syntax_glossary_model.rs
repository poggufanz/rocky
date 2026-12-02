//! The installed syntax dictionary as last served by the daemon.
//!
//! Both the snapshot and the incremental `SyntaxGlossary` message replace the
//! whole view: a pack removed since the previous message takes its entries with
//! it, so a chip can never outlive the dictionary text that explains it.

use std::collections::BTreeMap;

use rocky_proto::pipe::{GlossaryEntry, LocalizedText, PackInfo, SyntaxGlossary};

use crate::i18n::UiLang;

/// The installed packs and every entry they serve, indexed by wire concept.
#[derive(Debug, Default)]
pub struct SyntaxGlossaryModel {
    packs: Vec<PackInfo>,
    entries: BTreeMap<u8, GlossaryEntry>,
}

impl SyntaxGlossaryModel {
    /// Creates an empty dictionary: no packs, so no concept has text.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the whole dictionary with the last one the daemon served.
    pub fn replace(&mut self, glossary: SyntaxGlossary) {
        self.packs = glossary.packs;
        self.entries = glossary
            .entries
            .into_iter()
            .map(|entry| (entry.concept, entry))
            .collect();
    }

    /// The entry served for a wire concept, when an installed pack covers it.
    pub fn entry(&self, concept: u8) -> Option<&GlossaryEntry> {
        self.entries.get(&concept)
    }

    /// Title, summary, and best practice in `lang`, falling back to English.
    pub fn text(&self, concept: u8, lang: UiLang) -> Option<(&str, &str, &str)> {
        let entry = self.entry(concept)?;
        Some((
            localized(&entry.title, lang),
            localized(&entry.summary, lang),
            localized(&entry.best_practice, lang),
        ))
    }

    /// The recall question served for a wire concept, when its pack has one.
    pub fn recall(&self, concept: u8, lang: UiLang) -> Option<&str> {
        let recall = self.entry(concept)?.recall.as_ref()?;
        Some(localized(recall, lang))
    }

    /// Installed packs in the order the daemon served them.
    pub fn packs(&self) -> &[PackInfo] {
        &self.packs
    }
}

fn localized(text: &LocalizedText, lang: UiLang) -> &str {
    let (preferred, fallback) = match lang {
        UiLang::En => (&text.en, &text.id),
        UiLang::Id => (&text.id, &text.en),
    };
    if preferred.is_empty() {
        fallback
    } else {
        preferred
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn localized(en: &str, id: &str) -> LocalizedText {
        LocalizedText {
            en: en.to_string(),
            id: id.to_string(),
        }
    }

    fn entry(concept: u8, pack: &str, title_en: &str, title_id: &str) -> GlossaryEntry {
        GlossaryEntry {
            concept,
            pack: pack.to_string(),
            title: localized(title_en, title_id),
            summary: localized("English summary.", "Ringkasan Indonesia."),
            best_practice: localized("English practice.", "Praktik Indonesia."),
            recall: None,
            link: "https://example.com/docs".to_string(),
        }
    }

    fn pack(id: &str, version: &str) -> PackInfo {
        PackInfo {
            id: id.to_string(),
            version: version.to_string(),
            pinned: true,
        }
    }

    #[test]
    fn text_follows_ui_language() {
        let mut model = SyntaxGlossaryModel::new();
        model.replace(SyntaxGlossary {
            packs: vec![pack("rust", "1.0.0")],
            entries: vec![entry(20, "rust@1.0.0", "Option type", "Tipe Option")],
        });

        assert_eq!(
            model.text(20, UiLang::En),
            Some(("Option type", "English summary.", "English practice."))
        );
        assert_eq!(
            model.text(20, UiLang::Id),
            Some(("Tipe Option", "Ringkasan Indonesia.", "Praktik Indonesia."))
        );
    }

    #[test]
    fn glossary_model_returns_recall_text() {
        let mut model = SyntaxGlossaryModel::new();
        let mut with_recall = entry(35, "rust@1.2.0", "Type path", "Jalur tipe");
        with_recall.recall = Some(localized(
            "What does :: do in this path?",
            "Apa fungsi :: di path ini?",
        ));
        model.replace(SyntaxGlossary {
            packs: vec![pack("rust", "1.2.0")],
            entries: vec![
                with_recall,
                entry(20, "rust@1.2.0", "Try operator", "Operator try"),
            ],
        });

        assert_eq!(
            model.recall(35, UiLang::Id),
            Some("Apa fungsi :: di path ini?")
        );
        assert_eq!(
            model.recall(35, UiLang::En),
            Some("What does :: do in this path?")
        );
        assert_eq!(model.recall(20, UiLang::En), None);
        assert_eq!(model.recall(99, UiLang::En), None);
    }

    #[test]
    fn unknown_concept_has_no_text() {
        let mut model = SyntaxGlossaryModel::new();
        model.replace(SyntaxGlossary {
            packs: vec![pack("rust", "1.0.0")],
            entries: vec![entry(20, "rust@1.0.0", "Option type", "Tipe Option")],
        });

        assert!(model.entry(99).is_none());
        assert_eq!(model.text(99, UiLang::En), None);
        assert_eq!(model.text(255, UiLang::Id), None);
    }

    #[test]
    fn replace_drops_entries_from_removed_packs() {
        let mut model = SyntaxGlossaryModel::new();
        model.replace(SyntaxGlossary {
            packs: vec![pack("rust", "1.0.0")],
            entries: vec![entry(20, "rust@1.0.0", "Option type", "Tipe Option")],
        });
        assert_eq!(model.packs(), &[pack("rust", "1.0.0")]);
        assert!(model.entry(20).is_some());

        model.replace(SyntaxGlossary {
            packs: vec![pack("typescript", "1.0.0")],
            entries: vec![entry(
                0,
                "typescript@1.0.0",
                "Optional property",
                "Properti opsional",
            )],
        });

        assert_eq!(model.packs(), &[pack("typescript", "1.0.0")]);
        assert!(model.entry(20).is_none());
        assert!(model.entry(0).is_some());
    }
}
