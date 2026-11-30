//! Prueba de humo del PTY real: arranca el shell del sistema, le escribe un
//! comando y comprueba que la salida llega por el canal.
//!
//! Solo en Unix: en Windows el shell por defecto es `cmd.exe` y el comando a
//! escribir sería otro (`echo hola` también vale, pero el arranque de ConPTY
//! es más lento y depende de la sesión).

#![cfg(unix)]

use std::time::{Duration, Instant};

use mergeon_store::TerminalShell;
use mergeon_terminal::Session;

#[test]
fn el_shell_arranca_y_devuelve_la_salida() {
    let mut session = Session::spawn(None, TerminalShell::System, 80, 24).expect("PTY");
    session.write(b"echo hola-pty\n");

    let mut output = String::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !output.contains("hola-pty") {
        match session.output.recv_timeout(Duration::from_millis(200)) {
            Ok(bytes) => output.push_str(&String::from_utf8_lossy(&bytes)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(error) => panic!("canal cerrado antes de tiempo: {error}"),
        }
    }

    // El eco del comando o su salida: cualquiera de los dos prueba el circuito.
    assert!(
        output.contains("hola-pty"),
        "sin salida del shell: {output:?}"
    );
}

#[test]
fn resize_cambia_el_tamano_del_pty() {
    let mut session = Session::spawn(None, TerminalShell::System, 80, 24).expect("PTY");
    session.resize(100, 30);
    assert_eq!((session.cols, session.rows), (100, 30));
}

#[cfg(unix)]
#[test]
fn the_terminal_path_includes_the_directory_of_custom_git() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = std::env::temp_dir().join(format!(
        "mergeon-terminal-custom-git-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).expect("crear carpeta temporal");
    let git = root.join("git");
    std::fs::write(&git, "#!/bin/sh\necho CUSTOM_GIT_FROM_TERMINAL\n").expect("crear git falso");
    let mut permissions = std::fs::metadata(&git)
        .expect("stat git falso")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&git, permissions).expect("chmod git falso");

    let git_path = git.to_string_lossy().into_owned();
    let mut session =
        Session::spawn_with_git_path(None, TerminalShell::System, Some(&git_path), 80, 24)
            .expect("arrancar shell con Git personalizado");
    session.write(b"git --version\n");

    let mut output = String::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !output.contains("CUSTOM_GIT_FROM_TERMINAL") {
        match session.output.recv_timeout(Duration::from_millis(100)) {
            Ok(bytes) => output.push_str(&String::from_utf8_lossy(&bytes)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(error) => panic!("PTY cerró antes de ejecutar git: {error}"),
        }
    }
    let _ = std::fs::remove_dir_all(root);
    assert!(
        output.contains("CUSTOM_GIT_FROM_TERMINAL"),
        "la shell no encontró el git personalizado: {output:?}"
    );
}
