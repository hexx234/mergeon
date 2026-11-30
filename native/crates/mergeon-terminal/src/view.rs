//! La pestaña del terminal: el elemento que pinta la rejilla y la vista que
//! habla con el PTY.
//!
//! El proceso escribe en el PTY; un hilo lector manda los bytes por un canal y
//! aquí se pasan al parser (`vte`) para actualizar la rejilla. Pintar es un
//! `Element` propio: una sola pasada por las filas visibles con fondos por
//! tramo y una línea de texto con estilos por tramo, en vez de un `div` por
//! celda.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use gpui_kit::ParentElement as _;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Bounds, Context, Element, ElementId, Entity, FocusHandle, Focusable, Font, FontStyle,
    FontWeight, GlobalElementId, Hsla, InspectorElementId, InteractiveElement as _, IntoElement,
    KeyDownEvent, LayoutId, MouseButton, Pixels, Render, SharedString, Style, Styled as _, TextRun,
    Window, div, fill, font, point, px, relative, size,
};
use mergeon_store::TerminalShell;
use mergeon_ui::ActivePaletteExt as _;

use crate::grid::{Color, Grid, Pen, Row, indexed_rgb};
use crate::session::Session;

/// Cuerpo de la terminal respecto del rem (13px con el rem por defecto).
const FONT_SIZE_REMS: f32 = 0.8125;
/// Interlineado del monoespaciado (1.25).
const LINE_HEIGHT_RATIO: f32 = 1.3;
/// Parpadeo del cursor.
const BLINK: Duration = Duration::from_millis(530);
/// Cadencia con la que se recoge la salida del proceso.
const POLL: Duration = Duration::from_millis(16);
/// Ticks de `POLL` que dura un parpadeo.
const BLINK_TICKS: u64 = (BLINK.as_millis() as u64) / (POLL.as_millis() as u64);
/// Cadencia cuando todavía no hay proceso.
const IDLE: Duration = Duration::from_millis(200);

/// Lo que mide el texto de la terminal.
struct Metrics {
    font: Font,
    font_size: Pixels,
    line_height: Pixels,
    /// Ancho de una celda (`1ch`): la fuente es monoespaciada.
    ch: Pixels,
}

impl Metrics {
    fn new(window: &Window, cx: &App) -> Self {
        let font_size = window.rem_size() * FONT_SIZE_REMS;
        let font = font(cx.theme().mono_font_family.clone());
        let text_system = window.text_system();
        let font_id = text_system.resolve_font(&font);
        let ch = text_system
            .ch_advance(font_id, font_size)
            .unwrap_or(font_size * 0.6);
        Self {
            font,
            font_size,
            line_height: font_size * LINE_HEIGHT_RATIO,
            ch,
        }
    }
}

/// El estado que comparte la vista con el elemento que pinta.
struct TerminalState {
    grid: Grid,
    parser: vte::Parser,
    session: Option<Session>,
    /// Líneas desplazadas hacia arriba (`0` = siguiendo la salida).
    scroll_offset: usize,
    exited: bool,
    /// El shell ya escribió algo: no hace falta el aviso de espera.
    written: bool,
    cols: u16,
    rows: u16,
}

impl TerminalState {
    /// Pasa al parser lo que haya llegado. Devuelve si algo cambió.
    fn drain(&mut self) -> bool {
        let Some(mut session) = self.session.take() else {
            return false;
        };
        let mut changed = false;
        loop {
            match session.output.try_recv() {
                Ok(bytes) => {
                    self.parser.advance(&mut self.grid, &bytes);
                    self.written |= !bytes.is_empty();
                    // El shell pregunta (posición del cursor, tipo de
                    // terminal) y hay que contestarle o se queda esperando.
                    let responses = std::mem::take(&mut self.grid.responses);
                    if !responses.is_empty() {
                        session.write(&responses);
                    }
                    changed = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.exited = true;
                    break;
                }
            }
        }
        if !self.exited && session.has_exited() {
            self.exited = true;
            changed = true;
        }
        self.session = Some(session);
        changed
    }

    fn write(&mut self, bytes: &[u8]) {
        if let Some(session) = self.session.as_mut() {
            session.write(bytes);
        }
    }

    fn scroll_to_bottom(&mut self) {
        self.scroll_offset = 0;
    }
}

/// La pestaña del terminal de un repositorio.
pub struct TerminalView {
    focus_handle: FocusHandle,
    state: Rc<RefCell<TerminalState>>,
    cwd: Option<PathBuf>,
    /// El intérprete elegido en Settings → General.
    shell: TerminalShell,
    git_path: Option<String>,
    started: bool,
    /// Cuándo se abrió el shell (para el aviso de espera).
    started_at: Option<Instant>,
    cursor_on: bool,
    error: Option<SharedString>,
}

impl TerminalView {
    /// `cwd` es el directorio del repositorio: el shell arranca ahí.
    pub fn new(cwd: Option<PathBuf>, shell: TerminalShell, cx: &mut Context<Self>) -> Self {
        Self::new_with_git_path(cwd, shell, None, cx)
    }

    /// Igual que `new`, añadiendo al shell el directorio del Git personalizado.
    pub fn new_with_git_path(
        cwd: Option<PathBuf>,
        shell: TerminalShell,
        git_path: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = Rc::new(RefCell::new(TerminalState {
            grid: Grid::new(80, 24),
            parser: vte::Parser::new(),
            session: None,
            scroll_offset: 0,
            exited: false,
            written: false,
            cols: 80,
            rows: 24,
        }));

        // El shell arranca ya con el tamaño de partida: si la vista nunca
        // llegara a medirse (o se midiera con un tamaño absurdo) no se queda
        // en blanco sin haber intentado nada.
        let watched = state.clone();
        cx.spawn(async move |this, cx| {
            let mut ticks: u64 = 0;
            loop {
                let running = watched.borrow().session.is_some();
                cx.background_executor()
                    .timer(if running { POLL } else { IDLE })
                    .await;
                ticks += 1;
                let changed = watched.borrow_mut().drain();
                let blink = ticks.is_multiple_of(BLINK_TICKS);
                if (changed || blink)
                    && this
                        .update(cx, |this, cx| {
                            if blink {
                                this.cursor_on = !this.cursor_on;
                            }
                            cx.notify();
                        })
                        .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let mut this = Self {
            focus_handle: cx.focus_handle(),
            state,
            cwd,
            shell,
            git_path,
            started: false,
            started_at: None,
            cursor_on: true,
            error: None,
        };
        // Arranca sin esperar a que la vista se mida: el panel de la pestaña
        // Terminal enseña el intérprete (o su error) en el primer frame.
        this.ensure_started(cx);
        this
    }

    /// Le da el foco al terminal (al entrar en la pestaña).
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus_handle, cx);
    }

    /// Abre el shell la primera vez que hace falta.
    fn ensure_started(&mut self, cx: &mut Context<Self>) {
        if self.started {
            return;
        }
        self.started = true;
        self.started_at = Some(Instant::now());
        let (cols, rows) = {
            let state = self.state.borrow();
            (state.cols, state.rows)
        };
        match Session::spawn_with_git_path(
            self.cwd.as_deref(),
            self.shell,
            self.git_path.as_deref(),
            cols,
            rows,
        ) {
            Ok(session) => {
                let mut state = self.state.borrow_mut();
                state.session = Some(session);
                state.exited = false;
            }
            Err(error) => {
                log::error!("no se pudo abrir el terminal: {error:#}");
                self.error = Some(format!("Could not start the terminal: {error}").into());
            }
        }
        cx.notify();
    }

    /// Ajusta la rejilla y el PTY al tamaño disponible.
    fn resize(&mut self, cols: usize, rows: usize, cx: &mut Context<Self>) {
        let cols = cols.clamp(2, u16::MAX as usize) as u16;
        let rows = rows.clamp(1, u16::MAX as usize) as u16;
        let changed = {
            let mut state = self.state.borrow_mut();
            if (state.cols, state.rows) == (cols, rows) {
                false
            } else {
                state.cols = cols;
                state.rows = rows;
                let pen = state.grid.pen;
                state.grid.resize(cols as usize, rows as usize, pen);
                if let Some(session) = state.session.as_mut() {
                    session.resize(cols, rows);
                }
                state.scroll_offset = state
                    .scroll_offset
                    .min(state.grid.scrollback.len().saturating_sub(0));
                true
            }
        };
        self.ensure_started(cx);
        if changed {
            cx.notify();
        }
    }

    fn scroll_by(&mut self, lines: isize, cx: &mut Context<Self>) {
        let mut state = self.state.borrow_mut();
        let max = state.grid.scrollback.len();
        state.scroll_offset =
            (state.scroll_offset as isize + lines).clamp(0, max as isize) as usize;
        drop(state);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        // Los atajos de la app (y del sistema) mandan sobre la terminal.
        if modifiers.platform {
            return;
        }

        if modifiers.control && modifiers.shift {
            match keystroke.key.as_str() {
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.paste(&text);
                    }
                    cx.stop_propagation();
                    return;
                }
                "c" => {
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        if modifiers.shift {
            match keystroke.key.as_str() {
                "pageup" => {
                    self.scroll_by(12, cx);
                    cx.stop_propagation();
                    return;
                }
                "pagedown" => {
                    self.scroll_by(-12, cx);
                    cx.stop_propagation();
                    return;
                }
                "up" => {
                    self.scroll_by(1, cx);
                    cx.stop_propagation();
                    return;
                }
                "down" => {
                    self.scroll_by(-1, cx);
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        let application_cursor = self.state.borrow().grid.application_cursor;
        let Some(bytes) = key_bytes(keystroke, application_cursor) else {
            return;
        };
        {
            let mut state = self.state.borrow_mut();
            state.write(&bytes);
            state.scroll_to_bottom();
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Pega texto: entre marcas si el shell lo pidió (`?2004`).
    fn paste(&mut self, text: &str) {
        let mut state = self.state.borrow_mut();
        if state.grid.bracketed_paste {
            state.write(b"\x1b[200~");
            state.write(text.as_bytes());
            state.write(b"\x1b[201~");
        } else {
            state.write(text.as_bytes());
        }
        state.scroll_to_bottom();
    }

    fn paint(
        &mut self,
        bounds: Bounds<Pixels>,
        metrics: &Metrics,
        window: &mut Window,
        cx: &mut App,
    ) {
        let palette = *cx.palette();
        let background: Hsla = palette.bg_base.into();
        let foreground: Hsla = palette.text_1.into();
        window.paint_quad(fill(bounds, background));

        let text_system = window.text_system().clone();
        let state = self.state.borrow();
        let grid = &state.grid;
        let visible_rows = (bounds.size.height / metrics.line_height).floor().max(1.) as usize;
        let total = grid.total_lines();
        let bottom = total.saturating_sub(state.scroll_offset);
        let first = bottom.saturating_sub(visible_rows);

        for (offset, index) in (first..bottom).enumerate() {
            let Some(row) = grid.line(index) else {
                continue;
            };
            let y = bounds.origin.y + metrics.line_height * offset as f32;

            // Fondos: un rectángulo por tramo de celdas con el mismo color.
            let mut x = bounds.origin.x;
            let mut run_start = 0usize;
            let mut run_color = Color::Default;
            let mut run_width = 0.0f32;
            for (column, cell) in row.cells.iter().enumerate() {
                let color = effective_bg(cell.pen);
                if column == 0 {
                    run_color = color;
                    run_start = 0;
                    run_width = cell_width(cell, metrics);
                    continue;
                }
                if color == run_color {
                    run_width += cell_width(cell, metrics);
                    continue;
                }
                if run_color != Color::Default {
                    let rect = Bounds {
                        origin: point(x, y),
                        size: size(px(run_width), metrics.line_height),
                    };
                    window.paint_quad(fill(rect, rect_color(run_color, background)));
                }
                x += px(run_width);
                run_start = column;
                run_color = color;
                run_width = cell_width(cell, metrics);
            }
            let _ = run_start;
            if run_color != Color::Default {
                let rect = Bounds {
                    origin: point(x, y),
                    size: size(px(run_width), metrics.line_height),
                };
                window.paint_quad(fill(rect, rect_color(run_color, background)));
            }

            // Texto: una línea con un tramo por color de primer plano.
            let (text, runs) = row_text(row, metrics, foreground);
            if text.is_empty() {
                continue;
            }
            let line = text_system.shape_line(text.into(), metrics.font_size, &runs, None);
            if let Err(error) = line.paint(
                point(bounds.origin.x, y),
                metrics.line_height,
                gpui_kit::TextAlign::Left,
                None,
                window,
                cx,
            ) {
                log::debug!("no se pudo pintar una línea del terminal: {error}");
            }
        }

        // Cursor: solo en la pantalla (no en el historial) y si el shell lo
        // quiere ver.
        if state.scroll_offset == 0
            && grid.cursor_visible
            && self.cursor_on
            && grid.cursor_row < grid.rows
        {
            let origin = point(
                bounds.origin.x + metrics.ch * grid.cursor_col as f32,
                bounds.origin.y + metrics.line_height * grid.cursor_row as f32,
            );
            let rect = Bounds {
                origin,
                size: size(metrics.ch, metrics.line_height),
            };
            window.paint_quad(fill(rect, foreground.opacity(0.45)));
        }
    }

    /// El shell está vivo pero todavía no escribió nada (arrancar PowerShell
    /// puede tardar): se dice qué se está esperando en vez de dejar el panel
    /// en blanco.
    fn waiting_hint(&self) -> Option<SharedString> {
        let state = self.state.borrow();
        if state.exited || state.written || self.error.is_some() {
            return None;
        }
        let started = self.started_at?;
        if started.elapsed() < Duration::from_millis(1500) {
            return None;
        }
        Some(SharedString::from(format!(
            "Waiting for {} … (Settings → General → Terminal changes the interpreter)",
            self.shell.label()
        )))
    }

    /// El intérprete murió sin dejar nada en pantalla: se dice qué elegir en
    /// Settings en vez de dejar el panel en blanco.
    fn exited_hint(&self) -> Option<SharedString> {
        let state = self.state.borrow();
        if !state.exited || self.error.is_some() {
            return None;
        }
        let blank = state
            .grid
            .lines
            .iter()
            .all(|line| line.cells.iter().all(|cell| cell.ch == ' '));
        blank.then(|| {
            SharedString::from(format!(
                "The shell ({}) exited without writing anything. Pick another one in Settings → General → Terminal.",
                self.shell.label()
            ))
        })
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TerminalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *cx.palette();
        let view = cx.entity();
        let hint = self.exited_hint().or_else(|| self.waiting_hint());
        div()
            .id("workspace-terminal")
            .test_support()
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .min_h_0()
            .min_w_0()
            .bg(palette.bg_base)
            .track_focus(&self.focus_handle)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    cx.stop_propagation();
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.on_key_down(event, window, cx)
            }))
            .when_some(hint, |this, hint| {
                this.child(
                    div()
                        .id("terminal-exited")
                        .p(px(8.))
                        .text_size(px(12.))
                        .text_color(palette.text_2)
                        .child(hint),
                )
            })
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .id("terminal-error")
                        .p(px(8.))
                        .text_size(px(12.))
                        .text_color(palette.destructive)
                        .child(error),
                )
            })
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .h_full()
                    .min_h_0()
                    .min_w_0()
                    .child(TerminalCanvas { view }),
            )
    }
}

/// El elemento que pinta la rejilla.
struct TerminalCanvas {
    view: Entity<TerminalView>,
}

impl Element for TerminalCanvas {
    type RequestLayoutState = ();
    type PrepaintState = Metrics;

    fn id(&self) -> Option<ElementId> {
        Some("terminal-canvas".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        style.min_size.width = px(1.).into();
        style.min_size.height = px(1.).into();
        style.flex_grow = 1.;
        style.align_self = Some(gpui_kit::AlignSelf::Stretch);
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let metrics = Metrics::new(window, cx);
        let cols = (bounds.size.width / metrics.ch).floor();
        let rows = (bounds.size.height / metrics.line_height).floor();
        // Un lienzo sin sitio todavía (el primer frame, una pestaña oculta) no
        // debe dejar el PTY en dos columnas: se queda el tamaño que tenía.
        if cols >= 8. && rows >= 2. {
            self.view
                .update(cx, |view, cx| view.resize(cols as usize, rows as usize, cx));
        }
        metrics
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        metrics: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.view
            .update(cx, |view, cx| view.paint(bounds, metrics, window, cx));
    }
}

impl IntoElement for TerminalCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

fn cell_width(cell: &crate::grid::Cell, metrics: &Metrics) -> f32 {
    if cell.continuation {
        0.
    } else {
        f32::from(metrics.ch)
    }
}

/// El fondo que se pinta de verdad, con `inverse` ya aplicado.
fn effective_bg(pen: Pen) -> Color {
    if pen.inverse { pen.fg } else { pen.bg }
}

/// El color de primer plano, con `inverse` ya aplicado.
fn effective_fg(pen: Pen) -> Color {
    if pen.inverse { pen.bg } else { pen.fg }
}

fn rect_color(color: Color, background: Hsla) -> Hsla {
    match color {
        Color::Default => background,
        Color::Indexed(index) => {
            let (r, g, b) = indexed_rgb(index);
            gpui_kit::rgb(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)).into()
        }
        Color::Rgb(r, g, b) => {
            gpui_kit::rgb(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)).into()
        }
    }
}

/// El texto de una fila y sus tramos de estilo.
fn row_text(row: &Row, metrics: &Metrics, foreground: Hsla) -> (String, Vec<TextRun>) {
    let mut text = String::with_capacity(row.cells.len());
    let mut runs: Vec<TextRun> = Vec::new();
    let mut current: Option<(Hsla, bool, bool, usize)> = None;

    for cell in &row.cells {
        if cell.continuation {
            continue;
        }
        let color = rect_color(effective_fg(cell.pen), foreground);
        let bold = cell.pen.bold;
        let underline = cell.pen.underline;
        let length = cell.ch.len_utf8();
        text.push(cell.ch);

        match current {
            Some((run_color, run_bold, run_underline, len))
                if run_color == color && run_bold == bold && run_underline == underline =>
            {
                current = Some((run_color, run_bold, run_underline, len + length));
            }
            Some((run_color, run_bold, run_underline, len)) => {
                runs.push(text_run(metrics, run_color, run_bold, run_underline, len));
                current = Some((color, bold, underline, length));
            }
            None => current = Some((color, bold, underline, length)),
        }
    }
    if let Some((color, bold, underline, len)) = current {
        runs.push(text_run(metrics, color, bold, underline, len));
    }
    (text, runs)
}

fn text_run(metrics: &Metrics, color: Hsla, bold: bool, underline: bool, len: usize) -> TextRun {
    let mut font = metrics.font.clone();
    if bold {
        font.weight = FontWeight::BOLD;
    } else {
        font.weight = FontWeight::NORMAL;
    }
    font.style = FontStyle::Normal;
    TextRun {
        len,
        font,
        color,
        background_color: None,
        underline: underline.then(|| gpui_kit::UnderlineStyle {
            thickness: px(1.),
            color: Some(color),
            wavy: false,
        }),
        strikethrough: None,
    }
}

/// Los bytes que hay que escribir en el PTY para un atajo de teclado.
fn key_bytes(keystroke: &gpui_kit::Keystroke, application_cursor: bool) -> Option<Vec<u8>> {
    let modifiers = keystroke.modifiers;
    let key = keystroke.key.as_str();

    // Con Alt se manda el prefijo ESC (meta) delante del carácter.
    let alt_prefix = modifiers.alt && !modifiers.control;

    if modifiers.control && !modifiers.alt {
        // Ctrl+letra: 1..=26; Ctrl+espacio: NUL; Ctrl+[ \ ].
        if let Some(ch) = single_char(keystroke) {
            let byte = match ch {
                ' ' => Some(0u8),
                '[' => Some(0x1b),
                '\\' => Some(0x1c),
                ']' => Some(0x1d),
                '^' => Some(0x1e),
                '_' => Some(0x1f),
                ch if ch.is_ascii_alphabetic() => Some((ch.to_ascii_lowercase() as u8) & 0x1f),
                _ => None,
            };
            if let Some(byte) = byte {
                return Some(vec![byte]);
            }
        }
    }

    let sequence: Option<Vec<u8>> = match key {
        "enter" => Some(b"\r".to_vec()),
        "tab" => Some(b"\t".to_vec()),
        "backspace" => Some(vec![0x7f]),
        "escape" => Some(vec![0x1b]),
        "space" => Some(b" ".to_vec()),
        "delete" => Some(b"\x1b[3~".to_vec()),
        "insert" => Some(b"\x1b[2~".to_vec()),
        "home" => Some(b"\x1b[H".to_vec()),
        "end" => Some(b"\x1b[F".to_vec()),
        "pageup" => Some(b"\x1b[5~".to_vec()),
        "pagedown" => Some(b"\x1b[6~".to_vec()),
        "up" => Some(if application_cursor {
            b"\x1bOA".to_vec()
        } else {
            b"\x1b[A".to_vec()
        }),
        "down" => Some(if application_cursor {
            b"\x1bOB".to_vec()
        } else {
            b"\x1b[B".to_vec()
        }),
        "right" => Some(if application_cursor {
            b"\x1bOC".to_vec()
        } else {
            b"\x1b[C".to_vec()
        }),
        "left" => Some(if application_cursor {
            b"\x1bOD".to_vec()
        } else {
            b"\x1b[D".to_vec()
        }),
        "f1" => Some(b"\x1bOP".to_vec()),
        "f2" => Some(b"\x1bOQ".to_vec()),
        "f3" => Some(b"\x1bOR".to_vec()),
        "f4" => Some(b"\x1bOS".to_vec()),
        "f5" => Some(b"\x1b[15~".to_vec()),
        "f6" => Some(b"\x1b[17~".to_vec()),
        "f7" => Some(b"\x1b[18~".to_vec()),
        "f8" => Some(b"\x1b[19~".to_vec()),
        "f9" => Some(b"\x1b[20~".to_vec()),
        "f10" => Some(b"\x1b[21~".to_vec()),
        "f11" => Some(b"\x1b[23~".to_vec()),
        "f12" => Some(b"\x1b[24~".to_vec()),
        _ => None,
    };

    let bytes = match sequence {
        Some(sequence) => sequence,
        None => {
            let ch = single_char(keystroke)?;
            let mut bytes = Vec::new();
            if alt_prefix {
                bytes.push(0x1b);
            }
            let mut buffer = [0u8; 4];
            bytes.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
            bytes
        }
    };
    Some(bytes)
}

/// El carácter que produce la tecla, si produce uno.
fn single_char(keystroke: &gpui_kit::Keystroke) -> Option<char> {
    if let Some(text) = keystroke.key_char.as_ref()
        && let Some(ch) = text.chars().next()
    {
        return Some(ch);
    }
    let mut chars = keystroke.key.chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None) if !ch.is_control() => Some(ch),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Keystroke, Modifiers};

    fn keystroke(key: &str) -> Keystroke {
        Keystroke {
            modifiers: Modifiers::default(),
            key: key.to_string(),
            key_char: None,
        }
    }

    #[test]
    fn teclas_especiales() {
        assert_eq!(key_bytes(&keystroke("enter"), false), Some(b"\r".to_vec()));
        assert_eq!(key_bytes(&keystroke("up"), false), Some(b"\x1b[A".to_vec()));
        assert_eq!(key_bytes(&keystroke("up"), true), Some(b"\x1bOA".to_vec()));
        assert_eq!(
            key_bytes(&keystroke("f5"), false),
            Some(b"\x1b[15~".to_vec())
        );
    }

    #[test]
    fn control_y_alt() {
        let mut event = keystroke("c");
        event.modifiers.control = true;
        assert_eq!(key_bytes(&event, false), Some(vec![0x03]));

        let mut event = keystroke("a");
        event.modifiers.alt = true;
        assert_eq!(key_bytes(&event, false), Some(vec![0x1b, b'a']));
    }

    #[test]
    fn texto_normal() {
        assert_eq!(key_bytes(&keystroke("a"), false), Some(b"a".to_vec()));
        assert_eq!(key_bytes(&keystroke("space"), false), Some(b" ".to_vec()));
        assert_eq!(key_bytes(&keystroke("shift"), false), None);
    }
}
