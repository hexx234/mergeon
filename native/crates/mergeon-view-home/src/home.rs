//! El inicio en dos columnas: a la izquierda los comandos y a la derecha los
//! repositorios recientes con su buscador.
//!
//! Sustituye al `Dashboard.vue` de tres columnas (workspaces, árbol de
//! repositorios y resumen del repositorio elegido): ahora la página es la del
//! diseño de referencia —comandos a la izquierda, lista a la derecha—, cada
//! fila abre su repositorio con doble clic y ofrece el menú contextual de la
//! fase 1: abrir, ajustes y quitar de la lista.
//!
//! Al entrar se comprueba la ruta de cada repositorio: los que ya no existen
//! se pintan apagados y su menú deja "Open" y "Repository settings…"
//! deshabilitados.

use std::collections::HashSet;

use gpui_kit::base::{Button as BaseButton, TestSupportExt as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px, relative, rems,
};
use mergeon_app::AppModel;
use mergeon_app::model_types::dialogs::ConfirmOptions;
use mergeon_ui::menu::{MenuItem, MenuTriggerExt as _};
use mergeon_ui::theme::with_alpha;
use mergeon_ui::{ActivePaletteExt as _, InputEvent, InputState, Lucide, Radius};

use crate::parts::plain_button;
use crate::util::locale_compare;

/// Ancho de la columna de comandos (el `aside` del diseño).
const COMMANDS_WIDTH: f32 = 208.;
/// Alto de una fila de comando.
const COMMAND_ROW_HEIGHT: f32 = 28.;

/// Las dos listas del inicio.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HomeSection {
    /// Todos los repositorios abiertos antes, locales o remotos.
    #[default]
    Recent,
}

impl HomeSection {
    /// Texto del comando de la columna izquierda.
    pub fn label(self) -> &'static str {
        "Recent repositories"
    }

    fn icon(self) -> Lucide {
        Lucide::FolderClock
    }

    fn id(self) -> &'static str {
        "home-section-recent"
    }
}

/// Orden de la lista de repositorios.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RepositorySort {
    /// Los más recientes primero (y los abiertos, al principio).
    #[default]
    Recent,
    /// Por nombre, en orden alfabético.
    Name,
}

impl RepositorySort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recent => "recent",
            Self::Name => "name",
        }
    }
}

/// Un repositorio de la lista del inicio: abierto o reciente.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryEntry {
    pub path: String,
    pub name: String,
    /// Rama actual conocida (vacía si aún no se ha leído).
    pub branch: String,
    /// ISO de la última apertura del store.
    pub last_opened: String,
}

/// `recentEntries`: abiertos primero y luego recientes, sin repetir ruta.
pub fn recent_entries(model: &AppModel) -> Vec<RepositoryEntry> {
    let mut seen = HashSet::new();
    let open = model.open_repositories().iter().map(|repo| {
        (
            repo.path.as_str(),
            repo.name.as_str(),
            repo.current_branch.clone().unwrap_or_default(),
            String::new(),
        )
    });
    let recent = model.recent_repositories().iter().map(|repo| {
        (
            repo.path.as_str(),
            repo.name.as_str(),
            repo.current_branch.clone(),
            repo.last_opened.clone().unwrap_or_default(),
        )
    });

    open.chain(recent)
        .filter(|(path, _, _, _)| !path.is_empty() && seen.insert(*path))
        .map(|(path, name, branch, last_opened)| RepositoryEntry {
            path: path.to_string(),
            name: name.to_string(),
            branch,
            last_opened,
        })
        .collect()
}

/// Menú contextual de una fila: abrir, ajustes y quitar de la lista.
///
/// Con la ruta desaparecida, "Open repository" y "Repository settings…" salen
/// deshabilitados: solo se puede quitar la entrada.
pub(crate) fn home_repository_menu(
    model: &Entity<AppModel>,
    repo_path: &str,
    missing: bool,
) -> Vec<MenuItem> {
    let open = {
        let model = model.clone();
        let path = repo_path.to_string();
        MenuItem::new("Open repository")
            .icon(Lucide::FolderOpen)
            .disabled(missing)
            .on_click(move |_, cx| {
                model
                    .update(cx, |model, cx| model.handle_open_repository(&path, cx))
                    .detach();
            })
    };
    let folder = {
        let model = model.clone();
        let path = repo_path.to_string();
        MenuItem::new("Show in Folder")
            .icon(Lucide::FolderSearch2)
            .disabled(missing)
            .on_click(move |_, cx| {
                model.update(cx, |model, cx| model.open_folder(&path, cx).detach());
            })
    };
    let settings = {
        let model = model.clone();
        MenuItem::new("Repository settings…")
            .icon(Lucide::Settings)
            .disabled(missing)
            .on_click(move |_, cx| {
                model.update(cx, |model, cx| model.open_settings("git", cx));
            })
    };
    let remove = {
        let model = model.clone();
        let path = repo_path.to_string();
        MenuItem::new("Remove from list")
            .icon(Lucide::Trash)
            .danger()
            .on_click(move |_, cx| {
                let model = model.clone();
                // Se arranca desde el contexto del modelo: es quien avisa del
                // resultado (y quien sigue vivo si el menú ya se cerró).
                model.update(cx, |model, cx| {
                    let removal = model.remove_recent_repository(&path, cx);
                    cx.spawn(async move |model, cx| match removal.await {
                        Ok(()) => model.update(cx, |model, cx| {
                            model.notify_success("Repository removed from recent list", cx);
                        }),
                        Err(error) => model.update(cx, |model, cx| {
                            model
                                .notify_error(&format!("Failed to remove repository: {error}"), cx);
                        }),
                    })
                    .detach();
                });
            })
    };
    vec![open, folder, settings, MenuItem::separator(), remove]
}

/// Lo que el inicio pinta del modelo. Se pinta desde aquí: leer el modelo al
/// pintar registraría la entidad y la ventana repintaría con cada aviso suyo
/// (el progreso de git, un toast, lo que se prepara en otro repositorio...).
#[derive(Debug, Clone, Default, PartialEq)]
struct HomeShown {
    entries: Vec<RepositoryEntry>,
    open_paths: Vec<String>,
}

impl HomeShown {
    fn read(model: &AppModel) -> Self {
        Self {
            entries: recent_entries(model),
            open_paths: model
                .open_repositories()
                .iter()
                .map(|repo| repo.path.clone())
                .collect(),
        }
    }
}

/// El inicio.
pub struct HomeView {
    model: Entity<AppModel>,
    section: HomeSection,
    sort: RepositorySort,
    /// Campo del buscador (filtra por nombre o por ruta).
    search: Entity<InputState>,
    /// Texto ya tecleado, tal cual se filtra.
    query: String,
    /// Rutas comprobadas en disco y cuáles de ellas ya no existen.
    checked: Vec<String>,
    missing: HashSet<String>,
    /// La fila marcada (la que abriría "Open" o el doble clic).
    selected_repo_path: Option<String>,
    list_scroll: ScrollHandle,
    /// Lo que se pinta del modelo.
    shown: HomeShown,
    /// Se pidió un repintado que aún no llegó: mientras tanto no se pide otro
    /// ni se relee el modelo.
    awaiting_render: bool,
    /// El modelo avisó con un repintado pendiente: se relee al pintar.
    stale: bool,
    renders: usize,
    _subscriptions: Vec<Subscription>,
}

impl HomeView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        let search = cx
            .new(|cx| InputState::new(window, cx).placeholder("Search by repository name or path"));
        let subscriptions = vec![
            cx.observe(&model, |this, _, cx| this.model_changed(cx)),
            cx.subscribe_in(&search, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.query = this.search.read(cx).value().to_string();
                    cx.notify();
                }
            }),
        ];

        let this = Self {
            model,
            section: HomeSection::Recent,
            sort: RepositorySort::Recent,
            search,
            query: String::new(),
            checked: Vec::new(),
            missing: HashSet::new(),
            selected_repo_path: None,
            list_scroll: ScrollHandle::new(),
            shown: HomeShown::default(),
            awaiting_render: false,
            stale: false,
            renders: 0,
            _subscriptions: subscriptions,
        };
        // El observador empieza a escuchar al final de este ciclo: un aviso del
        // modelo que ya estuviera en cola no le llegaría.
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            view.update(cx, |this, cx| this.model_changed(cx)).ok();
        });
        this
    }

    /// Veces que se pintó (tests).
    #[doc(hidden)]
    pub fn render_count(&self) -> usize {
        self.renders
    }

    /// El repositorio marcado en la lista.
    pub fn selected_repo_path(&self) -> Option<&str> {
        self.selected_repo_path.as_deref()
    }

    /// Sección que se está viendo.
    pub fn section(&self) -> HomeSection {
        self.section
    }

    /// Enseña todos los repositorios recientes (lo único que hay ahora).
    pub fn set_section(&mut self, section: HomeSection, cx: &mut Context<Self>) {
        self.section = section;
        self.set_search_query("", cx);
        self.set_sort(RepositorySort::Recent, cx);
    }

    /// Orden de la lista (`Recent` o `Name`).
    pub fn sort(&self) -> RepositorySort {
        self.sort
    }

    pub fn set_sort(&mut self, sort: RepositorySort, cx: &mut Context<Self>) {
        if self.sort == sort {
            return;
        }
        self.sort = sort;
        cx.notify();
    }

    /// Texto del buscador (lo escribe el campo; los tests lo fijan a mano).
    pub fn search_query(&self) -> &str {
        &self.query
    }

    /// Filtra la lista sin pasar por el campo.
    pub fn set_search_query(&mut self, query: impl Into<String>, cx: &mut Context<Self>) {
        self.query = query.into();
        cx.notify();
    }

    /// `selectRepository`.
    pub fn select_repository(&mut self, repo_path: &str, cx: &mut Context<Self>) {
        self.selected_repo_path = Some(repo_path.to_string());
        cx.notify();
    }

    /// Pide un repintado, salvo que ya haya uno pedido sin pintar.
    fn request_render(&mut self, cx: &mut Context<Self>) {
        if !self.awaiting_render {
            self.awaiting_render = true;
            cx.notify();
        }
    }

    /// El modelo avisó: se repinta solo si cambió algo de lo que se ve.
    fn model_changed(&mut self, cx: &mut Context<Self>) {
        if self.awaiting_render {
            self.stale = true;
            return;
        }
        let shown = HomeShown::read(self.model.read(cx));
        if shown != self.shown {
            self.shown = shown;
            self.check_paths(cx);
            self.request_render(cx);
        }
    }

    /// Comprueba en segundo plano qué rutas de la lista siguen existiendo (la
    /// primera vez y cada vez que la lista cambia).
    fn check_paths(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<String> = self
            .shown
            .entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect();
        if paths == self.checked {
            return;
        }
        self.checked = paths.clone();
        if paths.is_empty() {
            if !self.missing.is_empty() {
                self.missing.clear();
                cx.notify();
            }
            return;
        }
        // `is_dir` puede tardar (una ruta de red): fuera del hilo de la
        // interfaz, y la lista se repinta en cuanto se sabe.
        let check = cx.background_spawn(async move {
            paths
                .into_iter()
                .filter(|path| !std::path::Path::new(path).is_dir())
                .collect::<Vec<String>>()
        });
        cx.spawn(async move |this, cx| {
            let missing: HashSet<String> = check.await.into_iter().collect();
            this.update(cx, |this, cx| {
                if this.missing != missing {
                    this.missing = missing;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// `handleOpenRepositoryFromList`: marca la fila y la abre.
    fn handle_open_repository_from_list(&mut self, repo_path: &str, cx: &mut Context<Self>) {
        if repo_path.is_empty() || self.missing.contains(repo_path) {
            return;
        }
        self.selected_repo_path = Some(repo_path.to_string());
        self.model
            .update(cx, |model, cx| model.handle_open_repository(repo_path, cx))
            .detach();
        cx.notify();
    }

    /// Añade un repositorio del disco con el diálogo del sistema.
    fn handle_add_local(&mut self, cx: &mut Context<Self>) {
        self.model
            .update(cx, |model, cx| model.open_local_repository(cx))
            .detach();
    }

    /// Abre el diálogo genérico "Clone" (cualquier URL, sin GitHub).
    fn handle_clone_remote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::open_clone_from_url_dialog(window, cx);
    }

    /// Ajustes del repositorio (`Settings → Git`).
    fn handle_repository_settings(&mut self, cx: &mut Context<Self>) {
        self.model
            .update(cx, |model, cx| model.open_settings("git", cx));
    }

    /// `handleClearRecent`.
    fn handle_clear_recent(&mut self, cx: &mut Context<Self>) {
        let model = self.model.clone();
        let confirmation = model.update(cx, |model, cx| {
            model.confirm(
                ConfirmOptions {
                    title: Some("Clear recent repositories".to_string()),
                    description: Some(
                        "This will remove every repository from the recent list.".to_string(),
                    ),
                    confirm_text: Some("Clear all".to_string()),
                    cancel_text: Some("Cancel".to_string()),
                    variant: Some("destructive".to_string()),
                    ..Default::default()
                },
                cx,
            )
        });
        cx.spawn(async move |this, cx| {
            if !confirmation.await {
                return;
            }

            if let Err(error) = model
                .update(cx, |model, cx| model.clear_recent_repositories(cx))
                .await
            {
                log::error!("could not clear the recent repositories: {error}");
                return;
            }

            model.update(cx, |model, cx| {
                model.notify_success("Recent repositories cleared", cx);
            });
            this.update(cx, |this, _cx| {
                this.selected_repo_path = None;
            })
            .ok();
        })
        .detach();
    }

    // ------------------------------------------------------------------
    // Render
    // ------------------------------------------------------------------

    /// Una fila de la columna de comandos.
    #[allow(clippy::too_many_arguments)]
    fn command_row(
        id: &'static str,
        icon: Lucide,
        label: &'static str,
        selected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> BaseButton {
        let palette = *cx.palette();
        plain_button(SharedString::from(id), Radius::Sm.px(cx), window, cx)
            .flex()
            .items_center()
            .justify_start()
            .gap(rems(0.45))
            .w_full()
            .h(px(COMMAND_ROW_HEIGHT))
            .px(rems(0.45))
            .rounded(Radius::Sm.px(cx))
            .text_size(rems(0.8125))
            .line_height(relative(1.2))
            .text_color(if selected {
                palette.foreground
            } else {
                palette.text_2
            })
            .map(|this| {
                if selected {
                    this.bg(palette.sidebar_row_selected)
                        .font_weight(FontWeight::MEDIUM)
                } else {
                    this.hover(|style| style.bg(palette.sidebar_row_hover))
                }
            })
            .child(mergeon_ui::icon(icon).size(px(14.)).tone(if selected {
                mergeon_ui::IconTone::Active
            } else {
                mergeon_ui::IconTone::Muted
            }))
            .child(div().truncate().child(SharedString::from(label)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                on_click(this, window, cx);
            }))
    }

    /// El filete que separa bloques de comandos.
    fn command_separator(cx: &App) -> Div {
        div()
            .flex_shrink_0()
            .h(px(1.))
            .my(rems(0.35))
            .mx(rems(0.25))
            .bg(cx.palette().border)
    }

    /// La columna de comandos.
    fn render_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let palette = *cx.palette();
        div()
            .id("home-commands")
            .test_support()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .h_full()
            .w(px(COMMANDS_WIDTH))
            .gap(px(2.))
            .py(rems(0.5))
            .px(rems(0.4))
            .border_r_1()
            .border_color(palette.border)
            .bg(palette.sidebar)
            .child(Self::command_row(
                HomeSection::Recent.id(),
                HomeSection::Recent.icon(),
                HomeSection::Recent.label(),
                true,
                window,
                cx,
                |this, _, cx| this.set_section(HomeSection::Recent, cx),
            ))
            .child(Self::command_separator(cx))
            .child(Self::command_row(
                "home-add-local",
                Lucide::FolderPlus,
                "Add local repository…",
                false,
                window,
                cx,
                |this, _, cx| this.handle_add_local(cx),
            ))
            .child(Self::command_row(
                "home-clone-remote",
                Lucide::Cloud,
                "Clone remote repository…",
                false,
                window,
                cx,
                |this, window, cx| this.handle_clone_remote(window, cx),
            ))
            .child(Self::command_row(
                "home-repository-settings",
                Lucide::Settings,
                "Repository settings…",
                false,
                window,
                cx,
                |this, _, cx| this.handle_repository_settings(cx),
            ))
            .child(Self::command_separator(cx))
            .child(Self::command_row(
                "home-clear-recent",
                Lucide::ListX,
                "Clear recent…",
                false,
                window,
                cx,
                |this, _, cx| this.handle_clear_recent(cx),
            ))
            .into_any_element()
    }

    /// Las filas que pasan el filtro del buscador (nombre o ruta, sin
    /// distinguir mayúsculas).
    fn filtered_entries(&self) -> Vec<RepositoryEntry> {
        let query = self.query.trim().to_lowercase();
        let mut entries: Vec<RepositoryEntry> = self
            .shown
            .entries
            .iter()
            .filter(|entry| {
                query.is_empty()
                    || entry.name.to_lowercase().contains(&query)
                    || entry.path.to_lowercase().contains(&query)
                    || entry.branch.to_lowercase().contains(&query)
            })
            .cloned()
            .collect();
        if self.sort == RepositorySort::Name {
            entries.sort_by(|left, right| locale_compare(&left.name, &right.name));
        }
        entries
    }

    /// Una fila de la lista de repositorios.
    fn render_repository_row(
        &self,
        repo: &RepositoryEntry,
        open: bool,
        missing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = *cx.palette();
        let selected = self.selected_repo_path.as_deref() == Some(repo.path.as_str());
        let path = repo.path.clone();
        let menu_model = self.model.clone();
        let menu_path = repo.path.clone();
        let name = repo.name.clone();
        let branch = repo.branch.clone();
        let accessible = if branch.is_empty() {
            format!("Repository {}", repo.name)
        } else {
            format!("Repository {} ({branch})", repo.name)
        };
        let row_path = repo.path.clone();

        plain_button(
            SharedString::from(format!("repo:{}", repo.path)),
            Radius::Sm.px(cx),
            window,
            cx,
        )
        .aria_label(SharedString::from(accessible))
        .w_full()
        .flex()
        .items_center()
        .gap(rems(0.6))
        .px(rems(0.5))
        .py(rems(0.3))
        .rounded(Radius::Sm.px(cx))
        .text_color(if missing {
            with_alpha(palette.foreground, 0.45)
        } else {
            palette.foreground.into()
        })
        .map(|this| {
            if selected && !missing {
                this.bg(palette.sidebar_row_selected)
            } else {
                this.hover(|style| style.bg(palette.sidebar_row_hover))
            }
        })
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            // `@click` marca la fila; `@dblclick` además la abre.
            this.select_repository(&path, cx);
            if event.click_count() == 2 {
                this.handle_open_repository_from_list(&path, cx);
            }
        }))
        .child(
            mergeon_ui::icon(Lucide::FolderGit2)
                .size(px(14.))
                .tone(if missing {
                    mergeon_ui::IconTone::Muted
                } else if open {
                    mergeon_ui::IconTone::Active
                } else {
                    mergeon_ui::IconTone::Muted
                }),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(rems(0.4))
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_size(rems(0.8125))
                                .font_weight(FontWeight::MEDIUM)
                                .child(SharedString::from(name)),
                        )
                        .when(!branch.is_empty(), |this| {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(rems(0.6875))
                                    .text_color(palette.text_3)
                                    .child(SharedString::from(format!("({branch})"))),
                            )
                        })
                        .when(open, |this| {
                            // Punto de "abierto": el mismo de la lista anterior.
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .size(rems(0.4))
                                    .rounded_full()
                                    .bg(palette.primary),
                            )
                        })
                        .when(missing, |this| {
                            this.child(
                                div()
                                    .id(SharedString::from(format!("repo-missing:{}", row_path)))
                                    .test_support()
                                    .flex_shrink_0()
                                    .px(rems(0.3))
                                    .rounded(Radius::Xs.px(cx))
                                    .border_1()
                                    .border_color(with_alpha(palette.foreground, 0.25))
                                    .text_size(rems(0.6875))
                                    .line_height(relative(1.3))
                                    .text_color(with_alpha(palette.foreground, 0.55))
                                    .child("Missing"),
                            )
                        }),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(rems(0.75))
                        .line_height(relative(1.3))
                        .text_color(if missing {
                            with_alpha(palette.text_3, 0.7)
                        } else {
                            palette.text_3.into()
                        })
                        .child(SharedString::from(repo.path.clone())),
                ),
        )
        .context_menu_items(move |_, _| home_repository_menu(&menu_model, &menu_path, missing))
    }

    /// La lista de repositorios locales (o el aviso de que no hay ninguno).
    fn render_local(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let palette = *cx.palette();
        let entries = self.filtered_entries();
        if self.shown.entries.is_empty() {
            return div()
                .flex()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .child(
                    mergeon_ui::empty_state("No repositories yet")
                        .description(
                            "Add a repository from this computer or clone one from GitHub to \
                             see it here.",
                        )
                        .icon(Lucide::FolderGit2),
                )
                .into_any_element();
        }
        if entries.is_empty() {
            return div()
                .flex()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .child(
                    mergeon_ui::empty_state("No matches")
                        .description("No repository matches the search.")
                        .icon(Lucide::Search),
                )
                .into_any_element();
        }

        let open_paths = self.shown.open_paths.clone();
        let rows: Vec<_> = entries
            .into_iter()
            .map(|entry| {
                let open = open_paths.contains(&entry.path);
                let missing = self.missing.contains(&entry.path);
                self.render_repository_row(&entry, open, missing, window, cx)
                    .into_any_element()
            })
            .collect();

        div()
            .id("home-repositories")
            .test_support()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap(px(1.))
            .overflow_y_scroll()
            .track_scroll(&self.list_scroll)
            .px(rems(0.5))
            .py(rems(0.3))
            .border_color(palette.border)
            .children(rows)
            .vertical_scrollbar(&self.list_scroll)
            .into_any_element()
    }

    /// El buscador y el recuento de la cabecera de la lista.
    fn render_toolbar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let palette = *cx.palette();
        let shown = self.shown.entries.len();
        let visible = self.filtered_entries().len();
        let count = if visible == shown {
            format!("{shown}")
        } else {
            format!("{visible} / {shown}")
        };
        div()
            .id("home-toolbar")
            .test_support()
            .flex()
            .items_center()
            .gap(rems(0.5))
            .flex_shrink_0()
            .h(px(44.))
            .px(rems(0.75))
            .border_b_1()
            .border_color(palette.border)
            .child(
                // `Select` occupies all the available width by default. It must
                // be a compact control at the left of the search field, not a
                // replacement for it.
                div()
                    .id("home-sort")
                    .test_support()
                    .flex_none()
                    .w(px(180.))
                    .child(
                        mergeon_ui::select("home-sort-select")
                            .full_width(false)
                            .items([
                                mergeon_ui::SelectOption::new("recent", "Recently opened"),
                                mergeon_ui::SelectOption::new("name", "Name"),
                            ])
                            .value(self.sort.as_str())
                            .on_change(cx.listener(|this, value: &SharedString, _, cx| {
                                this.set_sort(
                                    if value.as_ref() == "name" {
                                        RepositorySort::Name
                                    } else {
                                        RepositorySort::Recent
                                    },
                                    cx,
                                );
                            })),
                    ),
            )
            .child(
                div()
                    .id("home-search")
                    .test_support()
                    .flex_1()
                    .min_w(px(180.))
                    .child(mergeon_ui::input(&self.search).cleanable(true)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(rems(0.75))
                    .text_color(palette.text_3)
                    .child(SharedString::from(count)),
            )
            .into_any_element()
    }
}

impl Render for HomeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.awaiting_render = false;
        // Si quedaron avisos sin recoger (el inicio estaba tapado), se recogen
        // justo después: leer el modelo aquí lo registraría y la ventana
        // repintaría con cualquier aviso suyo.
        if self.stale {
            self.stale = false;
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                view.update(cx, |this, cx| this.model_changed(cx)).ok();
            });
        }

        let palette = *cx.palette();
        let commands = self.render_commands(window, cx);
        let toolbar = self.render_toolbar(cx);
        let body = self.render_local(window, cx);

        div()
            .id("home")
            .test_support()
            .flex()
            .w_full()
            .h_full()
            .min_h_0()
            .min_w_0()
            .bg(palette.background)
            .text_color(palette.foreground)
            .child(commands)
            .child(
                div()
                    .id("home-list-panel")
                    .test_support()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(toolbar)
                    .child(body),
            )
    }
}
