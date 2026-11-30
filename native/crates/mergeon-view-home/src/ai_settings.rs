//! Settings → AI: proveedor (URL, tipo de API, clave) y modelo.
//!
//! La lista de modelos se pide sola en cuanto hay URL y clave: `GET /models`
//! del proveedor (ver `mergeon_app::ai`). Los campos se guardan solos, con un
//! pequeño retardo mientras se teclea, como el auto-fetch y el tema.

use std::time::Duration;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    rems,
};
use mergeon_app::AppModel;
use mergeon_app::backend::{AiApiType, AiSettings};
use mergeon_ui::{ActivePaletteExt as _, InputEvent, InputState, SelectOption, TextareaState};

use crate::preferences::{field, hint, section_block};

/// Espera antes de guardar/pedir modelos mientras se escribe.
const DEBOUNCE: Duration = Duration::from_millis(600);

/// El formulario del proveedor de IA.
pub struct AiSettingsPanel {
    model: Entity<AppModel>,
    pub(crate) url: Entity<InputState>,
    pub(crate) api_key: Entity<InputState>,
    /// Instrucciones propias para las funciones de IA (4 líneas).
    pub(crate) prompt: Entity<TextareaState>,
    api_type: AiApiType,
    /// El modelo elegido (`settings.ai.model`). Puede no estar todavía en la
    /// lista si el proveedor aún no respondió.
    model_choice: SharedString,
    /// Los modelos que devolvió el proveedor.
    models: Vec<String>,
    loading: bool,
    error: Option<SharedString>,
    /// La combinación (URL, clave, tipo) con la que se listaron los modelos.
    listed_for: Option<(String, String, AiApiType)>,
    /// Descarta respuestas de peticiones viejas.
    fetch_token: u64,
    /// Agrupa las escrituras mientras se teclea.
    save_token: u64,
    _subscriptions: Vec<Subscription>,
}

impl AiSettingsPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        let saved = model.read(cx).ai_settings().clone();

        let url = cx.new(|cx| InputState::new(window, cx).placeholder("https://api.openai.com"));
        let api_key = cx.new(|cx| InputState::new(window, cx).placeholder("sk-…"));
        let prompt = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Instructions for the AI features (leave empty for the default ones)")
        });
        url.update(cx, |state, cx| {
            state.set_value(saved.base_url.clone(), window, cx);
        });
        api_key.update(cx, |state, cx| {
            state.set_masked(true, window, cx);
            state.set_value(saved.api_key.clone(), window, cx);
        });
        prompt.update(cx, |state, cx| {
            state.set_value(saved.prompt.clone(), window, cx);
        });

        let subscriptions = vec![
            cx.subscribe_in(&url, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.debounce_save(window, cx);
                }
            }),
            cx.subscribe_in(
                &api_key,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.debounce_save(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &prompt,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.debounce_save(window, cx);
                    }
                },
            ),
        ];

        let mut this = Self {
            model,
            url,
            api_key,
            prompt,
            api_type: saved.api_type,
            model_choice: saved.model.clone().into(),
            models: Vec::new(),
            loading: false,
            error: None,
            listed_for: None,
            fetch_token: 0,
            save_token: 0,
            _subscriptions: subscriptions,
        };
        this.load_models_if_needed(window, cx);
        this
    }

    /// `settings.ai` con lo que hay escrito en el formulario.
    fn form_settings(&self, cx: &Context<Self>) -> AiSettings {
        AiSettings {
            base_url: self.url.read(cx).value().trim().to_string(),
            api_type: self.api_type,
            api_key: self.api_key.read(cx).value().trim().to_string(),
            model: self.model_choice.trim().to_string(),
            prompt: self.prompt.read(cx).value().to_string(),
            ..Default::default()
        }
    }

    fn persist(&mut self, cx: &mut Context<Self>) {
        let ai = self.form_settings(cx);
        self.model
            .update(cx, |model, cx| model.save_ai_settings(ai, cx))
            .detach();
    }

    /// Guarda al dejar de escribir y, si ya hay URL y clave, lista modelos.
    fn debounce_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_token += 1;
        let token = self.save_token;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            this.update_in(cx, |this, window, cx| {
                if this.save_token != token {
                    return;
                }
                this.persist(cx);
                this.load_models_if_needed(window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn choose_api_type(
        &mut self,
        api_type: AiApiType,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.api_type == api_type {
            return;
        }
        self.api_type = api_type;
        self.persist(cx);
        self.load_models_if_needed(window, cx);
        cx.notify();
    }

    fn choose_model(&mut self, model: SharedString, cx: &mut Context<Self>) {
        if self.model_choice == model {
            return;
        }
        self.model_choice = model;
        self.persist(cx);
        cx.notify();
    }

    /// Pide la lista de modelos si la combinación (URL, clave, tipo) cambió.
    fn load_models_if_needed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.form_settings(cx);
        if !settings.is_configured() {
            self.models.clear();
            self.listed_for = None;
            self.loading = false;
            self.error = None;
            return;
        }
        let signature = (
            settings.base_url.clone(),
            settings.api_key.clone(),
            settings.api_type,
        );
        if self.listed_for.as_ref() == Some(&signature) {
            return;
        }
        self.listed_for = Some(signature);
        self.loading = true;
        self.error = None;
        self.fetch_token += 1;
        let token = self.fetch_token;
        cx.notify();

        let fetch = self.model.update(cx, |model, cx| model.fetch_ai_models(cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = fetch.await;
            this.update_in(cx, |this, _window, cx| {
                if this.fetch_token != token {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(models) => {
                        this.models = models;
                        this.error = None;
                        // Sin modelo elegido (o si ya no existe) se toma el primero.
                        let missing = this.model_choice.trim().is_empty()
                            || !this.models.iter().any(|model| model == &*this.model_choice);
                        if missing && let Some(first) = this.models.first().cloned() {
                            this.model_choice = first.into();
                            this.persist(cx);
                        }
                    }
                    Err(error) => {
                        this.models.clear();
                        this.error = Some(error.into());
                        // Un fallo no fija la combinación: "Refresh" reintenta.
                        this.listed_for = None;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.listed_for = None;
        self.load_models_if_needed(window, cx);
    }

    /// Las opciones del selector: lo listado, más el modelo guardado si el
    /// proveedor ya no lo devuelve (para no perderlo de vista).
    fn model_options(&self) -> Vec<SelectOption> {
        let mut options: Vec<SelectOption> = self
            .models
            .iter()
            .map(|model| SelectOption::new(model.clone(), model.clone()))
            .collect();
        let chosen = self.model_choice.trim();
        if !chosen.is_empty() && !self.models.iter().any(|model| model == chosen) {
            options.push(SelectOption::new(
                chosen.to_string(),
                format!("{chosen} (not listed)"),
            ));
        }
        options
    }

    fn render_model_control(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let loading = self.loading;
        let has_models = !self.models.is_empty();
        div()
            .flex()
            .items_center()
            .gap(rems(0.5))
            .child(
                div().flex_1().min_w_0().child(
                    mergeon_ui::select("ai-model")
                        .items(self.model_options())
                        .value(self.model_choice.clone())
                        .placeholder(if loading {
                            "Fetching models…"
                        } else {
                            "Select a model"
                        })
                        .disabled(loading || !has_models)
                        .on_change(cx.listener(|this, value: &SharedString, _, cx| {
                            this.choose_model(value.clone(), cx);
                        })),
                ),
            )
            .child(
                mergeon_ui::button("ai-model-refresh")
                    .ghost()
                    .sm()
                    .loading(loading)
                    .disabled(loading)
                    .label("Refresh")
                    .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
            )
    }

    fn render_status(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = cx.palette();
        div()
            .flex()
            .flex_col()
            .gap(rems(0.25))
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .id("ai-error")
                        .role(gpui_kit::Role::Status)
                        .test_support()
                        .text_size(rems(0.75))
                        .line_height(gpui_kit::relative(1.5))
                        .text_color(palette.destructive)
                        .child(error),
                )
            })
            .when(self.loading, |this| {
                this.child(
                    mergeon_ui::spinner()
                        .size(mergeon_ui::SpinnerSize::Sm)
                        .color(mergeon_ui::SpinnerColor::Current),
                )
            })
            .when(
                !self.loading && self.error.is_none() && !self.models.is_empty(),
                |this| {
                    this.child(
                        div()
                            .id("ai-model-count")
                            .text_size(rems(0.75))
                            .line_height(gpui_kit::relative(1.5))
                            .text_color(palette.muted_foreground)
                            .child(format!("{} models available.", self.models.len())),
                    )
                },
            )
    }
}

impl Render for AiSettingsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let api_types =
            AiApiType::ALL.map(|api_type| SelectOption::new(api_type.as_str(), api_type.label()));
        let api_type = self.api_type;

        div()
            .id("ai-settings")
            .test_support()
            .flex()
            .flex_col()
            .gap(rems(1.1))
            .child(
                section_block("ai-provider-section", "AI provider", cx)
                    .child(hint(
                        "Used by the app's AI features. With a URL and an API key the model list is fetched automatically.",
                        cx,
                    ))
                    .child(field(
                        "Model URL",
                        mergeon_ui::input(&self.url).cleanable(true),
                        cx,
                    ))
                    .child(field(
                        "API type",
                        mergeon_ui::select("ai-api-type")
                            .items(api_types)
                            .value(api_type.as_str())
                            .on_change(cx.listener(|this, value: &SharedString, window, cx| {
                                if let Some(api_type) = AiApiType::parse(value) {
                                    this.choose_api_type(api_type, window, cx);
                                }
                            })),
                        cx,
                    ))
                    .child(field(
                        "API key",
                        mergeon_ui::input(&self.api_key).mask_toggle(),
                        cx,
                    ))
                    .child(field("Model", self.render_model_control(cx), cx))
                    .child(field(
                        "Prompt",
                        mergeon_ui::textarea(&self.prompt).rows(4),
                        cx,
                    ))
                    .child(self.render_status(cx))
                    .child(hint(
                        "The prompt is used by \"AI fill\" in the commit box. Empty: the app's default instructions.",
                        cx,
                    ))
                    .child(hint(
                        "The path is completed when requesting: /v1, and then /chat/completions or /responses depending on the API type.",
                        cx,
                    )),
            )
    }
}
