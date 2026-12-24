//! Render trees for Protocol v11 Desk Settings:
//! - Interactive Syntax Packs (`PackList` / `PackAct`)
//! - AI & Decision Engine (Local Ollama, BYOK Cloud, Decision / Jev with write-only masked secret inputs)
//! - Watch & Check (`watch_notify`, `check_registry`)

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, FocusHandle, FontWeight, KeyDownEvent, SharedString, Stateful, div,
    px, rgb,
};
use rocky_proto::config::{PackAction, PackSummary, PublicDeskConfig};

use crate::desk_config_model::{
    DeskConfigModel, DeskConfigUiAction, SecretKeySlot, SettingsTextField,
};
use crate::i18n::{KnowledgeMsg, UiLang, knowledge_text};
use crate::setup_settings::Tone;
use crate::ui::settings_kit::{self as kit, Weight};
use crate::ui::theme::{HairlineExt, ThemePalette};
use crate::ui::tooltip::mono_font;

pub type OnDeskConfigAction<T> = fn(&mut T, DeskConfigUiAction, &mut Context<T>);
pub type OnDeskConfigKey<T> = fn(&mut T, SettingsTextField, &KeyDownEvent, &mut Context<T>);

/// Focus handles for all editable text and secret fields in Settings.
#[derive(Clone)]
pub(crate) struct SettingsFieldFocus {
    pub ai_model: FocusHandle,
    pub byok_endpoint: FocusHandle,
    pub byok_model: FocusHandle,
    pub byok_key: FocusHandle,
    pub jev_key: FocusHandle,
    pub openrouter_key: FocusHandle,
}

impl SettingsFieldFocus {
    pub fn new(cx: &gpui::App) -> Self {
        let mk = || cx.focus_handle().tab_index(0).tab_stop(true);
        Self {
            ai_model: mk(),
            byok_endpoint: mk(),
            byok_model: mk(),
            byok_key: mk(),
            jev_key: mk(),
            openrouter_key: mk(),
        }
    }

    pub fn handle(&self, field: SettingsTextField) -> &FocusHandle {
        match field {
            SettingsTextField::AiModel => &self.ai_model,
            SettingsTextField::ByokEndpoint => &self.byok_endpoint,
            SettingsTextField::ByokModel => &self.byok_model,
            SettingsTextField::ByokKey => &self.byok_key,
            SettingsTextField::JevKey => &self.jev_key,
            SettingsTextField::OpenRouterKey => &self.openrouter_key,
        }
    }

    pub fn any_focused(&self, window: &gpui::Window) -> bool {
        self.ai_model.is_focused(window)
            || self.byok_endpoint.is_focused(window)
            || self.byok_model.is_focused(window)
            || self.byok_key.is_focused(window)
            || self.jev_key.is_focused(window)
            || self.openrouter_key.is_focused(window)
    }
}

/// Interactive Syntax Packs section replacing the old read-only pack summary row.
pub(crate) fn syntax_packs_section<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &DeskConfigModel,
    fallback_note: String,
    editable: bool,
    cx: &mut Context<T>,
    on_action: OnDeskConfigAction<T>,
) -> Div {
    let mut rows: Vec<AnyElement> = Vec::new();
    if model.packs_loading() && !model.packs_loaded() {
        rows.push(
            kit::row(
                theme,
                knowledge_text(lang, &KnowledgeMsg::PacksLoading),
                Some(fallback_note),
                None,
            )
            .into_any_element(),
        );
    } else if model.packs().is_empty() {
        rows.push(
            kit::row(
                theme,
                knowledge_text(lang, &KnowledgeMsg::PacksEmpty),
                Some(fallback_note),
                None,
            )
            .into_any_element(),
        );
    } else {
        for pack in model.packs() {
            rows.push(pack_row(theme, lang, pack, model, editable, cx, on_action));
        }
    }

    if let Some(err) = model.packs_error() {
        rows.push(
            div()
                .px(px(14.0))
                .py(px(8.0))
                .child(kit::error_text(theme, err.to_string()))
                .into_any_element(),
        );
    }

    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(kit::section(
            theme,
            knowledge_text(lang, &KnowledgeMsg::PacksSectionTitle),
            Some(knowledge_text(lang, &KnowledgeMsg::PacksSectionNote)),
        ))
        .child(kit::group(theme, rows))
}

fn pack_row<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    pack: &PackSummary,
    model: &DeskConfigModel,
    editable: bool,
    cx: &mut Context<T>,
    on_action: OnDeskConfigAction<T>,
) -> AnyElement {
    let busy = model.is_pack_busy(&pack.id);
    let action = if pack.installed {
        PackAction::Remove
    } else {
        PackAction::Add
    };
    let btn_label = if busy {
        knowledge_text(lang, &KnowledgeMsg::PacksWorking)
    } else if pack.installed {
        knowledge_text(lang, &KnowledgeMsg::PacksRemove)
    } else {
        knowledge_text(lang, &KnowledgeMsg::PacksInstall)
    };
    let weight = if pack.installed {
        Weight::Quiet
    } else {
        Weight::Normal
    };
    let ver = pack
        .installed_version
        .as_deref()
        .unwrap_or(pack.version.as_str());
    let note = format!(
        "{} \u{00b7} v{ver} \u{00b7} {}",
        pack.language,
        knowledge_text(
            lang,
            &KnowledgeMsg::PacksConceptsCount {
                n: pack.concept_count,
            },
        )
    );
    let pack_id = pack.id.clone();

    let mut trailing = div().flex().items_center().gap(px(6.0));
    if pack.installed {
        trailing = trailing.child(kit::chip(
            theme,
            knowledge_text(lang, &KnowledgeMsg::PacksInstalledBadge),
            Tone::Ok,
        ));
    }
    let remove_asked = pack.installed && model.pack_remove_asked() == Some(pack.id.as_str());
    let installed = pack.installed;
    trailing = trailing.child(
        kit::button(
            theme,
            SharedString::from(format!("pack-act:{}", pack.id)),
            btn_label,
            weight,
            editable && !busy,
            cx.listener(move |this, _, _, cx| {
                if installed {
                    on_action(
                        this,
                        DeskConfigUiAction::AskRemovePack {
                            pack_id: pack_id.clone(),
                        },
                        cx,
                    );
                } else {
                    on_action(
                        this,
                        DeskConfigUiAction::PackAct {
                            pack_id: pack_id.clone(),
                            action,
                        },
                        cx,
                    );
                }
            }),
        )
        .tab_index(0),
    );

    let base = kit::row(
        theme,
        pack.name.clone(),
        Some(note),
        Some(trailing.into_any_element()),
    );
    if remove_asked {
        let confirm_pack_id = pack.id.clone();
        div()
            .flex()
            .flex_col()
            .child(base)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(14.0))
                    .pb(px(8.0))
                    .child(kit::note_line(
                        theme,
                        knowledge_text(
                            lang,
                            &KnowledgeMsg::PacksRemoveAsk {
                                name: pack.name.clone(),
                            },
                        ),
                    ))
                    .child(
                        kit::button(
                            theme,
                            SharedString::from(format!("pack-remove-yes:{}", pack.id)),
                            knowledge_text(lang, &KnowledgeMsg::PacksRemoveConfirm),
                            Weight::Danger,
                            editable && !busy,
                            cx.listener(move |this, _, _, cx| {
                                on_action(
                                    this,
                                    DeskConfigUiAction::ConfirmRemovePack {
                                        pack_id: confirm_pack_id.clone(),
                                    },
                                    cx,
                                )
                            }),
                        )
                        .tab_index(0),
                    )
                    .child(
                        kit::button(
                            theme,
                            SharedString::from(format!("pack-remove-no:{}", pack.id)),
                            knowledge_text(lang, &KnowledgeMsg::Cancel),
                            Weight::Quiet,
                            true,
                            cx.listener(move |this, _, _, cx| {
                                on_action(this, DeskConfigUiAction::CancelRemovePack, cx)
                            }),
                        )
                        .tab_index(0),
                    ),
            )
            .into_any_element()
    } else {
        base.into_any_element()
    }
}

/// Renders AI & Decision Engine + Watch & Check sections from `PublicDeskConfig`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ai_and_watch_sections<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &DeskConfigModel,
    focus: &SettingsFieldFocus,
    editable: bool,
    cx: &mut Context<T>,
    on_action: OnDeskConfigAction<T>,
    on_key: OnDeskConfigKey<T>,
) -> Div {
    let mut out = div().flex().flex_col().gap_2();

    let Some(cfg) = model.config() else {
        if model.config_loading() {
            out = out
                .child(kit::section(
                    theme,
                    knowledge_text(lang, &KnowledgeMsg::AiSectionTitle),
                    None,
                ))
                .child(kit::group(
                    theme,
                    vec![
                        kit::row(
                            theme,
                            knowledge_text(lang, &KnowledgeMsg::ConfigLoading),
                            None,
                            None,
                        )
                        .into_any_element(),
                    ],
                ));
        } else if let Some(err) = model.config_error() {
            out = out
                .child(kit::section(
                    theme,
                    knowledge_text(lang, &KnowledgeMsg::AiSectionTitle),
                    None,
                ))
                .child(kit::group(
                    theme,
                    vec![
                        div()
                            .px(px(14.0))
                            .py(px(10.0))
                            .child(kit::error_text(theme, err.to_string()))
                            .into_any_element(),
                    ],
                ));
        }
        return out;
    };

    let busy = model.config_saving();
    let can_edit = editable && !busy;

    // 1. Local Ollama + BYOK + Decision Engine / Jev
    let mut ai_rows: Vec<AnyElement> = Vec::new();

    // Local Ollama toggle
    ai_rows.push(
        kit::toggle_row(
            theme,
            SharedString::from("config:ai_enabled"),
            knowledge_text(lang, &KnowledgeMsg::AiOllamaEnabled),
            Some(knowledge_text(lang, &KnowledgeMsg::AiOllamaEnabledNote)),
            cfg.ai_enabled,
            can_edit,
            cx.listener(move |this, _, _, cx| {
                on_action(this, DeskConfigUiAction::ToggleAiEnabled, cx);
            }),
        )
        .into_any_element(),
    );

    // Ollama model text input + Save
    ai_rows.push(text_field_row(
        theme,
        lang,
        "config:ai_model",
        knowledge_text(lang, &KnowledgeMsg::AiOllamaModel),
        knowledge_text(lang, &KnowledgeMsg::AiOllamaModelPlaceholder),
        model.field_text(SettingsTextField::AiModel),
        SettingsTextField::AiModel,
        &focus.ai_model,
        can_edit,
        DeskConfigUiAction::SaveAiModel,
        cx,
        on_action,
        on_key,
    ));

    // Ollama exposure segmented control (sanitized / raw)
    let exposure_opts: Vec<AnyElement> = [
        ("sanitized", KnowledgeMsg::AiExposureSanitized),
        ("raw", KnowledgeMsg::AiExposureRaw),
    ]
    .into_iter()
    .map(|(val, msg)| {
        let val_s = val.to_string();
        kit::segment(
            theme,
            SharedString::from(format!("config:ai_exposure:{val}")),
            knowledge_text(lang, &msg),
            cfg.ai_exposure == val,
            can_edit,
            cx.listener(move |this, _, _, cx| {
                on_action(this, DeskConfigUiAction::SetAiExposure(val_s.clone()), cx);
            }),
        )
        .into_any_element()
    })
    .collect();
    ai_rows.push(
        kit::row(
            theme,
            knowledge_text(lang, &KnowledgeMsg::AiOllamaExposure),
            Some(knowledge_text(lang, &KnowledgeMsg::AiExposureNote)),
            Some(kit::segments(theme, exposure_opts).into_any_element()),
        )
        .into_any_element(),
    );

    // BYOK subheading + provider + endpoint + model + API key
    ai_rows.push(subsection_row(
        theme,
        knowledge_text(lang, &KnowledgeMsg::ByokHeading),
    ));
    ai_rows.push(
        div()
            .px(px(14.0))
            .py(px(2.0))
            .child(kit::note_line(
                theme,
                knowledge_text(lang, &KnowledgeMsg::ByokNote),
            ))
            .into_any_element(),
    );

    let byok_opts: Vec<AnyElement> = [
        ("", KnowledgeMsg::ByokProviderNone),
        ("openai", KnowledgeMsg::ByokProviderOpenAi),
        ("anthropic", KnowledgeMsg::ByokProviderAnthropic),
        ("openrouter", KnowledgeMsg::ByokProviderOpenRouter),
    ]
    .into_iter()
    .map(|(val, msg)| {
        let val_s = val.to_string();
        kit::segment(
            theme,
            SharedString::from(format!("config:byok_provider:{val}")),
            knowledge_text(lang, &msg),
            cfg.byok_provider == val,
            can_edit,
            cx.listener(move |this, _, _, cx| {
                on_action(this, DeskConfigUiAction::SetByokProvider(val_s.clone()), cx);
            }),
        )
        .into_any_element()
    })
    .collect();
    ai_rows.push(
        kit::row(
            theme,
            knowledge_text(lang, &KnowledgeMsg::ByokProvider),
            None,
            Some(kit::segments(theme, byok_opts).into_any_element()),
        )
        .into_any_element(),
    );

    ai_rows.push(text_field_row(
        theme,
        lang,
        "config:byok_endpoint",
        knowledge_text(lang, &KnowledgeMsg::ByokEndpoint),
        knowledge_text(lang, &KnowledgeMsg::ByokEndpointPlaceholder),
        model.field_text(SettingsTextField::ByokEndpoint),
        SettingsTextField::ByokEndpoint,
        &focus.byok_endpoint,
        can_edit,
        DeskConfigUiAction::SaveByokEndpoint,
        cx,
        on_action,
        on_key,
    ));

    ai_rows.push(text_field_row(
        theme,
        lang,
        "config:byok_model",
        knowledge_text(lang, &KnowledgeMsg::ByokModel),
        knowledge_text(lang, &KnowledgeMsg::ByokModelPlaceholder),
        model.field_text(SettingsTextField::ByokModel),
        SettingsTextField::ByokModel,
        &focus.byok_model,
        can_edit,
        DeskConfigUiAction::SaveByokModel,
        cx,
        on_action,
        on_key,
    ));

    ai_rows.push(secret_field_row(
        theme,
        lang,
        "config:byok_key",
        knowledge_text(lang, &KnowledgeMsg::ByokApiKey),
        knowledge_text(lang, &KnowledgeMsg::ByokApiKeyPlaceholder),
        SecretKeySlot::Byok,
        SettingsTextField::ByokKey,
        cfg.has_byok_key,
        false,
        model,
        &focus.byok_key,
        can_edit,
        cx,
        on_action,
        on_key,
    ));

    // Decision Engine / Jev subheading + engine + provider + keys
    ai_rows.push(subsection_row(
        theme,
        knowledge_text(lang, &KnowledgeMsg::DecisionHeading),
    ));
    ai_rows.push(
        div()
            .px(px(14.0))
            .py(px(2.0))
            .child(kit::note_line(
                theme,
                knowledge_text(lang, &KnowledgeMsg::DecisionNote),
            ))
            .into_any_element(),
    );

    let engine_opts: Vec<AnyElement> = [
        ("heuristic", KnowledgeMsg::DecisionHeuristic),
        ("local", KnowledgeMsg::DecisionLocal),
        ("jev", KnowledgeMsg::DecisionJev),
    ]
    .into_iter()
    .map(|(val, msg)| {
        let val_s = val.to_string();
        kit::segment(
            theme,
            SharedString::from(format!("config:decision_engine:{val}")),
            knowledge_text(lang, &msg),
            cfg.decision_engine == val,
            can_edit,
            cx.listener(move |this, _, _, cx| {
                on_action(
                    this,
                    DeskConfigUiAction::SetDecisionEngine(val_s.clone()),
                    cx,
                );
            }),
        )
        .into_any_element()
    })
    .collect();
    ai_rows.push(
        kit::row(
            theme,
            knowledge_text(lang, &KnowledgeMsg::DecisionEngine),
            None,
            Some(kit::segments(theme, engine_opts).into_any_element()),
        )
        .into_any_element(),
    );

    let active_jev_provider = cfg.jev_provider.as_deref().unwrap_or("typesafe");
    let jev_opts: Vec<AnyElement> = [
        ("typesafe", KnowledgeMsg::JevProviderTypeSafe),
        ("openrouter", KnowledgeMsg::JevProviderOpenRouter),
    ]
    .into_iter()
    .map(|(val, msg)| {
        let val_s = val.to_string();
        kit::segment(
            theme,
            SharedString::from(format!("config:jev_provider:{val}")),
            knowledge_text(lang, &msg),
            active_jev_provider == val,
            can_edit,
            cx.listener(move |this, _, _, cx| {
                on_action(this, DeskConfigUiAction::SetJevProvider(val_s.clone()), cx);
            }),
        )
        .into_any_element()
    })
    .collect();
    ai_rows.push(
        kit::row(
            theme,
            knowledge_text(lang, &KnowledgeMsg::JevProvider),
            None,
            Some(kit::segments(theme, jev_opts).into_any_element()),
        )
        .into_any_element(),
    );

    ai_rows.push(secret_field_row(
        theme,
        lang,
        "config:jev_key",
        knowledge_text(lang, &KnowledgeMsg::JevApiKey),
        knowledge_text(lang, &KnowledgeMsg::JevApiKeyPlaceholder),
        SecretKeySlot::Jev,
        SettingsTextField::JevKey,
        cfg.has_jev_key,
        cfg.jev_key_env_override,
        model,
        &focus.jev_key,
        can_edit,
        cx,
        on_action,
        on_key,
    ));

    ai_rows.push(secret_field_row(
        theme,
        lang,
        "config:openrouter_key",
        knowledge_text(lang, &KnowledgeMsg::OpenRouterApiKey),
        knowledge_text(lang, &KnowledgeMsg::OpenRouterApiKeyPlaceholder),
        SecretKeySlot::OpenRouter,
        SettingsTextField::OpenRouterKey,
        cfg.has_openrouter_key,
        cfg.openrouter_key_env_override,
        model,
        &focus.openrouter_key,
        can_edit,
        cx,
        on_action,
        on_key,
    ));

    if let Some(err) = model.config_error() {
        ai_rows.push(
            div()
                .px(px(14.0))
                .py(px(8.0))
                .child(kit::error_text(theme, err.to_string()))
                .into_any_element(),
        );
    }

    out = out
        .child(kit::section(
            theme,
            knowledge_text(lang, &KnowledgeMsg::AiSectionTitle),
            Some(knowledge_text(lang, &KnowledgeMsg::AiSectionNote)),
        ))
        .child(kit::group(theme, ai_rows));

    // 2. Watch & Check section
    let watch_rows = watch_check_rows(theme, lang, cfg, can_edit, cx, on_action);
    out.child(kit::section(
        theme,
        knowledge_text(lang, &KnowledgeMsg::WatchCheckSectionTitle),
        None,
    ))
    .child(kit::group(theme, watch_rows))
}

fn watch_check_rows<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    cfg: &PublicDeskConfig,
    can_edit: bool,
    cx: &mut Context<T>,
    on_action: OnDeskConfigAction<T>,
) -> Vec<AnyElement> {
    vec![
        kit::toggle_row(
            theme,
            SharedString::from("config:watch_notify"),
            knowledge_text(lang, &KnowledgeMsg::WatchNotify),
            Some(knowledge_text(lang, &KnowledgeMsg::WatchNotifyNote)),
            cfg.watch_notify,
            can_edit,
            cx.listener(move |this, _, _, cx| {
                on_action(this, DeskConfigUiAction::ToggleWatchNotify, cx);
            }),
        )
        .into_any_element(),
        kit::toggle_row(
            theme,
            SharedString::from("config:check_registry"),
            knowledge_text(lang, &KnowledgeMsg::CheckRegistry),
            Some(knowledge_text(lang, &KnowledgeMsg::CheckRegistryNote)),
            cfg.check_registry,
            can_edit,
            cx.listener(move |this, _, _, cx| {
                on_action(this, DeskConfigUiAction::ToggleCheckRegistry, cx);
            }),
        )
        .into_any_element(),
    ]
}

fn subsection_row(theme: &ThemePalette, title: String) -> AnyElement {
    div()
        .px(px(14.0))
        .py(px(7.0))
        .bg(rgb(theme.bg_surface_hover))
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(theme.text_secondary))
        .child(title)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn text_field_row<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    id: &'static str,
    label: String,
    placeholder: String,
    value: &str,
    field: SettingsTextField,
    focus: &FocusHandle,
    enabled: bool,
    save_action: DeskConfigUiAction,
    cx: &mut Context<T>,
    on_action: OnDeskConfigAction<T>,
    on_key: OnDeskConfigKey<T>,
) -> AnyElement {
    let (display, color) = if value.is_empty() {
        (placeholder, theme.text_secondary)
    } else {
        (value.to_string(), theme.text_primary)
    };
    let input = div()
        .id(SharedString::from(id))
        .track_focus(focus)
        .tab_index(0)
        .flex()
        .items_center()
        .w(px(220.0))
        .min_h(px(28.0))
        .px(px(8.0))
        .py(px(4.0))
        .rounded(px(6.0))
        .bg(rgb(theme.bg_canvas))
        .border_hairline()
        .border_color(theme.border_control_rest)
        .hover(|s| s.border_color(theme.border_control_hover))
        .focus(|s| theme.input_focus_style(s))
        .cursor_text()
        .on_click(cx.listener(move |this, _, _, cx| {
            on_action(this, DeskConfigUiAction::FocusField(field), cx);
        }))
        .on_key_down(cx.listener(move |this, ev, _, cx| on_key(this, field, ev, cx)))
        .child(
            div().flex_1().min_w_0().child(kit::one_line(
                display,
                div()
                    .font_family(mono_font())
                    .text_size(px(12.0))
                    .text_color(rgb(color)),
            )),
        );

    let trailing = div().flex().items_center().gap(px(6.0)).child(input).child(
        kit::button(
            theme,
            SharedString::from(format!("{id}:save")),
            knowledge_text(lang, &KnowledgeMsg::Save),
            Weight::Normal,
            enabled,
            cx.listener(move |this, _, _, cx| {
                on_action(this, save_action.clone(), cx);
            }),
        )
        .tab_index(0),
    );

    kit::row(theme, label, None, Some(trailing.into_any_element())).into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn secret_field_row<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    id: &'static str,
    label: String,
    placeholder: String,
    slot: SecretKeySlot,
    field: SettingsTextField,
    has_saved: bool,
    env_override: bool,
    model: &DeskConfigModel,
    focus: &FocusHandle,
    enabled: bool,
    cx: &mut Context<T>,
    on_action: OnDeskConfigAction<T>,
    on_key: OnDeskConfigKey<T>,
) -> AnyElement {
    let masked = model.secret_mask(slot);
    let has_input = model.secret_has_input(slot);
    let (display, color) = if masked.is_empty() {
        (placeholder, theme.text_secondary)
    } else {
        (masked, theme.text_primary)
    };

    let (badge_text, badge_tone) = if env_override {
        (
            knowledge_text(lang, &KnowledgeMsg::SecretEnvOverride),
            Tone::Warn,
        )
    } else if has_saved {
        (knowledge_text(lang, &KnowledgeMsg::SecretSaved), Tone::Ok)
    } else {
        (
            knowledge_text(lang, &KnowledgeMsg::SecretNotSet),
            Tone::Neutral,
        )
    };

    let who = label.clone();
    let label_with_badge = div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(label)
        .child(kit::chip(theme, badge_text, badge_tone));
    let clear_asked = model.clear_secret_asked() == Some(slot);

    let input: Stateful<Div> = div()
        .id(SharedString::from(id))
        .track_focus(focus)
        .tab_index(0)
        .flex()
        .items_center()
        .w(px(180.0))
        .min_h(px(28.0))
        .px(px(8.0))
        .py(px(4.0))
        .rounded(px(6.0))
        .bg(rgb(theme.bg_canvas))
        .border_hairline()
        .border_color(theme.border_control_rest)
        .hover(|s| s.border_color(theme.border_control_hover))
        .focus(|s| theme.input_focus_style(s))
        .cursor_text()
        .on_click(cx.listener(move |this, _, _, cx| {
            on_action(this, DeskConfigUiAction::FocusField(field), cx);
        }))
        .on_key_down(cx.listener(move |this, ev, _, cx| on_key(this, field, ev, cx)))
        .child(
            div().flex_1().min_w_0().child(kit::one_line(
                display,
                div()
                    .font_family(mono_font())
                    .text_size(px(12.0))
                    .text_color(rgb(color)),
            )),
        );

    let mut trailing = div().flex().items_center().gap(px(6.0)).child(input).child(
        kit::button(
            theme,
            SharedString::from(format!("{id}:save")),
            knowledge_text(lang, &KnowledgeMsg::Save),
            Weight::Normal,
            enabled && has_input,
            cx.listener(move |this, _, _, cx| {
                on_action(this, DeskConfigUiAction::SaveSecret(slot), cx);
            }),
        )
        .tab_index(0),
    );

    if has_saved && !clear_asked {
        trailing = trailing.child(
            kit::button(
                theme,
                SharedString::from(format!("{id}:clear")),
                knowledge_text(lang, &KnowledgeMsg::Clear),
                Weight::Quiet,
                enabled,
                cx.listener(move |this, _, _, cx| {
                    on_action(this, DeskConfigUiAction::AskClearSecret(slot), cx);
                }),
            )
            .tab_index(0),
        );
    }
    if clear_asked {
        trailing = trailing
            .child(
                kit::button(
                    theme,
                    SharedString::from(format!("{id}:clear-yes")),
                    knowledge_text(lang, &KnowledgeMsg::SecretClearConfirm),
                    Weight::Danger,
                    enabled,
                    cx.listener(move |this, _, _, cx| {
                        on_action(this, DeskConfigUiAction::ConfirmClearSecret(slot), cx);
                    }),
                )
                .tab_index(0),
            )
            .child(
                kit::button(
                    theme,
                    SharedString::from(format!("{id}:clear-no")),
                    knowledge_text(lang, &KnowledgeMsg::Cancel),
                    Weight::Quiet,
                    true,
                    cx.listener(move |this, _, _, cx| {
                        on_action(this, DeskConfigUiAction::CancelClearSecret, cx);
                    }),
                )
                .tab_index(0),
            );
    }

    let base = kit::row(
        theme,
        label_with_badge,
        None,
        Some(trailing.into_any_element()),
    );
    if clear_asked {
        div()
            .flex()
            .flex_col()
            .child(base)
            .child(div().px(px(14.0)).pb(px(8.0)).child(kit::note_line(
                theme,
                knowledge_text(lang, &KnowledgeMsg::SecretClearAsk { who }),
            )))
            .into_any_element()
    } else {
        base.into_any_element()
    }
}
