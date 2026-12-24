//! Pure state machine for Protocol v11 Desk Settings:
//! AI (Local Ollama & BYOK cloud), Decision Engine / Jev, Watch & Check toggles,
//! and interactive Syntax Packs (`PackList` / `PackAct`).
//!
//! Security contract:
//! - Write-only API key buffers (`byok_key_buf`, `jev_key_buf`, `openrouter_key_buf`)
//!   are redacted in `Debug` output, cleared immediately on submit or clear, and cleared
//!   whenever the user leaves Settings.
//! - Raw API keys are never rendered, logged, persisted, or placed in tooltips.

use std::collections::BTreeMap;
use std::fmt;

use rocky_proto::config::{ConfigPatch, PackAction, PackSummary, PublicDeskConfig};
use rocky_proto::pipe::{ClientMsg, ServerMsg};

use crate::search_input::{Key, SearchInput};

/// Timeout before an unanswered config or pack request surfaces an error.
pub const DESK_CONFIG_TIMEOUT_MS: u64 = 15_000;

/// Which editable text or secret input in Settings currently holds focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsTextField {
    AiModel,
    ByokEndpoint,
    ByokModel,
    ByokKey,
    JevKey,
    OpenRouterKey,
}

impl SettingsTextField {
    pub const fn is_secret(self) -> bool {
        matches!(self, Self::ByokKey | Self::JevKey | Self::OpenRouterKey)
    }
}

/// Which secret key slot is targeted by a Save/Clear action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretKeySlot {
    Byok,
    Jev,
    OpenRouter,
}

/// UI actions emitted by the Settings AI/Decision/Watch-Check/Syntax-Packs controls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeskConfigUiAction {
    RefreshConfig,
    RefreshPacks,
    FocusField(SettingsTextField),
    ToggleAiEnabled,
    SaveAiModel,
    SetAiExposure(String),
    SetByokProvider(String),
    SaveByokEndpoint,
    SaveByokModel,
    SaveSecret(SecretKeySlot),
    AskClearSecret(SecretKeySlot),
    CancelClearSecret,
    ConfirmClearSecret(SecretKeySlot),
    SetDecisionEngine(String),
    SetJevProvider(String),
    ToggleWatchNotify,
    ToggleCheckRegistry,
    PackAct { pack_id: String, action: PackAction },
    AskRemovePack { pack_id: String },
    CancelRemovePack,
    ConfirmRemovePack { pack_id: String },
    DismissError,
}

/// Client-side state for Protocol v11 Settings (`ConfigState` & `PackList`).
#[derive(Default)]
pub struct DeskConfigModel {
    config: Option<PublicDeskConfig>,
    packs: Vec<PackSummary>,
    packs_loaded: bool,
    pending_config_get: Option<(u64, u64)>,
    pending_config_set: Option<(u64, u64)>,
    pending_pack_list: Option<(u64, u64)>,
    pending_pack_acts: BTreeMap<u64, (String, PackAction, u64)>,
    config_error: Option<String>,
    packs_error: Option<String>,
    /// Secret slot awaiting clear confirmation, if any.
    clear_key_ask: Option<SecretKeySlot>,
    /// Pack id awaiting remove confirmation, if any.
    pack_remove_ask: Option<String>,
    // Editable non-secret drafts synchronized from `PublicDeskConfig`.
    ai_model_draft: SearchInput,
    byok_endpoint_draft: SearchInput,
    byok_model_draft: SearchInput,
    // Write-only secret buffers. Cleared on submit, clear, and leaving Settings.
    byok_key_buf: SearchInput,
    jev_key_buf: SearchInput,
    openrouter_key_buf: SearchInput,
}

impl fmt::Debug for DeskConfigModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeskConfigModel")
            .field("config", &self.config)
            .field("packs_len", &self.packs.len())
            .field("packs_loaded", &self.packs_loaded)
            .field("config_error", &self.config_error)
            .field("packs_error", &self.packs_error)
            .field("clear_key_ask", &self.clear_key_ask)
            .field("pack_remove_ask", &self.pack_remove_ask)
            .field("ai_model_draft", &self.ai_model_draft.text)
            .field("byok_endpoint_draft", &self.byok_endpoint_draft.text)
            .field("byok_model_draft", &self.byok_model_draft.text)
            .field("byok_key_buf", &"[REDACTED]")
            .field("jev_key_buf", &"[REDACTED]")
            .field("openrouter_key_buf", &"[REDACTED]")
            .finish()
    }
}

impl DeskConfigModel {
    pub fn config(&self) -> Option<&PublicDeskConfig> {
        self.config.as_ref()
    }

    pub fn packs(&self) -> &[PackSummary] {
        &self.packs
    }

    pub fn packs_loaded(&self) -> bool {
        self.packs_loaded
    }

    pub fn config_loading(&self) -> bool {
        self.pending_config_get.is_some()
    }

    pub fn config_saving(&self) -> bool {
        self.pending_config_set.is_some()
    }

    pub fn packs_loading(&self) -> bool {
        self.pending_pack_list.is_some()
    }

    pub fn is_pack_busy(&self, pack_id: &str) -> bool {
        self.pending_pack_acts
            .values()
            .any(|(id, _, _)| id == pack_id)
    }

    pub fn config_error(&self) -> Option<&str> {
        self.config_error.as_deref()
    }

    pub fn packs_error(&self) -> Option<&str> {
        self.packs_error.as_deref()
    }

    pub fn field_text(&self, field: SettingsTextField) -> &str {
        match field {
            SettingsTextField::AiModel => &self.ai_model_draft.text,
            SettingsTextField::ByokEndpoint => &self.byok_endpoint_draft.text,
            SettingsTextField::ByokModel => &self.byok_model_draft.text,
            // Callers must never render secret text directly; use `secret_mask` instead.
            SettingsTextField::ByokKey
            | SettingsTextField::JevKey
            | SettingsTextField::OpenRouterKey => "",
        }
    }

    /// Returns a bullet mask (`••••`) with one bullet per typed character in a secret buffer.
    /// Never exposes raw secret characters.
    pub fn secret_mask(&self, slot: SecretKeySlot) -> String {
        let len = self.secret_buf(slot).text.chars().count();
        "\u{2022}".repeat(len)
    }

    pub fn secret_has_input(&self, slot: SecretKeySlot) -> bool {
        !self.secret_buf(slot).text.trim().is_empty()
    }

    fn secret_buf(&self, slot: SecretKeySlot) -> &SearchInput {
        match slot {
            SecretKeySlot::Byok => &self.byok_key_buf,
            SecretKeySlot::Jev => &self.jev_key_buf,
            SecretKeySlot::OpenRouter => &self.openrouter_key_buf,
        }
    }

    fn secret_buf_mut(&mut self, slot: SecretKeySlot) -> &mut SearchInput {
        match slot {
            SecretKeySlot::Byok => &mut self.byok_key_buf,
            SecretKeySlot::Jev => &mut self.jev_key_buf,
            SecretKeySlot::OpenRouter => &mut self.openrouter_key_buf,
        }
    }

    pub fn field_input(&self, field: SettingsTextField) -> &SearchInput {
        match field {
            SettingsTextField::AiModel => &self.ai_model_draft,
            SettingsTextField::ByokEndpoint => &self.byok_endpoint_draft,
            SettingsTextField::ByokModel => &self.byok_model_draft,
            SettingsTextField::ByokKey => &self.byok_key_buf,
            SettingsTextField::JevKey => &self.jev_key_buf,
            SettingsTextField::OpenRouterKey => &self.openrouter_key_buf,
        }
    }

    /// Applies one keystroke or paste event to `field`. Returns `true` when content changed.
    pub fn apply_field_key(&mut self, field: SettingsTextField, key: Key<'_>) -> bool {
        let target = match field {
            SettingsTextField::AiModel => &mut self.ai_model_draft,
            SettingsTextField::ByokEndpoint => &mut self.byok_endpoint_draft,
            SettingsTextField::ByokModel => &mut self.byok_model_draft,
            SettingsTextField::ByokKey => &mut self.byok_key_buf,
            SettingsTextField::JevKey => &mut self.jev_key_buf,
            SettingsTextField::OpenRouterKey => &mut self.openrouter_key_buf,
        };
        let next = target.apply(key);
        if next == *target {
            return false;
        }
        *target = next;
        true
    }

    /// Immediately clears all write-only secret buffers.
    /// Must be called on leaving Settings and on disconnect/close.
    pub fn clear_secrets(&mut self) {
        self.byok_key_buf.text.clear();
        self.jev_key_buf.text.clear();
        self.openrouter_key_buf.text.clear();
        self.clear_key_ask = None;
        self.pack_remove_ask = None;
    }

    pub fn ask_clear_secret(&mut self, slot: SecretKeySlot) {
        self.clear_key_ask = Some(slot);
    }

    pub fn cancel_clear_secret(&mut self) {
        self.clear_key_ask = None;
    }

    /// The secret slot awaiting its second step, if any.
    pub fn clear_secret_asked(&self) -> Option<SecretKeySlot> {
        self.clear_key_ask
    }

    /// Second step. True only when `slot` was asked first.
    pub fn confirm_clear_secret(&mut self, slot: SecretKeySlot) -> bool {
        if self.clear_key_ask == Some(slot) {
            self.clear_key_ask = None;
            return true;
        }
        false
    }

    pub fn ask_remove_pack(&mut self, pack_id: &str) {
        self.pack_remove_ask = Some(pack_id.to_string());
    }

    pub fn cancel_remove_pack(&mut self) {
        self.pack_remove_ask = None;
    }

    /// The pack id awaiting its second step, if any.
    pub fn pack_remove_asked(&self) -> Option<&str> {
        self.pack_remove_ask.as_deref()
    }

    /// Second step. True only when `pack_id` was asked first.
    pub fn confirm_remove_pack(&mut self, pack_id: &str) -> bool {
        if self.pack_remove_ask.as_deref() == Some(pack_id) {
            self.pack_remove_ask = None;
            return true;
        }
        false
    }

    pub fn dismiss_errors(&mut self) {
        self.config_error = None;
        self.packs_error = None;
    }

    pub fn set_config_error(&mut self, message: String) {
        self.config_error = Some(message);
    }

    pub fn set_packs_error(&mut self, message: String) {
        self.packs_error = Some(message);
    }

    pub fn build_config_get(&mut self, id: u64, now_ms: u64) -> Option<ClientMsg> {
        if self.pending_config_get.is_some() {
            return None;
        }
        self.config_error = None;
        self.pending_config_get = Some((id, now_ms));
        Some(ClientMsg::ConfigGet { id })
    }

    pub fn build_pack_list(&mut self, id: u64, now_ms: u64) -> Option<ClientMsg> {
        if self.pending_pack_list.is_some() {
            return None;
        }
        self.packs_error = None;
        self.pending_pack_list = Some((id, now_ms));
        Some(ClientMsg::PackList { id })
    }

    pub fn build_config_set(&mut self, id: u64, patch: ConfigPatch, now_ms: u64) -> ClientMsg {
        self.config_error = None;
        self.pending_config_set = Some((id, now_ms));
        ClientMsg::ConfigSet { id, patch }
    }

    /// Consumes and immediately clears the secret buffer for `slot`, returning a `ConfigSet` message.
    /// Returns `None` if the trimmed buffer is empty.
    pub fn build_save_secret(
        &mut self,
        id: u64,
        slot: SecretKeySlot,
        now_ms: u64,
    ) -> Option<ClientMsg> {
        let raw = std::mem::take(&mut self.secret_buf_mut(slot).text);
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() {
            return None;
        }
        let mut patch = ConfigPatch::default();
        match slot {
            SecretKeySlot::Byok => patch.set_byok_key = Some(trimmed),
            SecretKeySlot::Jev => patch.set_jev_key = Some(trimmed),
            SecretKeySlot::OpenRouter => patch.set_openrouter_key = Some(trimmed),
        }
        Some(self.build_config_set(id, patch, now_ms))
    }

    /// Immediately clears the secret buffer for `slot` and builds a `clear_*_key` `ConfigSet` message.
    pub fn build_clear_secret(&mut self, id: u64, slot: SecretKeySlot, now_ms: u64) -> ClientMsg {
        if self.clear_key_ask == Some(slot) {
            self.clear_key_ask = None;
        }
        self.secret_buf_mut(slot).text.clear();
        let mut patch = ConfigPatch::default();
        match slot {
            SecretKeySlot::Byok => patch.clear_byok_key = true,
            SecretKeySlot::Jev => patch.clear_jev_key = true,
            SecretKeySlot::OpenRouter => patch.clear_openrouter_key = true,
        }
        self.build_config_set(id, patch, now_ms)
    }

    pub fn build_pack_act(
        &mut self,
        id: u64,
        pack_id: String,
        action: PackAction,
        now_ms: u64,
    ) -> Option<ClientMsg> {
        if self.is_pack_busy(&pack_id) {
            return None;
        }
        if matches!(action, PackAction::Remove) && self.pack_remove_ask.as_deref() == Some(&pack_id)
        {
            self.pack_remove_ask = None;
        }
        self.packs_error = None;
        self.pending_pack_acts
            .insert(id, (pack_id.clone(), action, now_ms));
        Some(ClientMsg::PackAct {
            id,
            pack_id,
            action,
        })
    }

    /// Applies incoming `ConfigState`, `PackList`, and `Ack` server messages.
    pub fn on_server_msg(&mut self, msg: &ServerMsg) -> bool {
        match msg {
            ServerMsg::ConfigState { id, config } => {
                if let Some(reply_id) = id
                    && self
                        .pending_config_get
                        .is_some_and(|(pid, _)| pid == *reply_id)
                {
                    self.pending_config_get = None;
                }
                if id.is_none() {
                    self.pending_config_set = None;
                }
                self.sync_drafts_from_config(config);
                self.config = Some(config.clone());
                self.config_error = None;
                true
            }
            ServerMsg::PackList { id, packs } => {
                if let Some(reply_id) = id
                    && self
                        .pending_pack_list
                        .is_some_and(|(pid, _)| pid == *reply_id)
                {
                    self.pending_pack_list = None;
                }
                self.packs = packs.clone();
                self.packs_loaded = true;
                self.packs_error = None;
                if self
                    .pack_remove_ask
                    .as_ref()
                    .is_some_and(|id| !packs.iter().any(|p| &p.id == id && p.installed))
                {
                    self.pack_remove_ask = None;
                }
                true
            }
            ServerMsg::Ack { id, ok, error, .. } => {
                if self.pending_config_get.is_some_and(|(pid, _)| pid == *id) {
                    self.pending_config_get = None;
                    if !*ok {
                        self.config_error = Some(
                            error
                                .clone()
                                .unwrap_or_else(|| "Failed to load configuration".to_string()),
                        );
                    }
                    return true;
                }
                if self.pending_config_set.is_some_and(|(pid, _)| pid == *id) {
                    self.pending_config_set = None;
                    if !*ok {
                        self.config_error = Some(
                            error
                                .clone()
                                .unwrap_or_else(|| "Failed to save configuration".to_string()),
                        );
                    }
                    return true;
                }
                if self.pending_pack_list.is_some_and(|(pid, _)| pid == *id) {
                    self.pending_pack_list = None;
                    if !*ok {
                        self.packs_error = Some(
                            error
                                .clone()
                                .unwrap_or_else(|| "Failed to load syntax packs".to_string()),
                        );
                    }
                    return true;
                }
                if self.pending_pack_acts.remove(id).is_some() {
                    if !*ok {
                        self.packs_error = Some(
                            error
                                .clone()
                                .unwrap_or_else(|| "Failed to update syntax pack".to_string()),
                        );
                    }
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    fn sync_drafts_from_config(&mut self, next: &PublicDeskConfig) {
        let prev = self.config.as_ref();
        if prev.is_none() || prev.is_some_and(|p| p.ai_model == self.ai_model_draft.text) {
            self.ai_model_draft.text = next.ai_model.clone();
        }
        if prev.is_none() || prev.is_some_and(|p| p.byok_endpoint == self.byok_endpoint_draft.text)
        {
            self.byok_endpoint_draft.text = next.byok_endpoint.clone();
        }
        if prev.is_none() || prev.is_some_and(|p| p.byok_model == self.byok_model_draft.text) {
            self.byok_model_draft.text = next.byok_model.clone();
        }
    }

    pub fn expire(&mut self, now_ms: u64, timeout_label: &str) -> bool {
        let mut changed = false;
        if self
            .pending_config_get
            .is_some_and(|(_, at)| now_ms.saturating_sub(at) > DESK_CONFIG_TIMEOUT_MS)
        {
            self.pending_config_get = None;
            self.config_error = Some(timeout_label.to_string());
            changed = true;
        }
        if self
            .pending_config_set
            .is_some_and(|(_, at)| now_ms.saturating_sub(at) > DESK_CONFIG_TIMEOUT_MS)
        {
            self.pending_config_set = None;
            self.config_error = Some(timeout_label.to_string());
            changed = true;
        }
        if self
            .pending_pack_list
            .is_some_and(|(_, at)| now_ms.saturating_sub(at) > DESK_CONFIG_TIMEOUT_MS)
        {
            self.pending_pack_list = None;
            self.packs_error = Some(timeout_label.to_string());
            changed = true;
        }
        let expired_packs: Vec<u64> = self
            .pending_pack_acts
            .iter()
            .filter(|(_, (_, _, at))| now_ms.saturating_sub(*at) > DESK_CONFIG_TIMEOUT_MS)
            .map(|(id, _)| *id)
            .collect();
        if !expired_packs.is_empty() {
            for id in expired_packs {
                self.pending_pack_acts.remove(&id);
            }
            self.packs_error = Some(timeout_label.to_string());
            changed = true;
        }
        changed
    }

    pub fn on_disconnect(&mut self) {
        self.pending_config_get = None;
        self.pending_config_set = None;
        self.pending_pack_list = None;
        self.pending_pack_acts.clear();
        self.clear_secrets();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_config() -> PublicDeskConfig {
        PublicDeskConfig {
            ai_enabled: true,
            ai_provider: "ollama".into(),
            ai_model: "qwen2.5:7b".into(),
            ai_exposure: "sanitized".into(),
            decision_engine: "heuristic".into(),
            jev_provider: Some("typesafe".into()),
            watch_notify: true,
            check_registry: false,
            byok_provider: "openai".into(),
            byok_endpoint: "https://api.openai.com/v1".into(),
            byok_model: "gpt-4o-mini".into(),
            has_byok_key: false,
            has_jev_key: true,
            has_openrouter_key: false,
            jev_key_env_override: false,
            openrouter_key_env_override: true,
        }
    }

    #[test]
    fn secret_buffers_are_masked_redacted_and_cleared_immediately_on_submit() {
        let mut model = DeskConfigModel::default();
        assert!(model.apply_field_key(SettingsTextField::ByokKey, Key::Char("sk-secret-12345")));
        assert!(model.apply_field_key(SettingsTextField::JevKey, Key::Char("ts-secret-999")));
        assert!(model.apply_field_key(
            SettingsTextField::OpenRouterKey,
            Key::Char("sk-or-secret-abc")
        ));

        // Mask never exposes raw characters; Debug redacts all secret buffers.
        assert_eq!(
            model.secret_mask(SecretKeySlot::Byok),
            "\u{2022}".repeat(15)
        );
        assert_eq!(model.field_text(SettingsTextField::ByokKey), "");
        let dbg = format!("{model:?}");
        assert!(!dbg.contains("sk-secret-12345"));
        assert!(!dbg.contains("ts-secret-999"));
        assert!(!dbg.contains("sk-or-secret-abc"));
        assert_eq!(dbg.matches("[REDACTED]").count(), 3);

        // Submit immediately clears the buffer.
        let msg = model
            .build_save_secret(10, SecretKeySlot::Byok, 100)
            .expect("save secret msg");
        assert!(!model.secret_has_input(SecretKeySlot::Byok));
        assert_eq!(model.secret_mask(SecretKeySlot::Byok), "");
        assert!(matches!(
            msg,
            ClientMsg::ConfigSet {
                id: 10,
                patch: ConfigPatch {
                    set_byok_key: Some(ref k),
                    ..
                }
            } if k == "sk-secret-12345"
        ));

        // Leaving Settings clears all remaining secret buffers.
        model.clear_secrets();
        assert!(!model.secret_has_input(SecretKeySlot::Jev));
        assert!(!model.secret_has_input(SecretKeySlot::OpenRouter));
    }

    #[test]
    fn clear_secret_clears_buffer_and_sends_clear_flag() {
        let mut model = DeskConfigModel::default();
        model.apply_field_key(SettingsTextField::JevKey, Key::Char("draft-key"));
        let msg = model.build_clear_secret(20, SecretKeySlot::Jev, 200);
        assert!(!model.secret_has_input(SecretKeySlot::Jev));
        assert!(matches!(
            msg,
            ClientMsg::ConfigSet {
                id: 20,
                patch: ConfigPatch {
                    clear_jev_key: true,
                    set_jev_key: None,
                    ..
                }
            }
        ));
    }

    #[test]
    fn config_state_and_pack_list_roundtrip() {
        let mut model = DeskConfigModel::default();
        let _ = model.build_config_get(1, 100).unwrap();
        assert!(model.config_loading());
        let cfg = sample_config();
        assert!(model.on_server_msg(&ServerMsg::ConfigState {
            id: Some(1),
            config: cfg.clone(),
        }));
        assert!(!model.config_loading());
        assert_eq!(model.config(), Some(&cfg));
        assert_eq!(model.field_text(SettingsTextField::AiModel), "qwen2.5:7b");
        assert_eq!(
            model.field_text(SettingsTextField::ByokModel),
            "gpt-4o-mini"
        );

        let _ = model.build_pack_list(2, 110).unwrap();
        let pack = PackSummary {
            id: "rust-core".into(),
            name: "Rust Core".into(),
            version: "1.0.0".into(),
            language: "rust".into(),
            concept_count: 18,
            installed: false,
            installed_version: None,
        };
        assert!(model.on_server_msg(&ServerMsg::PackList {
            id: Some(2),
            packs: vec![pack],
        }));
        assert!(model.packs_loaded());
        assert_eq!(model.packs().len(), 1);

        let act = model
            .build_pack_act(3, "rust-core".into(), PackAction::Add, 120)
            .expect("pack act");
        assert!(matches!(
            act,
            ClientMsg::PackAct {
                id: 3,
                action: PackAction::Add,
                ..
            }
        ));
        assert!(model.is_pack_busy("rust-core"));
        assert!(model.on_server_msg(&ServerMsg::Ack {
            id: 3,
            ok: true,
            error: None,
            cleanup_errors: 0,
            notes: Vec::new(),
        }));
        assert!(!model.is_pack_busy("rust-core"));
    }

    #[test]
    fn clear_secret_needs_its_own_confirmation() {
        let mut model = DeskConfigModel::default();
        assert!(!model.confirm_clear_secret(SecretKeySlot::Byok));
        model.ask_clear_secret(SecretKeySlot::Byok);
        assert_eq!(model.clear_secret_asked(), Some(SecretKeySlot::Byok));
        // A different slot cannot confirm another slot's ask.
        assert!(!model.confirm_clear_secret(SecretKeySlot::Jev));
        assert_eq!(model.clear_secret_asked(), Some(SecretKeySlot::Byok));
        model.cancel_clear_secret();
        assert_eq!(model.clear_secret_asked(), None);
        assert!(!model.confirm_clear_secret(SecretKeySlot::Byok));
        model.ask_clear_secret(SecretKeySlot::Jev);
        assert!(model.confirm_clear_secret(SecretKeySlot::Jev));
        assert_eq!(model.clear_secret_asked(), None);
        // Leaving Settings drops a pending ask.
        model.ask_clear_secret(SecretKeySlot::OpenRouter);
        model.clear_secrets();
        assert_eq!(model.clear_secret_asked(), None);
    }

    #[test]
    fn remove_pack_needs_its_own_confirmation() {
        let mut model = DeskConfigModel::default();
        assert!(!model.confirm_remove_pack("rust-core"));
        model.ask_remove_pack("rust-core");
        assert_eq!(model.pack_remove_asked(), Some("rust-core"));
        assert!(!model.confirm_remove_pack("go-core"));
        assert_eq!(model.pack_remove_asked(), Some("rust-core"));
        model.cancel_remove_pack();
        assert_eq!(model.pack_remove_asked(), None);
        // A refreshed list without the installed pack drops the ask.
        model.ask_remove_pack("rust-core");
        assert!(model.on_server_msg(&ServerMsg::PackList {
            id: Some(9),
            packs: Vec::new(),
        }));
        assert_eq!(model.pack_remove_asked(), None);
        model.ask_remove_pack("rust-core");
        assert!(model.confirm_remove_pack("rust-core"));
        assert_eq!(model.pack_remove_asked(), None);
    }
}
