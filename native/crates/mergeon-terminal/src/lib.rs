//! Pestaña de terminal de un repositorio: PTY real y rejilla VT.
//!
//! Módulos:
//!
//! - [`grid`]: celdas, colores ANSI y el estado que modifica el parser VT.
//! - [`session`]: el proceso (PTY) y el hilo que lee su salida.
//! - [`view`]: la vista de GPUI (pinta la rejilla y traduce el teclado).

mod grid;
mod session;
mod view;

pub use grid::{Cell, Color, Grid, Pen, Row, indexed_rgb};
pub use session::Session;
pub use view::TerminalView;
