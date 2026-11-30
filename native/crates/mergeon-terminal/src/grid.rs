//! Rejilla de la terminal: celdas, paleta ANSI y el estado que el parser VT
//! modifica.
//!
//! El parser es de [`vte`] (el mismo que usa Alacritty): aquí se aplica lo que
//! necesita una terminal de trabajo —movimiento de cursor, borrados, regiones
//! de scroll, SGR de 16 / 256 / RGB, pantalla alternativa y cursor— sobre una
//! rejilla de celdas con `scrollback`.

use std::collections::VecDeque;

use unicode_width::UnicodeWidthChar;

/// Líneas que se conservan por encima de la pantalla.
pub const SCROLLBACK_LIMIT: usize = 4000;

/// Color de una celda.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Color {
    /// El del tema (`foreground` / `background`).
    #[default]
    Default,
    /// Índice del 0 al 255 (`38;5;n`): 16 ANSI, cubo 6×6×6 y grises.
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// Atributos con los que se escriben las celdas nuevas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pen {
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
}

impl Default for Pen {
    fn default() -> Self {
        Self {
            fg: Color::Default,
            bg: Color::Default,
            bold: false,
            dim: false,
            italic: false,
            underline: false,
            inverse: false,
        }
    }
}

impl Pen {
    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Una celda de la rejilla.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub pen: Pen,
    /// Segunda mitad de un carácter ancho (CJK): ocupa sitio, no se pinta.
    pub continuation: bool,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            pen: Pen::default(),
            continuation: false,
        }
    }
}

impl Cell {
    fn blank(pen: Pen) -> Self {
        Self {
            ch: ' ',
            pen,
            continuation: false,
        }
    }
}

/// Una línea de la rejilla.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub cells: Vec<Cell>,
}

impl Row {
    fn new(cols: usize) -> Self {
        Self {
            cells: vec![Cell::default(); cols],
        }
    }

    fn blank(cols: usize, pen: Pen) -> Self {
        Self {
            cells: vec![Cell::blank(pen); cols],
        }
    }

    fn resize(&mut self, cols: usize, pen: Pen) {
        self.cells.resize(cols, Cell::blank(pen));
    }

    fn clear(&mut self, pen: Pen) {
        self.cells.fill(Cell::blank(pen));
    }

    /// La línea sin relleno a la derecha (para copiar / depurar).
    pub fn text(&self) -> String {
        let mut text = String::with_capacity(self.cells.len());
        for cell in &self.cells {
            if !cell.continuation {
                text.push(cell.ch);
            }
        }
        text.trim_end().to_string()
    }
}

/// El estado de la pantalla y su historial.
pub struct Grid {
    pub cols: usize,
    pub rows: usize,
    pub lines: Vec<Row>,
    pub scrollback: VecDeque<Row>,
    pub cursor_row: usize,
    pub cursor_col: usize,
    pub cursor_visible: bool,
    pub pen: Pen,
    /// Región de scroll, inclusive por ambos lados.
    pub scroll_top: usize,
    pub scroll_bottom: usize,
    /// `DECCKM`: las flechas se mandan como `\eO A` en vez de `\e[ A`.
    pub application_cursor: bool,
    /// `?2004`: el shell acepta pegado entre marcas.
    pub bracketed_paste: bool,
    /// Lo que hay que escribir de vuelta al shell (`CPR`, `DA`): el terminal
    /// contesta a las consultas, como un emulador de verdad. Sin la respuesta
    /// al `ESC[6n` (posición del cursor) ConPTY se queda esperando y el shell
    /// no llega a pintar su prompt.
    pub responses: Vec<u8>,
    saved_cursor: (usize, usize),
    alt_screen: bool,
    main_lines: Vec<Row>,
    main_cursor: (usize, usize),
    main_saved_cursor: (usize, usize),
}

impl Grid {
    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        Self {
            cols,
            rows,
            lines: (0..rows).map(|_| Row::new(cols)).collect(),
            scrollback: VecDeque::new(),
            cursor_row: 0,
            cursor_col: 0,
            cursor_visible: true,
            pen: Pen::default(),
            scroll_top: 0,
            scroll_bottom: rows - 1,
            application_cursor: false,
            bracketed_paste: false,
            responses: Vec::new(),
            saved_cursor: (0, 0),
            alt_screen: false,
            main_lines: Vec::new(),
            main_cursor: (0, 0),
            main_saved_cursor: (0, 0),
        }
    }

    pub fn resize(&mut self, cols: usize, rows: usize, pen: Pen) {
        let cols = cols.max(1);
        let rows = rows.max(1);
        if cols == self.cols && rows == self.rows {
            return;
        }
        for line in &mut self.lines {
            line.resize(cols, pen);
        }
        // Al crecer se añaden líneas abajo; al encoger, las que no caben pasan
        // al historial (como hace un terminal normal).
        if rows > self.lines.len() {
            while self.lines.len() < rows {
                self.lines.push(Row::new(cols));
            }
        } else {
            while self.lines.len() > rows {
                if let Some(line) = self.lines.pop() {
                    self.push_scrollback(line);
                }
            }
        }
        self.cols = cols;
        self.rows = rows;
        self.scroll_top = 0;
        self.scroll_bottom = rows - 1;
        self.cursor_row = self.cursor_row.min(rows - 1);
        self.cursor_col = self.cursor_col.min(cols - 1);
    }

    /// Total de líneas que se pueden ver: historial + pantalla.
    pub fn total_lines(&self) -> usize {
        self.scrollback.len() + self.lines.len()
    }

    /// La línea `index` contando desde el principio del historial.
    pub fn line(&self, index: usize) -> Option<&Row> {
        let history = self.scrollback.len();
        if index < history {
            self.scrollback.get(index)
        } else {
            self.lines.get(index - history)
        }
    }

    fn push_scrollback(&mut self, line: Row) {
        self.scrollback.push_back(line);
        while self.scrollback.len() > SCROLLBACK_LIMIT {
            self.scrollback.pop_front();
        }
    }

    // ---- operaciones del parser ----

    pub fn put_char(&mut self, ch: char) {
        let width = ch.width().unwrap_or(0);
        if width == 0 {
            // Carácter de ancho 0 (marca, combinante): se ignora en la rejilla.
            return;
        }
        if self.cursor_col + width > self.cols {
            // Auto-wrap: al llegar al borde la línea siguiente empieza abajo.
            self.cursor_col = 0;
            self.line_feed();
        }
        let row = self.cursor_row;
        let col = self.cursor_col;
        if let Some(line) = self.lines.get_mut(row) {
            if let Some(cell) = line.cells.get_mut(col) {
                *cell = Cell {
                    ch,
                    pen: self.pen,
                    continuation: false,
                };
            }
            if width == 2
                && let Some(cell) = line.cells.get_mut(col + 1)
            {
                *cell = Cell {
                    ch: ' ',
                    pen: self.pen,
                    continuation: true,
                };
            }
        }
        self.cursor_col = (col + width).min(self.cols.max(1));
        if self.cursor_col >= self.cols {
            self.cursor_col = self.cols - 1;
        }
    }

    pub fn line_feed(&mut self) {
        if self.cursor_row == self.scroll_bottom {
            self.scroll_up_region(1);
        } else if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        }
    }

    pub fn reverse_index(&mut self) {
        if self.cursor_row == self.scroll_top {
            self.scroll_down_region(1);
        } else if self.cursor_row > 0 {
            self.cursor_row -= 1;
        }
    }

    pub fn carriage_return(&mut self) {
        self.cursor_col = 0;
    }

    pub fn backspace(&mut self) {
        self.cursor_col = self.cursor_col.saturating_sub(1);
    }

    pub fn tab(&mut self, count: usize) {
        let next = ((self.cursor_col / 8) + count.max(1)) * 8;
        self.cursor_col = next.min(self.cols - 1);
    }

    pub fn move_cursor(&mut self, rows: isize, cols: isize) {
        let row = (self.cursor_row as isize + rows).clamp(0, self.rows as isize - 1) as usize;
        let col = (self.cursor_col as isize + cols).clamp(0, self.cols as isize - 1) as usize;
        self.cursor_row = row;
        self.cursor_col = col;
    }

    pub fn set_cursor(&mut self, row: usize, col: usize) {
        self.cursor_row = row.min(self.rows - 1);
        self.cursor_col = col.min(self.cols - 1);
    }

    pub fn save_cursor(&mut self) {
        self.saved_cursor = (self.cursor_row, self.cursor_col);
    }

    pub fn restore_cursor(&mut self) {
        self.set_cursor(self.saved_cursor.0, self.saved_cursor.1);
    }

    /// Sube `count` líneas dentro de la región de scroll.
    pub fn scroll_up_region(&mut self, count: usize) {
        let count = count.clamp(1, self.rows);
        for _ in 0..count {
            let line = self.lines.remove(self.scroll_top);
            if self.scroll_top == 0 && self.scroll_bottom == self.rows - 1 && !self.alt_screen {
                self.push_scrollback(line);
            }
            self.lines.insert(self.scroll_bottom, Row::new(self.cols));
        }
    }

    /// Baja `count` líneas dentro de la región de scroll (entra vacío arriba).
    pub fn scroll_down_region(&mut self, count: usize) {
        let count = count.clamp(1, self.rows);
        for _ in 0..count {
            self.lines.remove(self.scroll_bottom);
            self.lines
                .insert(self.scroll_top, Row::blank(self.cols, self.pen));
        }
    }

    pub fn insert_lines(&mut self, count: usize) {
        if self.cursor_row < self.scroll_top || self.cursor_row > self.scroll_bottom {
            return;
        }
        let count = count.max(1).min(self.scroll_bottom - self.cursor_row + 1);
        for _ in 0..count {
            self.lines.remove(self.scroll_bottom);
            self.lines
                .insert(self.cursor_row, Row::blank(self.cols, self.pen));
        }
    }

    pub fn delete_lines(&mut self, count: usize) {
        if self.cursor_row < self.scroll_top || self.cursor_row > self.scroll_bottom {
            return;
        }
        let count = count.max(1).min(self.scroll_bottom - self.cursor_row + 1);
        for _ in 0..count {
            self.lines.remove(self.cursor_row);
            self.lines
                .insert(self.scroll_bottom, Row::blank(self.cols, self.pen));
        }
    }

    pub fn insert_chars(&mut self, count: usize) {
        let count = count.max(1);
        let pen = self.pen;
        let (row, col) = (self.cursor_row, self.cursor_col);
        if let Some(line) = self.lines.get_mut(row) {
            for _ in 0..count.min(self.cols - col) {
                line.cells.insert(col, Cell::blank(pen));
                line.cells.truncate(self.cols);
            }
        }
    }

    pub fn delete_chars(&mut self, count: usize) {
        let count = count.max(1);
        let pen = self.pen;
        let (row, col) = (self.cursor_row, self.cursor_col);
        if let Some(line) = self.lines.get_mut(row) {
            for _ in 0..count.min(self.cols - col) {
                line.cells.remove(col);
                line.cells.push(Cell::blank(pen));
            }
        }
    }

    pub fn erase_chars(&mut self, count: usize) {
        let pen = self.pen;
        let (row, col) = (self.cursor_row, self.cursor_col);
        if let Some(line) = self.lines.get_mut(row) {
            let end = (col + count.max(1)).min(self.cols);
            for cell in &mut line.cells[col..end] {
                *cell = Cell::blank(pen);
            }
        }
    }

    /// `ED`: `0` del cursor al final, `1` del principio al cursor, `2`/`3` todo.
    pub fn erase_display(&mut self, mode: u16) {
        let pen = self.pen;
        match mode {
            0 => {
                self.erase_line(0);
                for row in self.cursor_row + 1..self.rows {
                    self.lines[row].clear(pen);
                }
            }
            1 => {
                self.erase_line(1);
                for row in 0..self.cursor_row {
                    self.lines[row].clear(pen);
                }
            }
            _ => {
                for row in 0..self.rows {
                    self.lines[row].clear(pen);
                }
            }
        }
    }

    /// `EL`: `0` del cursor al final, `1` del principio al cursor, `2` toda.
    pub fn erase_line(&mut self, mode: u16) {
        let pen = self.pen;
        let (row, col) = (self.cursor_row, self.cursor_col);
        let Some(line) = self.lines.get_mut(row) else {
            return;
        };
        match mode {
            0 => {
                for cell in &mut line.cells[col..] {
                    *cell = Cell::blank(pen);
                }
            }
            1 => {
                let end = col.min(line.cells.len().saturating_sub(1));
                for cell in &mut line.cells[..=end] {
                    *cell = Cell::blank(pen);
                }
            }
            _ => line.clear(pen),
        }
    }

    fn set_alt_screen(&mut self, enabled: bool) {
        if enabled == self.alt_screen {
            return;
        }
        self.alt_screen = enabled;
        if enabled {
            self.main_lines = std::mem::take(&mut self.lines);
            self.main_cursor = (self.cursor_row, self.cursor_col);
            self.main_saved_cursor = self.saved_cursor;
            let pen = self.pen;
            self.lines = (0..self.rows).map(|_| Row::blank(self.cols, pen)).collect();
            self.cursor_row = 0;
            self.cursor_col = 0;
            self.saved_cursor = (0, 0);
            self.scroll_top = 0;
            self.scroll_bottom = self.rows - 1;
        } else {
            self.lines = std::mem::take(&mut self.main_lines);
            self.cursor_row = self.main_cursor.0.min(self.rows - 1);
            self.cursor_col = self.main_cursor.1.min(self.cols - 1);
            self.saved_cursor = self.main_saved_cursor;
            self.scroll_top = 0;
            self.scroll_bottom = self.rows - 1;
        }
    }

    fn set_scroll_region(&mut self, top: usize, bottom: usize) {
        let top = top.min(self.rows - 1);
        let bottom = bottom.min(self.rows - 1);
        if top < bottom {
            self.scroll_top = top;
            self.scroll_bottom = bottom;
            self.set_cursor(top, 0);
        }
    }

    /// SGR (`ESC[...m`).
    fn sgr(&mut self, params: &[u16]) {
        if params.is_empty() {
            self.pen.reset();
            return;
        }
        let mut index = 0;
        while index < params.len() {
            let param = params[index];
            match param {
                0 => self.pen.reset(),
                1 => self.pen.bold = true,
                2 => self.pen.dim = true,
                3 => self.pen.italic = true,
                4 => self.pen.underline = true,
                7 => self.pen.inverse = true,
                21 | 22 => {
                    self.pen.bold = false;
                    self.pen.dim = false;
                }
                23 => self.pen.italic = false,
                24 => self.pen.underline = false,
                27 => self.pen.inverse = false,
                30..=37 => self.pen.fg = Color::Indexed((param - 30) as u8),
                39 => self.pen.fg = Color::Default,
                40..=47 => self.pen.bg = Color::Indexed((param - 40) as u8),
                49 => self.pen.bg = Color::Default,
                90..=97 => self.pen.fg = Color::Indexed((param - 90 + 8) as u8),
                100..=107 => self.pen.bg = Color::Indexed((param - 100 + 8) as u8),
                38 | 48 => {
                    let color = match params.get(index + 1) {
                        Some(5) => {
                            let value = params.get(index + 2).copied().unwrap_or(0) as u8;
                            index += 2;
                            Color::Indexed(value)
                        }
                        Some(2) => {
                            let r = params.get(index + 2).copied().unwrap_or(0) as u8;
                            let g = params.get(index + 3).copied().unwrap_or(0) as u8;
                            let b = params.get(index + 4).copied().unwrap_or(0) as u8;
                            index += 4;
                            Color::Rgb(r, g, b)
                        }
                        _ => Color::Default,
                    };
                    if param == 38 {
                        self.pen.fg = color;
                    } else {
                        self.pen.bg = color;
                    }
                }
                _ => {}
            }
            index += 1;
        }
    }
}

/// Colores ANSI (0–255) en RGB: los 16 primeros son los del esquema, el resto
/// sigue la fórmula de xterm.
pub fn indexed_rgb(index: u8) -> (u8, u8, u8) {
    const ANSI: [(u8, u8, u8); 16] = [
        (0x1f, 0x1f, 0x1f),
        (0xe0, 0x5c, 0x5c),
        (0x6c, 0xc6, 0x6c),
        (0xe5, 0xc0, 0x7b),
        (0x62, 0x9c, 0xe8),
        (0xc0, 0x7c, 0xe0),
        (0x5f, 0xc6, 0xc6),
        (0xd0, 0xd0, 0xd0),
        (0x7a, 0x7a, 0x7a),
        (0xff, 0x7a, 0x7a),
        (0x9a, 0xe0, 0x9a),
        (0xff, 0xd6, 0x8a),
        (0x8a, 0xbd, 0xff),
        (0xdd, 0xa0, 0xff),
        (0x8a, 0xe8, 0xe8),
        (0xff, 0xff, 0xff),
    ];
    if index < 16 {
        return ANSI[index as usize];
    }
    if index >= 232 {
        let level = 8 + (index - 232) * 10;
        return (level, level, level);
    }
    let index = index - 16;
    let steps = [0u8, 95, 135, 175, 215, 255];
    let r = steps[(index / 36) as usize % 6];
    let g = steps[(index / 6) as usize % 6];
    let b = steps[index as usize % 6];
    (r, g, b)
}

impl vte::Perform for Grid {
    fn print(&mut self, ch: char) {
        self.put_char(ch);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\n' | 0x0b | 0x0c => {
                // `\v` y `\f` se comportan como salto de línea.
                self.line_feed();
            }
            b'\r' => self.carriage_return(),
            0x08 => self.backspace(),
            b'\t' => self.tab(1),
            _ => {}
        }
    }

    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        _intermediates: &[u8],
        ignore: bool,
        action: char,
    ) {
        if ignore {
            return;
        }
        let flat: Vec<u16> = params
            .iter()
            .flat_map(|param| param.iter().copied())
            .collect();
        let first = flat.first().copied().unwrap_or(0);
        let count = first.max(1) as usize;
        match action {
            'A' => self.move_cursor(-(count as isize), 0),
            'B' | 'e' => self.move_cursor(count as isize, 0),
            'C' | 'a' => self.move_cursor(0, count as isize),
            'D' => self.move_cursor(0, -(count as isize)),
            'E' => {
                self.move_cursor(count as isize, 0);
                self.carriage_return();
            }
            'F' => {
                self.move_cursor(-(count as isize), 0);
                self.carriage_return();
            }
            'G' | '`' => self.set_cursor(self.cursor_row, count - 1),
            'd' => self.set_cursor(count - 1, self.cursor_col),
            'H' | 'f' => {
                let row = flat.first().copied().unwrap_or(1).max(1) as usize - 1;
                let col = flat.get(1).copied().unwrap_or(1).max(1) as usize - 1;
                self.set_cursor(row, col);
            }
            'J' => self.erase_display(first),
            'K' => self.erase_line(first),
            'L' => self.insert_lines(count),
            'M' => self.delete_lines(count),
            'P' => self.delete_chars(count),
            'X' => self.erase_chars(count),
            '@' => self.insert_chars(count),
            'S' => self.scroll_up_region(count),
            'T' => self.scroll_down_region(count),
            'm' => self.sgr(&flat),
            'r' => {
                let top = flat.first().copied().unwrap_or(1).max(1) as usize - 1;
                let bottom = flat.get(1).copied().unwrap_or(self.rows as u16).max(1) as usize - 1;
                self.set_scroll_region(top, bottom);
            }
            's' => self.save_cursor(),
            'u' => self.restore_cursor(),
            // Consultas: se contesta, que si no el shell (y ConPTY) esperan
            // para siempre.
            'n' => match first {
                // `ESC[5n`: "estoy bien".
                5 => self.responses.extend_from_slice(b"\x1b[0n"),
                // `ESC[6n`: posición del cursor (`CPR`).
                6 => self.responses.extend_from_slice(
                    format!("\x1b[{};{}R", self.cursor_row + 1, self.cursor_col + 1).as_bytes(),
                ),
                _ => {}
            },
            // `ESC[c` / `ESC[0c`: qué terminal soy (`DA`).
            'c' => self.responses.extend_from_slice(b"\x1b[?1;2c"),
            'h' | 'l' => {
                // Modos privados (`ESC[?...h` / `ESC[?...l`).
                let enabled = action == 'h';
                for param in &flat {
                    match param {
                        25 => self.cursor_visible = enabled,
                        1049 | 47 | 1047 => self.set_alt_screen(enabled),
                        1 => self.application_cursor = enabled,
                        2004 => self.bracketed_paste = enabled,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, _intermediates: &[u8], _ignore: bool, byte: u8) {
        match byte {
            b'7' => self.save_cursor(),
            b'8' => self.restore_cursor(),
            b'M' => self.reverse_index(),
            b'D' => self.line_feed(),
            b'E' => {
                self.line_feed();
                self.carriage_return();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(grid: &mut Grid, bytes: &[u8]) {
        let mut parser = vte::Parser::new();
        parser.advance(grid, bytes);
    }

    fn text(grid: &Grid) -> Vec<String> {
        grid.lines.iter().map(Row::text).collect()
    }

    #[test]
    fn escribe_y_salta_de_linea() {
        let mut grid = Grid::new(10, 3);
        feed(&mut grid, b"hola\r\nmundo");
        assert_eq!(text(&grid), vec!["hola", "mundo", ""]);
        assert_eq!((grid.cursor_row, grid.cursor_col), (1, 5));
    }

    #[test]
    fn contesta_a_las_consultas_del_shell() {
        let mut grid = Grid::new(20, 5);
        feed(&mut grid, b"abc\x1b[6n");
        assert_eq!(
            grid.responses, b"\x1b[1;4R",
            "CPR con la posición del cursor"
        );

        grid.responses.clear();
        feed(&mut grid, b"\x1b[5n\x1b[c");
        assert_eq!(grid.responses, b"\x1b[0n\x1b[?1;2c");
    }

    #[test]
    fn aplica_colores_sgr() {
        let mut grid = Grid::new(10, 2);
        feed(&mut grid, b"\x1b[1;31mrojo\x1b[0mnormal");
        assert_eq!(grid.lines[0].cells[0].pen.fg, Color::Indexed(1));
        assert!(grid.lines[0].cells[0].pen.bold);
        assert_eq!(grid.lines[0].cells[4].pen.fg, Color::Default);
        assert!(!grid.lines[0].cells[4].pen.bold);
    }

    #[test]
    fn colores_de_256_y_rgb() {
        let mut grid = Grid::new(10, 2);
        feed(&mut grid, b"\x1b[38;5;208ma\x1b[48;2;10;20;30mb");
        assert_eq!(grid.lines[0].cells[0].pen.fg, Color::Indexed(208));
        assert_eq!(grid.lines[0].cells[1].pen.bg, Color::Rgb(10, 20, 30));
    }

    #[test]
    fn borra_pantalla_y_linea() {
        let mut grid = Grid::new(10, 3);
        feed(&mut grid, b"uno\r\ndos\r\ntres");
        feed(&mut grid, b"\x1b[2J\x1b[H");
        assert_eq!(text(&grid), vec!["", "", ""]);
        feed(&mut grid, b"abc\x1b[1;2H\x1b[K");
        assert_eq!(text(&grid)[0], "a");
    }

    #[test]
    fn mueve_el_cursor() {
        let mut grid = Grid::new(10, 3);
        feed(&mut grid, b"\x1b[2;3Hx");
        assert_eq!(text(&grid)[1], "  x");
        feed(&mut grid, b"\x1b[1A\x1b[2Dy");
        assert_eq!(text(&grid)[0], " y");
    }

    #[test]
    fn el_scroll_guarda_historial() {
        let mut grid = Grid::new(10, 2);
        for line in 0..5 {
            feed(&mut grid, format!("l{line}\r\n").as_bytes());
        }
        assert_eq!(grid.scrollback.len(), 4);
        assert_eq!(grid.line(0).map(Row::text).as_deref(), Some("l0"));
        assert_eq!(text(&grid), vec!["l4", ""]);
    }

    #[test]
    fn caracteres_anchos_ocupan_dos_celdas() {
        let mut grid = Grid::new(10, 2);
        feed(&mut grid, "中a".as_bytes());
        assert_eq!(grid.lines[0].cells[0].ch, '中');
        assert!(grid.lines[0].cells[1].continuation);
        assert_eq!(grid.lines[0].cells[2].ch, 'a');
        assert_eq!(grid.cursor_col, 3);
    }

    #[test]
    fn pantalla_alternativa_guarda_la_principal() {
        let mut grid = Grid::new(10, 2);
        feed(&mut grid, b"principal");
        feed(&mut grid, b"\x1b[?1049h");
        feed(&mut grid, b"alterna");
        assert_eq!(text(&grid)[0], "alterna");
        feed(&mut grid, b"\x1b[?1049l");
        assert_eq!(text(&grid)[0], "principal");
    }

    #[test]
    fn region_de_scroll_no_escribe_historial() {
        let mut grid = Grid::new(10, 4);
        feed(&mut grid, b"a\r\nb\r\nc\r\nd");
        feed(&mut grid, b"\x1b[2;4r\x1b[4;1H\n");
        assert!(grid.scrollback.is_empty());
        assert_eq!(text(&grid), vec!["a", "c", "d", ""]);
    }

    #[test]
    fn paleta_xterm() {
        assert_eq!(indexed_rgb(1), (0xe0, 0x5c, 0x5c));
        assert_eq!(indexed_rgb(196), (255, 0, 0));
        assert_eq!(indexed_rgb(232), (8, 8, 8));
        assert_eq!(indexed_rgb(255), (238, 238, 238));
    }
}
