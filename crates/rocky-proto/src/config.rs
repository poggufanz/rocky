//! Shared wire types for public/write-only Desk configuration and interactive Syntax Packs.

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicDeskConfig {
    pub ai_enabled: bool,
    pub ai_provider: String,
    pub ai_model: String,
    pub ai_exposure: String,
    pub decision_engine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jev_provider: Option<String>,
    pub watch_notify: bool,
    pub check_registry: bool,
    pub byok_provider: String,
    pub byok_endpoint: String,
    pub byok_model: String,
    pub has_byok_key: bool,
    pub has_jev_key: bool,
    pub has_openrouter_key: bool,
    pub jev_key_env_override: bool,
    pub openrouter_key_env_override: bool,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_exposure: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_engine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jev_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_notify: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_registry: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byok_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byok_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byok_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_byok_key: Option<String>,
    #[serde(default)]
    pub clear_byok_key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_jev_key: Option<String>,
    #[serde(default)]
    pub clear_jev_key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_openrouter_key: Option<String>,
    #[serde(default)]
    pub clear_openrouter_key: bool,
}

impl fmt::Debug for ConfigPatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfigPatch")
            .field("ai_enabled", &self.ai_enabled)
            .field("ai_model", &self.ai_model)
            .field("ai_exposure", &self.ai_exposure)
            .field("decision_engine", &self.decision_engine)
            .field("jev_provider", &self.jev_provider)
            .field("watch_notify", &self.watch_notify)
            .field("check_registry", &self.check_registry)
            .field("byok_provider", &self.byok_provider)
            .field("byok_endpoint", &self.byok_endpoint)
            .field("byok_model", &self.byok_model)
            .field(
                "set_byok_key",
                &self.set_byok_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("clear_byok_key", &self.clear_byok_key)
            .field(
                "set_jev_key",
                &self.set_jev_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("clear_jev_key", &self.clear_jev_key)
            .field(
                "set_openrouter_key",
                &self.set_openrouter_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("clear_openrouter_key", &self.clear_openrouter_key)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackSummary {
    pub id: String,
    pub name: String,
    pub version: String,
    pub language: String,
    pub concept_count: u32,
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackAction {
    Add,
    Remove,
}

#[cfg(test)]
mod tests {
    use super::ConfigPatch;

    #[test]
    fn config_patch_debug_redacts_secrets() {
        let patch = ConfigPatch {
            ai_enabled: Some(true),
            set_byok_key: Some("sk-byok-super-secret-value".into()),
            set_jev_key: Some("ts-jev-super-secret-value".into()),
            set_openrouter_key: Some("sk-or-super-secret-value".into()),
            ..ConfigPatch::default()
        };
        let rendered = format!("{patch:?}");
        assert!(!rendered.contains("sk-byok-super-secret-value"));
        assert!(!rendered.contains("ts-jev-super-secret-value"));
        assert!(!rendered.contains("sk-or-super-secret-value"));
        assert!(rendered.contains("[REDACTED]"));
        assert_eq!(rendered.matches("[REDACTED]").count(), 3);
    }
}
