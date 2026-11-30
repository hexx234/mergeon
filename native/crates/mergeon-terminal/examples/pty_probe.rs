//! Sonda del terminal: abre cada intérprete en un PTY y contesta a sus
//! consultas como hace la vista, para ver si llega el prompt.
//!
//! `cargo xwin build --release --target x86_64-pc-windows-msvc \
//!   -p mergeon-terminal --example pty_probe`

use std::time::{Duration, Instant};

use mergeon_store::TerminalShell;
use mergeon_terminal::Grid;

fn probe(shell: TerminalShell) {
    let started = Instant::now();
    let mut session = match mergeon_terminal::Session::spawn(None, shell, 80, 24) {
        Ok(session) => session,
        Err(error) => {
            println!("{:?}: no se pudo abrir: {error:#}", shell);
            return;
        }
    };
    let mut grid = Grid::new(80, 24);
    let mut parser = vte::Parser::new();
    let mut bytes = 0usize;
    let mut queries = 0usize;
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        match session.output.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => {
                bytes += chunk.len();
                parser.advance(&mut grid, &chunk);
                let responses = std::mem::take(&mut grid.responses);
                if !responses.is_empty() {
                    queries += 1;
                    session.write(&responses);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
        let text: String = grid
            .lines
            .iter()
            .map(|row| row.text())
            .collect::<Vec<_>>()
            .join("\n");
        if text.trim().len() > 4 {
            break;
        }
    }
    let text: String = grid
        .lines
        .iter()
        .map(|row| row.text())
        .collect::<Vec<_>>()
        .join("\n");
    println!(
        "{:?}: {} bytes, {} consultas contestadas, {} ms, salió={}",
        shell,
        bytes,
        queries,
        started.elapsed().as_millis(),
        session.has_exited()
    );
    println!("   pantalla: {:?}", text.trim_end());
}

fn main() {
    for shell in TerminalShell::ALL {
        probe(shell);
    }
}
