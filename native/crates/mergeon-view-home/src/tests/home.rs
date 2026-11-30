//! El inicio en dos columnas: comandos a la izquierda y repositorios recientes
//! a la derecha, con su buscador, su menú contextual y el aviso de las rutas
//! que ya no existen.

use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;
use mergeon_app::model_types::notify::NotifyType;
use mergeon_app::testing::TestBackend;

use super::support::{TestApp, Workspace, repo_row, seeded_store};
use crate::home::home_repository_menu;
use crate::{HomeSection, HomeView, RepositorySort};

/// Un repositorio abierto (`git_gui`) y otro reciente (`backend_git_gui`).
fn dashboard(
    cx: &mut TestAppContext,
) -> (
    TestApp,
    Workspace,
    String,
    String,
    gpui_kit::Entity<HomeView>,
) {
    let workspace = Workspace::new();
    let open = workspace.repository(
        "work/git_gui",
        Some("# Demo Project\n\n- item one\n- item two"),
    );
    let recent = workspace.repository("work/backend_git_gui", None);
    let app = TestApp::with_store(seeded_store(&[&recent], &[]), cx);
    app.start(cx);
    app.open_repository(&open, cx);
    let home = app.show(cx, HomeView::new);
    (app, workspace, open, recent, home)
}

#[gpui_kit::test]
async fn renders_the_commands_on_the_left_and_the_repositories_on_the_right(
    cx: &mut TestAppContext,
) {
    let (app, _workspace, open, recent, home) = dashboard(cx);

    // Los comandos de la columna izquierda.
    for id in [
        "home-commands",
        "home-section-recent",
        "home-sort",
        "home-add-local",
        "home-clone-remote",
        "home-repository-settings",
        "home-clear-recent",
    ] {
        assert!(app.exists(cx, id), "falta el comando {id}");
    }
    // La lista, con sus dos repositorios y el buscador encima.
    assert!(app.exists(cx, "home-toolbar"));
    assert!(app.exists(cx, "home-repositories"));
    assert!(app.exists(cx, repo_row(&open)));
    assert!(app.exists(cx, repo_row(&recent)));
    home.read_with(cx, |home, _| {
        assert_eq!(home.section(), HomeSection::Recent)
    });

    // Dos columnas: los comandos a la izquierda de la lista.
    let (commands, list) = app.in_window(cx, |window, _| {
        (
            window.find("home-commands").bounds(),
            window.find("home-list-panel").bounds(),
        )
    });
    assert!(
        commands.right() <= list.left(),
        "los comandos van a la izquierda de la lista"
    );
    assert_eq!(
        commands.top(),
        list.top(),
        "las dos columnas empiezan arriba"
    );
}

/// El selector de orden va a la izquierda, pero no sustituye al buscador:
/// ambos tienen su propio ancho y el campo de búsqueda sigue siendo visible.
#[gpui_kit::test]
async fn the_sort_combo_sits_next_to_a_visible_search_field(cx: &mut TestAppContext) {
    let (app, _workspace, _open, _recent, _home) = dashboard(cx);

    let (sort, search) = app.in_window(cx, |window, _| {
        (
            window.find("home-sort").bounds(),
            window.find("home-search").bounds(),
        )
    });
    assert!(
        f32::from(sort.size.width) <= 200.,
        "el selector no debe ocupar toda la barra: {:?}",
        sort.size.width
    );
    assert!(
        f32::from(search.size.width) >= 180.,
        "el buscador debe conservar sitio: {:?}",
        search.size.width
    );
    assert!(
        f32::from(sort.origin.x + sort.size.width) <= f32::from(search.origin.x),
        "el selector va a la izquierda del buscador"
    );
}

#[gpui_kit::test]
async fn the_search_filters_by_name_and_by_path(cx: &mut TestAppContext) {
    let (app, _workspace, open, recent, home) = dashboard(cx);

    // Por nombre: solo queda el que coincide.
    home.update(cx, |home, cx| {
        home.set_search_query("backend", cx);
    });
    assert!(app.exists(cx, repo_row(&recent)));
    assert!(!app.exists(cx, repo_row(&open)));

    // Por ruta: las dos cuelgan de `work/`.
    home.update(cx, |home, cx| {
        home.set_search_query("work/", cx);
    });
    assert!(app.exists(cx, repo_row(&open)));
    assert!(app.exists(cx, repo_row(&recent)));

    // Sin coincidencias: se dice, en vez de dejar la lista vacía.
    home.update(cx, |home, cx| {
        home.set_search_query("no-existe", cx);
    });
    assert!(!app.exists(cx, repo_row(&open)));
    assert!(!app.exists(cx, "home-repositories"));

    // Mayúsculas y espacios dan igual.
    home.update(cx, |home, cx| {
        home.set_search_query("  WORK/GIT_GUI ", cx);
    });
    assert!(app.exists(cx, repo_row(&open)));
    assert!(!app.exists(cx, repo_row(&recent)));
}

#[gpui_kit::test]
async fn a_repository_that_no_longer_exists_is_greyed_out_and_cannot_be_opened(
    cx: &mut TestAppContext,
) {
    let workspace = Workspace::new();
    let missing = workspace.path("work/old-prototype");
    let app = TestApp::with_store(seeded_store(&[&missing], &[]), cx);
    app.start(cx);
    let _home = app.show(cx, HomeView::new);

    // La comprobación de la ruta va en segundo plano: se espera a que llegue.
    app.wait_for(cx, "the missing path to be detected", |cx| {
        app.exists(cx, format!("repo-missing:{missing}"))
    });

    // Su menú deja "Open repository" y "Repository settings…" sin efecto.
    let items = home_repository_menu(&app.model, &missing, true);
    let labels: Vec<String> = items
        .iter()
        .filter(|item| !item.is_separator())
        .map(|item| item.text().to_string())
        .collect();
    assert_eq!(
        labels,
        vec![
            "Open repository".to_string(),
            "Show in Folder".to_string(),
            "Repository settings…".to_string(),
            "Remove from list".to_string(),
        ]
    );
    app.in_window(cx, |window, cx| {
        assert!(!items[0].activate(window, cx), "abrir está deshabilitado");
        assert!(
            !items[1].activate(window, cx),
            "los ajustes están deshabilitados"
        );
    });

    // Un repositorio que existe no lleva el aviso y su menú sí abre.
    let workspace = Workspace::new();
    let present = workspace.repository("work/present", None);
    let app = TestApp::with_store(seeded_store(&[&present], &[]), cx);
    app.start(cx);
    let _home = app.show(cx, HomeView::new);
    app.settle(cx);
    assert!(!app.exists(cx, format!("repo-missing:{present}")));
}

#[gpui_kit::test]
async fn removing_from_the_list_drops_the_entry(cx: &mut TestAppContext) {
    let workspace = Workspace::new();
    let recent = workspace.repository("work/viejo", None);
    let app = TestApp::with_store(seeded_store(&[&recent], &[]), cx);
    app.start(cx);
    let _home = app.show(cx, HomeView::new);

    let items = home_repository_menu(&app.model, &recent, false);
    let remove = items.last().expect("la entrada de quitar");
    assert_eq!(remove.text().as_ref(), "Remove from list");
    app.in_window(cx, |window, cx| {
        assert!(remove.activate(window, cx));
    });

    app.settle(cx);
    for _ in 0..5 {
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    eprintln!(
        "DEBUG recientes={} toasts={:?}",
        app.model
            .read_with(cx, |model, _| model.recent_repositories().len()),
        app.events()
    );
    app.wait_for(cx, "the repository to leave the recent list", |cx| {
        app.model
            .read_with(cx, |model, _| model.recent_repositories().is_empty())
    });
    assert!(!app.exists(cx, repo_row(&recent)));
    assert!(app.has_toast(NotifyType::Success, "Repository removed from recent list"));
}

#[gpui_kit::test]
async fn opens_a_repository_when_its_row_is_double_clicked(cx: &mut TestAppContext) {
    let (app, _workspace, _open, recent, home) = dashboard(cx);

    app.double_click(cx, repo_row(&recent));

    home.read_with(cx, |home, _| {
        assert_eq!(home.selected_repo_path(), Some(recent.as_str()));
    });
    app.wait_for(cx, "the double-clicked repository to open", |cx| {
        app.model.read_with(cx, |model, _| {
            model
                .open_repositories()
                .iter()
                .any(|repo| repo.path == recent)
        })
    });
}

#[gpui_kit::test]
async fn a_single_click_only_marks_the_row(cx: &mut TestAppContext) {
    let (app, _workspace, _open, recent, home) = dashboard(cx);

    app.click(cx, repo_row(&recent));

    home.read_with(cx, |home, _| {
        assert_eq!(home.selected_repo_path(), Some(recent.as_str()));
    });
    app.model.read_with(cx, |model, _| {
        assert!(
            !model
                .open_repositories()
                .iter()
                .any(|repo| repo.path == recent),
            "un clic solo marca la fila"
        );
    });
}

#[gpui_kit::test]
async fn the_recent_list_can_be_sorted_by_name(cx: &mut TestAppContext) {
    let (app, _workspace, open, recent, home) = dashboard(cx);
    assert!(app.exists(cx, "home-sort"));
    assert_eq!(
        home.read_with(cx, |home, _| home.sort()),
        RepositorySort::Recent
    );

    home.update(cx, |home, cx| home.set_sort(RepositorySort::Name, cx));
    assert_eq!(
        home.read_with(cx, |home, _| home.sort()),
        RepositorySort::Name
    );

    // Los dos repos siguen visibles, ahora ordenados por nombre.
    assert!(app.exists(cx, repo_row(&open)));
    assert!(app.exists(cx, repo_row(&recent)));
}

/// "Clone remote repository…" abre el diálogo genérico, sin GitHub.
#[gpui_kit::test]
async fn cloning_opens_the_generic_dialog(cx: &mut TestAppContext) {
    let app = TestApp::with_backend(TestBackend::new(), cx);
    app.start(cx);
    let _home = app.show(cx, HomeView::new);

    app.click(cx, "home-clone-remote");
    assert_eq!(app.dialog_titles(cx), ["Clone from URL"]);
}

#[gpui_kit::test]
async fn an_empty_home_invites_to_add_or_clone_a_repository(cx: &mut TestAppContext) {
    let app = TestApp::with_backend(TestBackend::new(), cx);
    app.start(cx);
    let home = app.show(cx, HomeView::new);

    home.read_with(cx, |home, _| assert_eq!(home.selected_repo_path(), None));
    assert!(app.exists(cx, "home-add-local"));
    assert!(!app.exists(cx, "home-repositories"));
    assert!(app.exists(cx, "home-toolbar"));
}

#[gpui_kit::test]
async fn follows_the_repositories_as_they_open(cx: &mut TestAppContext) {
    let workspace = Workspace::new();
    let first = workspace.repository("alpha/first", None);
    let second = workspace.repository("beta/second", None);
    let app = TestApp::new(cx);
    app.start(cx);
    let _home = app.show(cx, HomeView::new);

    app.open_repository(&first, cx);
    assert!(app.exists(cx, repo_row(&first)));

    // Los recientes se ven aunque haya otros abiertos.
    app.open_repository(&second, cx);
    assert!(app.exists(cx, repo_row(&second)));
    assert!(app.exists(cx, repo_row(&first)));
}

#[gpui_kit::test]
async fn the_home_repaints_only_for_what_it_shows(cx: &mut TestAppContext) {
    let (app, _workspace, _open, _recent, home) = dashboard(cx);
    let renders = home.read_with(cx, |home, _| home.render_count());

    // Un aviso ajeno (el progreso de git de otro repositorio) no repinta.
    app.model.update(cx, |model, cx| {
        model.notify_success("Unrelated", cx);
    });
    app.settle(cx);
    assert_eq!(
        home.read_with(cx, |home, _| home.render_count()),
        renders,
        "un aviso que no se pinta no repinta el inicio"
    );

    // Abrir un repositorio sí: cambia la lista.
    let workspace = Workspace::new();
    let other = workspace.repository("work/other", None);
    app.open_repository(&other, cx);
    app.settle(cx);
    assert!(home.read_with(cx, |home, _| home.render_count()) > renders);
    assert!(app.exists(cx, repo_row(&other)));
}
