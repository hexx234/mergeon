//! Settings → General: lo que no es de ningún repositorio —el intérprete de la
//! pestaña Terminal y de dónde sale el `git` que ejecuta la app—.
//!
//! Mergeon no trae git propio: lanza un `git` externo (`mergeon-gitcmd`). Por
//! defecto el del `PATH`; si el usuario elige otro ejecutable, todos los
//! comandos usan ese.

use std::time::Duration;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    PathPromptOptions, Render, SharedString, Styled as _, Window, div, rems,
};
use mergeon_app::{AppModel, GitImplementation, TerminalShell};
use mergeon_ui::{InputEvent, InputState, RadioOption, SelectOption};

use crate::preferences::{field, hint, section_block};

/// Espera antes de guardar la ruta del git mientras se escribe.
const DEBOUNCE: Duration = Duration::from_millis(600);

/// El formulario de General.
pub struct GeneralPanel {
    model: Entity<AppModel>,
    pub(crate) git_path: Entity<InputState>,
    save_token: u64,
    _subscriptions: Vec<gpui_kit::Subscription>,
}

impl GeneralPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        let saved = model.read(cx).git_path().to_string();
        let git_path = cx
            .new(|cx| InputState::new(window, cx).placeholder(r"C:\Program Files\Git\cmd\git.exe"));
        git_path.update(cx, |state, cx| {
            state.set_value(saved, window, cx);
        });

        let subscriptions = vec![cx.subscribe_in(
            &git_path,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.debounce_save(window, cx);
                }
            },
        )];

        Self {
            model,
            git_path,
            save_token: 0,
            _subscriptions: subscriptions,
        }
    }

    /// Guarda la ruta cuando se deja de escribir.
    fn debounce_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_token += 1;
        let token = self.save_token;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            this.update_in(cx, |this, _window, cx| {
                if this.save_token != token {
                    return;
                }
                let path = this.git_path.read(cx).value().to_string();
                this.model
                    .update(cx, |model, cx| model.save_git_path(&path, cx))
                    .detach();
            })
            .ok();
        })
        .detach();
    }

    /// "Browse…": el diálogo del sistema elige el ejecutable de git.
    fn browse_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from("Git executable")),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let path = path.to_string_lossy().into_owned();
            this.update_in(cx, |this, window, cx| {
                this.git_path
                    .update(cx, |state, cx| state.set_value(path.clone(), window, cx));
                this.model
                    .update(cx, |model, cx| model.save_git_path(&path, cx))
                    .detach();
                // Elegir un ejecutable implica usarlo.
                this.model
                    .update(cx, |model, cx| {
                        model.save_git_implementation(GitImplementation::Custom, cx)
                    })
                    .detach();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for GeneralPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let shell = model.terminal_shell();
        let implementation = model.git_implementation();
        let custom = implementation == GitImplementation::Custom;

        div()
            .id("general-settings")
            .test_support()
            .flex()
            .flex_col()
            .gap(rems(1.1))
            .child(
                section_block("general-terminal-section", "Terminal", cx)
                    .child(hint(
                        "The Terminal tab opens a shell in the repository directory.",
                        cx,
                    ))
                    .child(field(
                        "Shell",
                        mergeon_ui::select("general-terminal-shell")
                            .items(
                                TerminalShell::ALL
                                    .map(|shell| SelectOption::new(shell.as_str(), shell.label())),
                            )
                            .value(shell.as_str())
                            .on_change(cx.listener(|this, value: &SharedString, _, cx| {
                                if let Some(shell) = TerminalShell::parse(value) {
                                    this.model
                                        .update(cx, |model, cx| {
                                            model.save_terminal_shell(shell, cx)
                                        })
                                        .detach();
                                }
                            })),
                        cx,
                    ))
                    .child(hint(
                        "PowerShell and Git Bash are looked up in their usual locations.",
                        cx,
                    )),
            )
            .child(
                section_block("general-git-section", "Git", cx)
                    .child(hint(
                        "Mergon does not bundle git: it runs an external one. The system git (from PATH) is used unless you pick another executable.",
                        cx,
                    ))
                    .child(
                        mergeon_ui::radio_group("general-git-implementation")
                            .option(RadioOption::new(
                                GitImplementation::System.as_str(),
                                GitImplementation::System.label(),
                            ))
                            .option(RadioOption::new(
                                GitImplementation::Custom.as_str(),
                                GitImplementation::Custom.label(),
                            ))
                            .selected(implementation.as_str())
                            .on_change(cx.listener(|this, value: &SharedString, _, cx| {
                                if let Some(implementation) = GitImplementation::parse(value) {
                                    this.model
                                        .update(cx, |model, cx| {
                                            model.save_git_implementation(implementation, cx)
                                        })
                                        .detach();
                                }
                            })),
                    )
                    .child(field(
                        "Git path",
                        div()
                            .flex()
                            .items_center()
                            .gap(rems(0.5))
                            .child(
                                div().flex_1().min_w_0().child(
                                    mergeon_ui::input(&self.git_path)
                                        .cleanable(true)
                                        .disabled(!custom),
                                ),
                            )
                            .child(
                                mergeon_ui::button("general-git-browse")
                                    .outline()
                                    .sm()
                                    .label("Browse…")
                                    .disabled(!custom)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.browse_git(window, cx)
                                    })),
                            ),
                        cx,
                    ))
                    .when(!custom, |this| {
                        this.child(hint(
                            "Choose \"Custom Git executable\" to select your own git.",
                            cx,
                        ))
                    }),
            )
    }
}
