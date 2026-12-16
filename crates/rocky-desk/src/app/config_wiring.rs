//! Desk wiring for Protocol v11 Settings (`ConfigGet`, `ConfigSet`, `PackList`, `PackAct`),
//! write-only secret buffer clearing, and Settings text input key handling.

use gpui::{Context, KeyDownEvent, Window};
use rocky_proto::config::{ConfigPatch, PackAction};
use rocky_proto::pipe::ClientMsg;

use super::{DeskView, now_ms};
use crate::cards_nav::{self, SearchKeyAction};
use crate::desk_config_model::{DeskConfigUiAction, SecretKeySlot, SettingsTextField};
use crate::search_input::Key;

impl DeskView {
    /// Requests `ConfigGet` and `PackList` when opening Settings or reconnecting.
    pub(super) fn refresh_desk_config(&mut self) {
        if self.ctl.outbox.is_none() {
            return;
        }
        let now = now_ms();
        let id1 = self.next_id();
        if let Some(msg) = self.desk_config.build_config_get(id1, now) {
            self.send_config_msg(msg);
        }
        let id2 = self.next_id();
        if let Some(msg) = self.desk_config.build_pack_list(id2, now) {
            self.send_config_msg(msg);
        }
    }

    fn send_config_msg(&self, msg: ClientMsg) {
        if let Some(outbox) = self.ctl.outbox.as_ref() {
            let _ = outbox.send(msg);
        }
    }

    /// Immediately clears all write-only secret input buffers (called on leaving Settings).
    pub(super) fn clear_settings_secrets(&mut self) {
        self.desk_config.clear_secrets();
    }

    /// Handles one Settings UI action for AI/Decision/Watch-Check or Syntax Packs.
    pub(super) fn on_desk_config_action(
        &mut self,
        action: DeskConfigUiAction,
        cx: &mut Context<Self>,
    ) {
        let now = now_ms();
        match action {
            DeskConfigUiAction::RefreshConfig => {
                if self.ctl.outbox.is_none() {
                    let msg = self.not_connected_text();
                    self.desk_config.set_config_error(msg);
                } else {
                    let id = self.next_id();
                    if let Some(msg) = self.desk_config.build_config_get(id, now) {
                        self.send_config_msg(msg);
                    }
                }
            }
            DeskConfigUiAction::RefreshPacks => {
                if self.ctl.outbox.is_none() {
                    let msg = self.not_connected_text();
                    self.desk_config.set_packs_error(msg);
                } else {
                    let id = self.next_id();
                    if let Some(msg) = self.desk_config.build_pack_list(id, now) {
                        self.send_config_msg(msg);
                    }
                }
            }
            DeskConfigUiAction::FocusField(field) => {
                if let Some(window_handle) = self.window {
                    let handle = self.settings_field_focus.handle(field).clone();
                    let _ = window_handle.update(cx, |_, window, _| handle.focus(window));
                }
            }
            DeskConfigUiAction::ToggleAiEnabled => {
                if let Some(cfg) = self.desk_config.config() {
                    let patch = ConfigPatch {
                        ai_enabled: Some(!cfg.ai_enabled),
                        ..ConfigPatch::default()
                    };
                    self.dispatch_config_patch(patch, now);
                }
            }
            DeskConfigUiAction::SaveAiModel => {
                let model = self
                    .desk_config
                    .field_text(SettingsTextField::AiModel)
                    .trim()
                    .to_string();
                let patch = ConfigPatch {
                    ai_model: Some(model),
                    ..ConfigPatch::default()
                };
                self.dispatch_config_patch(patch, now);
            }
            DeskConfigUiAction::SetAiExposure(exposure) => {
                let patch = ConfigPatch {
                    ai_exposure: Some(exposure),
                    ..ConfigPatch::default()
                };
                self.dispatch_config_patch(patch, now);
            }
            DeskConfigUiAction::SetByokProvider(provider) => {
                let patch = ConfigPatch {
                    byok_provider: Some(provider),
                    ..ConfigPatch::default()
                };
                self.dispatch_config_patch(patch, now);
            }
            DeskConfigUiAction::SaveByokEndpoint => {
                let endpoint = self
                    .desk_config
                    .field_text(SettingsTextField::ByokEndpoint)
                    .trim()
                    .to_string();
                let patch = ConfigPatch {
                    byok_endpoint: Some(endpoint),
                    ..ConfigPatch::default()
                };
                self.dispatch_config_patch(patch, now);
            }
            DeskConfigUiAction::SaveByokModel => {
                let model = self
                    .desk_config
                    .field_text(SettingsTextField::ByokModel)
                    .trim()
                    .to_string();
                let patch = ConfigPatch {
                    byok_model: Some(model),
                    ..ConfigPatch::default()
                };
                self.dispatch_config_patch(patch, now);
            }
            DeskConfigUiAction::SaveSecret(slot) => {
                if self.ctl.outbox.is_none() {
                    self.desk_config.clear_secrets();
                    let msg = self.not_connected_text();
                    self.desk_config.set_config_error(msg);
                } else {
                    let id = self.next_id();
                    if let Some(msg) = self.desk_config.build_save_secret(id, slot, now) {
                        self.send_config_msg(msg);
                    }
                }
            }
            DeskConfigUiAction::ClearSecretAsk(slot) => {
                self.desk_config.ask_clear_secret(slot);
            }
            DeskConfigUiAction::ClearSecretCancel => {
                self.desk_config.cancel_confirm();
            }
            DeskConfigUiAction::ClearSecretConfirm(slot) => {
                if self.desk_config.confirm_clear_secret(slot) {
                    if self.ctl.outbox.is_none() {
                        self.desk_config.clear_secrets();
                        let msg = self.not_connected_text();
                        self.desk_config.set_config_error(msg);
                    } else {
                        let id = self.next_id();
                        let msg = self.desk_config.build_clear_secret(id, slot, now);
                        self.send_config_msg(msg);
                    }
                }
            }
            DeskConfigUiAction::SetDecisionEngine(engine) => {
                let patch = ConfigPatch {
                    decision_engine: Some(engine),
                    ..ConfigPatch::default()
                };
                self.dispatch_config_patch(patch, now);
            }
            DeskConfigUiAction::SetJevProvider(provider) => {
                let patch = ConfigPatch {
                    jev_provider: Some(provider),
                    ..ConfigPatch::default()
                };
                self.dispatch_config_patch(patch, now);
            }
            DeskConfigUiAction::ToggleWatchNotify => {
                if let Some(cfg) = self.desk_config.config() {
                    let patch = ConfigPatch {
                        watch_notify: Some(!cfg.watch_notify),
                        ..ConfigPatch::default()
                    };
                    self.dispatch_config_patch(patch, now);
                }
            }
            DeskConfigUiAction::ToggleCheckRegistry => {
                if let Some(cfg) = self.desk_config.config() {
                    let patch = ConfigPatch {
                        check_registry: Some(!cfg.check_registry),
                        ..ConfigPatch::default()
                    };
                    self.dispatch_config_patch(patch, now);
                }
            }
            DeskConfigUiAction::PackAct { pack_id, action } => {
                if action == PackAction::Remove {
                    self.desk_config.ask_remove_pack(pack_id);
                } else if self.ctl.outbox.is_none() {
                    let msg = self.not_connected_text();
                    self.desk_config.set_packs_error(msg);
                } else {
                    let id = self.next_id();
                    if let Some(msg) = self.desk_config.build_pack_act(id, pack_id, action, now) {
                        self.send_config_msg(msg);
                    }
                }
            }
            DeskConfigUiAction::PackRemoveAsk(pack_id) => {
                self.desk_config.ask_remove_pack(pack_id);
            }
            DeskConfigUiAction::PackRemoveCancel => {
                self.desk_config.cancel_confirm();
            }
            DeskConfigUiAction::PackRemoveConfirm(pack_id) => {
                if self.desk_config.confirm_remove_pack(&pack_id) {
                    if self.ctl.outbox.is_none() {
                        let msg = self.not_connected_text();
                        self.desk_config.set_packs_error(msg);
                    } else {
                        let id = self.next_id();
                        if let Some(msg) =
                            self.desk_config
                                .build_pack_act(id, pack_id, PackAction::Remove, now)
                        {
                            self.send_config_msg(msg);
                        }
                    }
                }
            }
            DeskConfigUiAction::DismissError => {
                self.desk_config.dismiss_errors();
            }
        }
        cx.notify();
    }

    fn dispatch_config_patch(&mut self, patch: ConfigPatch, now: u64) {
        if self.ctl.outbox.is_none() {
            let msg = self.not_connected_text();
            self.desk_config.set_config_error(msg);
            return;
        }
        let id = self.next_id();
        let msg = self.desk_config.build_config_set(id, patch, now);
        self.send_config_msg(msg);
    }

    pub(super) fn on_desk_config_key(
        &mut self,
        field: SettingsTextField,
        ev: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        let key = ev.keystroke.key.as_str();
        let m = ev.keystroke.modifiers;
        if key == "enter" && !m.control && !m.alt && !m.platform && !m.shift {
            let submit = match field {
                SettingsTextField::AiModel => DeskConfigUiAction::SaveAiModel,
                SettingsTextField::ByokEndpoint => DeskConfigUiAction::SaveByokEndpoint,
                SettingsTextField::ByokModel => DeskConfigUiAction::SaveByokModel,
                SettingsTextField::ByokKey => DeskConfigUiAction::SaveSecret(SecretKeySlot::Byok),
                SettingsTextField::JevKey => DeskConfigUiAction::SaveSecret(SecretKeySlot::Jev),
                SettingsTextField::OpenRouterKey => {
                    DeskConfigUiAction::SaveSecret(SecretKeySlot::OpenRouter)
                }
            };
            self.on_desk_config_action(submit, cx);
            cx.stop_propagation();
            return;
        }
        let other_mod = m.alt
            || (!cfg!(target_os = "macos") && m.platform)
            || (cfg!(target_os = "macos") && m.control);
        let current = self.desk_config.field_input(field);
        let changed = match cards_nav::map_search_key(
            current,
            key,
            ev.keystroke.key_char.as_deref(),
            m.secondary(),
            other_mod,
        ) {
            SearchKeyAction::Updated(_) => match key {
                "backspace" => self.desk_config.apply_field_key(field, Key::Backspace),
                "escape" => self.desk_config.apply_field_key(field, Key::Escape),
                "space" => self.desk_config.apply_field_key(field, Key::Char(" ")),
                _ => ev
                    .keystroke
                    .key_char
                    .as_deref()
                    .is_some_and(|s| self.desk_config.apply_field_key(field, Key::Char(s))),
            },
            SearchKeyAction::RequestPaste => {
                let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                    return;
                };
                self.desk_config.apply_field_key(field, Key::Paste(&text))
            }
            SearchKeyAction::Ignored => return,
        };
        if changed {
            cx.notify();
        }
        cx.stop_propagation();
    }

    pub(super) fn settings_field_focused(&self, window: &Window) -> bool {
        self.settings_field_focus.any_focused(window)
    }
}
