//! El proceso del terminal: un PTY (ConPTY en Windows, `openpty` en Unix) y su
//! hilo lector.
//!
//! El hilo lector manda los bytes crudos por un canal; quien pinta la rejilla
//! los recoge y los pasa al parser (`vte`). El PTY se cierra cuando se suelta
//! la sesión (al cerrar la pestaña del terminal).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};

use anyhow::{Context as _, Result};
use mergeon_store::TerminalShell;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// Una sesión de terminal viva.
pub struct Session {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    writer: Box<dyn Write + Send>,
    /// Bytes que va escribiendo el proceso (o el shell), en orden.
    pub output: Receiver<Vec<u8>>,
    pub cols: u16,
    pub rows: u16,
    exited: bool,
}

/// El comando del intérprete elegido.
///
/// Con `System` se usa el del sistema (`%COMSPEC%` / `$SHELL`); PowerShell y Git
/// Bash se buscan en sus rutas habituales para que funcionen sin tocar el
/// `PATH` de una app con ventana.
fn shell_command(shell: TerminalShell) -> CommandBuilder {
    match shell {
        // `%ComSpec%` (normalmente `cmd.exe`) tal cual; si no está, `cmd.exe`.
        #[cfg(windows)]
        TerminalShell::System => CommandBuilder::new(
            std::env::var_os("ComSpec")
                .map(|program| program.to_string_lossy().into_owned())
                .unwrap_or_else(|| "cmd.exe".to_string()),
        ),
        #[cfg(not(windows))]
        TerminalShell::System => CommandBuilder::new_default_prog(),
        TerminalShell::PowerShell => {
            let program = if cfg!(windows) {
                windows_binary(
                    &["powershell.exe"],
                    &[r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"],
                )
                .unwrap_or_else(|| "powershell.exe".to_string())
            } else {
                "pwsh".to_string()
            };
            let mut command = CommandBuilder::new(program);
            command.arg("-NoLogo");
            command
        }
        TerminalShell::GitBash => {
            #[cfg(windows)]
            let program = windows_binary(
                &["bash.exe"],
                &[
                    r"C:\Program Files\Git\bin\bash.exe",
                    r"C:\Program Files (x86)\Git\bin\bash.exe",
                    r"C:\Program Files\Git\usr\bin\bash.exe",
                ],
            )
            .unwrap_or_else(|| "bash.exe".to_string());
            #[cfg(not(windows))]
            let program = "/bin/bash".to_string();
            let mut command = CommandBuilder::new(program);
            command.args(["--login", "-i"]);
            command
        }
    }
}

/// Busca un ejecutable en el `PATH` y, si no está, en las rutas dadas.
fn windows_binary(names: &[&str], fallbacks: &[&str]) -> Option<String> {
    for name in names {
        if which(name) {
            return Some((*name).to_string());
        }
    }
    for fallback in fallbacks {
        if Path::new(fallback).is_file() {
            return Some((*fallback).to_string());
        }
    }
    None
}

/// Si `program` se puede lanzar desde el `PATH`.
fn which(program: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path)
        .any(|dir| dir.join(program).is_file() || dir.join(format!("{program}.exe")).is_file())
}

/// Devuelve la carpeta del ejecutable Git configurado. Acepta rutas Windows
/// (`C:\Git\cmd\git.exe`) incluso al inspeccionarlas en otra plataforma.
pub fn git_executable_directory(path: &str) -> Option<PathBuf> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    let native = Path::new(path);
    if let Some(parent) = native
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        return Some(parent.to_path_buf());
    }
    // Una ruta estilo Windows puede llegar desde settings aunque el proceso
    // actual corra en otra plataforma (galería/tests); no la partimos por `/`.
    let normalized = path.replace('\\', "/");
    let (prefix, _) = normalized.rsplit_once('/')?;
    Some(PathBuf::from(
        prefix.replace('/', std::path::MAIN_SEPARATOR_STR),
    ))
}

impl Session {
    /// Arranca el intérprete elegido en Settings → General con `cwd` como
    /// directorio de trabajo.
    pub fn spawn(cwd: Option<&Path>, shell: TerminalShell, cols: u16, rows: u16) -> Result<Self> {
        Self::spawn_with_git_path(cwd, shell, None, cols, rows)
    }

    /// Arranca el shell y, si la app usa Git personalizado, antepone al `PATH`
    /// el directorio que contiene ese ejecutable (por ejemplo `git.exe`).
    pub fn spawn_with_git_path(
        cwd: Option<&Path>,
        shell: TerminalShell,
        git_path: Option<&str>,
        cols: u16,
        rows: u16,
    ) -> Result<Self> {
        let cols = cols.max(1);
        let rows = rows.max(1);
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("no se pudo abrir el PTY")?;

        let mut command = shell_command(shell);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env("CLICOLOR", "1");
        if let Some(path) = git_path.filter(|path| !path.trim().is_empty())
            && let Some(directory) = git_executable_directory(path)
        {
            let existing = std::env::var_os("PATH").unwrap_or_default();
            let mut paths = vec![directory];
            paths.extend(std::env::split_paths(&existing));
            if let Ok(path) = std::env::join_paths(paths) {
                command.env("PATH", path);
            }
        }
        if let Some(cwd) = cwd.filter(|cwd| cwd.is_dir()) {
            command.cwd(cwd);
        }
        let child = pair
            .slave
            .spawn_command(command)
            .context("no se pudo arrancar el shell")?;
        // El extremo esclavo no se usa en el padre: sin soltarlo, el shell no
        // vería nunca el fin de la entrada.
        drop(pair.slave);

        let writer = pair
            .master
            .take_writer()
            .context("no se pudo escribir en el PTY")?;
        let mut reader = pair
            .master
            .try_clone_reader()
            .context("no se pudo leer del PTY")?;

        let (sender, output) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("mergeon-terminal".to_string())
            .spawn(move || read_output(&mut *reader, sender))
            .context("no se pudo crear el hilo del terminal")?;

        Ok(Self {
            master: pair.master,
            child,
            writer,
            output,
            cols,
            rows,
            exited: false,
        })
    }

    pub fn write(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let _ = self.writer.write_all(bytes);
        let _ = self.writer.flush();
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let cols = cols.max(1);
        let rows = rows.max(1);
        if (cols, rows) == (self.cols, self.rows) {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
    }

    /// Si el shell ya terminó (y por tanto el canal no va a traer más).
    pub fn has_exited(&mut self) -> bool {
        if self.exited {
            return true;
        }
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            self.exited = true;
        }
        self.exited
    }
}

fn read_output(reader: &mut dyn Read, sender: Sender<Vec<u8>>) {
    let mut buffer = [0u8; 8192];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                if sender.send(buffer[..read].to_vec()).is_err() {
                    break;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn encuentra_la_carpeta_del_git_personalizado_en_rutas_unix_y_windows() {
        assert_eq!(
            git_executable_directory("/opt/custom/bin/git"),
            Some(PathBuf::from("/opt/custom/bin")),
        );
        let windows_dir = git_executable_directory(r"C:\Program Files\Git\cmd\git.exe")
            .expect("directorio Windows");
        let windows_dir = windows_dir.to_string_lossy().replace('\\', "/");
        assert!(windows_dir.ends_with("/Git/cmd"), "{windows_dir}");
        assert_eq!(git_executable_directory("git"), None);
        assert_eq!(git_executable_directory("  "), None);
    }

    /// El camino completo: se abre el PTY, se escribe un comando y lo que
    /// responde el shell llega al parser de la rejilla.
    #[test]
    fn the_shell_output_reaches_the_grid() {
        let mut session =
            Session::spawn(None, TerminalShell::System, 80, 24).expect("abrir el terminal");
        session.write(b"echo MERGEON_OK\r\n");

        let mut grid = crate::Grid::new(80, 24);
        let mut parser = vte::Parser::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(chunk) = session.output.recv_timeout(Duration::from_millis(50)) {
                parser.advance(&mut grid, &chunk);
            }
            let text: String = grid
                .lines
                .iter()
                .map(|row| row.text())
                .collect::<Vec<_>>()
                .join("\n");
            if text.contains("MERGEON_OK") {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "el shell no escribió en la rejilla: {text:?}"
            );
        }
    }
}
