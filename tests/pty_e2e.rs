//! Tests E2E que ejecutan el binario real `hy` dentro de un pseudo-terminal (PTY).
//!
//! Cubren el loop real de eventos, raw mode, prompts, file picker, guardado en disco
//! y restauración de la terminal al salir. Solo compilan en Unix.
#![cfg(unix)]

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::ptr;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const CTRL_Q: &[u8] = b"\x11";
const CTRL_S: &[u8] = b"\x13";
const CTRL_O: &[u8] = b"\x0f";
const CTRL_F: &[u8] = b"\x06";
const CTRL_Z: &[u8] = b"\x1a";
const CTRL_Y: &[u8] = b"\x19";
const ENTER: &[u8] = b"\r";
// En terminales legacy Ctrl+Alt+R llega como ESC + Ctrl+R y Ctrl+Alt+C como ESC + Ctrl+C.
const CTRL_ALT_R: &[u8] = b"\x1b\x12";
const CTRL_ALT_C: &[u8] = b"\x1b\x03";

struct PtySession {
    child: Option<Child>,
    master: File,
    slave: File,
    output: Arc<Mutex<Vec<u8>>>,
    dir: PathBuf,
}

impl PtySession {
    fn spawn(dir: &Path, args: &[&str]) -> Self {
        unsafe {
            let mut master_fd: libc::c_int = -1;
            let mut slave_fd: libc::c_int = -1;
            let winsize = libc::winsize {
                ws_row: 24,
                ws_col: 80,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };

            let rc = libc::openpty(
                &mut master_fd,
                &mut slave_fd,
                ptr::null_mut(),
                ptr::null(),
                &winsize,
            );
            assert_eq!(rc, 0, "openpty falló: {}", io::Error::last_os_error());

            let master = File::from_raw_fd(master_fd);
            let slave = File::from_raw_fd(slave_fd);
            let mut master_reader = master.try_clone().unwrap();

            let output: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
            let output_reader = Arc::clone(&output);
            thread::spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match master_reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => output_reader.lock().unwrap().extend_from_slice(&buf[..n]),
                    }
                }
            });

            let home = dir.join("home_aislado");
            fs::create_dir_all(&home).unwrap();

            let mut cmd = Command::new(env!("CARGO_BIN_EXE_hy"));
            cmd.args(args)
                .current_dir(dir)
                .env_remove("HYPERION_CONFIG")
                .env_remove("XDG_CONFIG_HOME")
                .env("HOME", &home)
                .env("USERPROFILE", &home)
                .env("TERM", "xterm-256color")
                .stdin(Stdio::from(slave.try_clone().unwrap()))
                .stdout(Stdio::from(slave.try_clone().unwrap()))
                .stderr(Stdio::from(slave.try_clone().unwrap()));

            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });

            let child = cmd.spawn().expect("no se pudo lanzar hy dentro del PTY");

            PtySession {
                child: Some(child),
                master,
                slave,
                output,
                dir: dir.to_path_buf(),
            }
        }
    }

    fn send(&self, bytes: &[u8]) {
        let mut m = &self.master;
        m.write_all(bytes).expect("falló escritura al PTY");
        m.flush().ok();
    }

    /// Envía Esc como un chunk aislado y espera a que crossterm lo resuelva
    /// como Esc y no como prefijo de una secuencia Alt.
    fn send_esc(&self) {
        self.send(b"\x1b");
        thread::sleep(Duration::from_millis(150));
    }

    fn raw_len(&self) -> usize {
        self.output.lock().unwrap().len()
    }

    fn raw_bytes(&self) -> Vec<u8> {
        self.output.lock().unwrap().clone()
    }

    fn visible_since(&self, mark: usize) -> String {
        let bytes = self.output.lock().unwrap();
        let start = mark.min(bytes.len());
        strip_ansi(&String::from_utf8_lossy(&bytes[start..]))
    }

    fn wait_for(&self, mark: usize, needle: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let text = self.visible_since(mark);
            if text.contains(needle) {
                return text;
            }
            if Instant::now() >= deadline {
                panic!(
                    "No apareció '{needle}' en el PTY tras 5s.\nSalida visible reciente:\n{text}"
                );
            }
            thread::sleep(Duration::from_millis(15));
        }
    }

    fn is_running(&mut self) -> bool {
        match self.child.as_mut() {
            Some(child) => child.try_wait().unwrap().is_none(),
            None => false,
        }
    }

    fn wait_for_exit(&mut self, timeout: Duration) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(child) = self.child.as_mut() {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        self.child = None;
                        return status;
                    }
                    Ok(None) => {}
                    Err(e) => panic!("error consultando estado del proceso: {e}"),
                }
            } else {
                panic!("el proceso ya fue reapeado");
            }

            if Instant::now() >= deadline {
                panic!("hy no terminó dentro del tiempo esperado");
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn quit_cleanly(&mut self) {
        self.send(CTRL_Q);
        let status = self.wait_for_exit(Duration::from_secs(5));
        assert!(status.success(), "hy salió con estado no exitoso: {status}");
    }

    /// Verifica que la línea de disciplina de terminal recuperó modo canónico y eco
    /// (es decir, `disable_raw_mode` corrió al salir).
    fn assert_raw_mode_disabled(&self) {
        unsafe {
            let mut termios: libc::termios = std::mem::zeroed();
            let rc = libc::tcgetattr(self.slave.as_raw_fd(), &mut termios);
            assert_eq!(rc, 0, "tcgetattr falló tras salir");
            assert_ne!(
                termios.c_lflag & libc::ICANON,
                0,
                "ICANON quedó deshabilitado tras salir de hy"
            );
            assert_ne!(
                termios.c_lflag & libc::ECHO,
                0,
                "ECHO quedó deshabilitado tras salir de hy"
            );
        }
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Convierte secuencias CSI en un espacio (para separar frames y no concatenar
/// textos de renders distintos) y elimina el resto de escapes simples.
fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
                out.push(' ');
            }
            _ => {
                chars.next();
                out.push(' ');
            }
        }
    }
    out
}

fn unique_temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "hy_pty_{tag}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn wait_initial_draw(session: &PtySession) {
    session.wait_for(0, "Ctrl+Q: Salir");
}

#[test]
fn starts_and_exits_restoring_terminal_modes() {
    let dir = unique_temp_dir("clean_exit");
    let mut session = PtySession::spawn(&dir, &[]);

    wait_initial_draw(&session);
    session.quit_cleanly();
    session.assert_raw_mode_disabled();

    let raw = String::from_utf8_lossy(&session.raw_bytes()).into_owned();
    assert!(
        raw.contains("\x1b[?25h"),
        "cleanup debió mostrar el cursor (\\x1b[?25h) al salir"
    );
}

#[test]
fn saves_new_file_via_save_as_prompt() {
    let dir = unique_temp_dir("save_as");
    let mut session = PtySession::spawn(&dir, &[]);
    wait_initial_draw(&session);

    let m = session.raw_len();
    session.send(b"hola mundo");
    session.wait_for(m, "hola mundo");

    let m_save = session.raw_len();
    session.send(CTRL_S);
    session.wait_for(m_save, "Guardar como:");

    let m_name = session.raw_len();
    session.send(b"notas.txt");
    session.wait_for(m_name, "Guardar como: notas.txt");

    let m_enter = session.raw_len();
    session.send(ENTER);
    session.wait_for(m_enter, "guardado correctamente");

    session.quit_cleanly();
    assert_eq!(
        fs::read_to_string(dir.join("notas.txt")).unwrap(),
        "hola mundo"
    );
}

#[test]
fn preserves_crlf_line_endings_when_editing_and_saving() {
    let dir = unique_temp_dir("crlf");
    let path = dir.join("crlf.txt");
    fs::write(&path, "hola\r\nmundo\r\n").unwrap();

    let mut session = PtySession::spawn(&dir, &["crlf.txt"]);
    wait_initial_draw(&session);
    session.wait_for(0, "mundo");
    session.wait_for(0, "cargado correctamente");

    session.send(b"X");
    let m_save = session.raw_len();
    session.send(CTRL_S);
    session.wait_for(m_save, "guardado correctamente");

    session.quit_cleanly();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "Xhola\r\nmundo\r\n"
    );
}

#[test]
fn esc_cancels_save_as_and_search_prompts_without_side_effects() {
    let dir = unique_temp_dir("esc_prompts");
    let mut session = PtySession::spawn(&dir, &[]);
    wait_initial_draw(&session);

    let m_type = session.raw_len();
    session.send(b"hola");
    session.wait_for(m_type, "hola");

    // Ctrl+S -> Guardar como, escribir nombre parcial y cancelar con Esc.
    let m_save = session.raw_len();
    session.send(CTRL_S);
    session.wait_for(m_save, "Guardar como:");
    session.send(b"descartado.txt");

    let m_esc = session.raw_len();
    session.send_esc();
    session.wait_for(m_esc, "Guardado cancelado");
    assert!(!dir.join("descartado.txt").exists());

    // Ctrl+F -> Buscar, escribir query y cancelar con Esc.
    let m_search = session.raw_len();
    session.send(CTRL_F);
    session.wait_for(m_search, "Buscar:");
    session.send(b"hola");

    let m_esc_search = session.raw_len();
    session.send_esc();
    session.wait_for(m_esc_search, "Búsqueda cancelada");

    // El buffer sigue sucio desde "hola": sale con doble Ctrl+Q.
    let m_warn = session.raw_len();
    session.send(CTRL_Q);
    session.wait_for(m_warn, "Cambios sin guardar");
    session.send(CTRL_Q);
    let status = session.wait_for_exit(Duration::from_secs(5));
    assert!(status.success());
}

#[test]
fn dirty_quit_confirmation_resets_when_pressing_another_key() {
    let dir = unique_temp_dir("dirty_quit");
    let mut session = PtySession::spawn(&dir, &[]);
    wait_initial_draw(&session);

    let m = session.raw_len();
    session.send(b"cambio");
    session.wait_for(m, "cambio");

    // Primer Ctrl+Q pide confirmación pero no sale.
    let m_warn1 = session.raw_len();
    session.send(CTRL_Q);
    session.wait_for(m_warn1, "Cambios sin guardar. Presioná Ctrl+Q");
    thread::sleep(Duration::from_millis(50));
    assert!(session.is_running());

    // Otra tecla cancela el pending_quit (y además inserta 'a').
    let m_a = session.raw_len();
    session.send(b"a");
    session.wait_for(m_a, "cambioa");

    // Un solo Ctrl+Q ya no basta porque pending_quit se reinició.
    session.send(CTRL_Q);
    thread::sleep(Duration::from_millis(100));
    assert!(session.is_running(), "un solo Ctrl+Q tras otra tecla no debió salir");

    // Segundo Ctrl+Q seguido sí sale sin guardar.
    session.send(CTRL_Q);
    let status = session.wait_for_exit(Duration::from_secs(5));
    assert!(status.success());
}

#[test]
fn file_picker_lists_dotfiles_filters_and_opens_file() {
    let dir = unique_temp_dir("picker");
    fs::write(dir.join("proyecto.rs"), "fn main() {}\n").unwrap();
    fs::write(dir.join(".oculto.rs"), "secreto\n").unwrap();

    let mut session = PtySession::spawn(&dir, &[]);
    wait_initial_draw(&session);

    let m_picker = session.raw_len();
    session.send(CTRL_O);
    let listed = session.wait_for(m_picker, "proyecto.rs");
    assert!(listed.contains(".oculto.rs"), "el picker debió listar dotfiles");

    // En la lista los caracteres que matchean llevan color propio, así que
    // esperamos en la línea de prompt (sin escapes internos) la query completa.
    let m_query = session.raw_len();
    session.send(b"proyecto");
    session.wait_for(m_query, "> proyecto");

    // El mensaje incluye la ruta absoluta y render_message lo trunca a 80 columnas.
    let m_enter = session.raw_len();
    session.send(ENTER);
    session.wait_for(m_enter, "cargado corr");

    session.quit_cleanly();
}

#[test]
fn ctrl_alt_r_replaces_all_occurrences_via_legacy_terminal_bytes() {
    let dir = unique_temp_dir("replace_all_alt");
    let mut session = PtySession::spawn(&dir, &[]);
    wait_initial_draw(&session);

    let m_type = session.raw_len();
    session.send(b"foo bar foo");
    session.wait_for(m_type, "foo bar foo");

    let m_search = session.raw_len();
    session.send(CTRL_F);
    session.wait_for(m_search, "Buscar:");
    session.send(b"foo");
    let m_found = session.raw_len();
    session.send(ENTER);
    session.wait_for(m_found, "Encontradas 2 coincidencias de 'foo'");

    // Ctrl+Alt+R (bytes \x1b\x12) debe abrir "Reemplazar todo con: ", no "Reemplazar con: ".
    let m_prompt = session.raw_len();
    session.send(CTRL_ALT_R);
    session.wait_for(m_prompt, "Reemplazar todo con:");

    session.send(b"X");
    let m_done = session.raw_len();
    session.send(ENTER);
    session.wait_for(m_done, "2 reemplazos de 'foo' por 'X'");

    let m_save = session.raw_len();
    session.send(CTRL_S);
    session.wait_for(m_save, "Guardar como:");
    let m_name = session.raw_len();
    session.send(b"reemplazado.txt");
    session.wait_for(m_name, "Guardar como: reemplazado.txt");
    let m_saved = session.raw_len();
    session.send(ENTER);
    session.wait_for(m_saved, "guardado correctamente");

    session.quit_cleanly();
    assert_eq!(
        fs::read_to_string(dir.join("reemplazado.txt")).unwrap(),
        "X bar X"
    );
}

#[test]
fn ctrl_alt_c_copies_line_and_ctrl_y_redoes_via_legacy_terminal_bytes() {
    let dir = unique_temp_dir("copy_line_alt");
    let mut session = PtySession::spawn(&dir, &[]);
    wait_initial_draw(&session);

    let m_type = session.raw_len();
    session.send(b"abc");
    session.wait_for(m_type, "abc");

    // Undo (\x1a) y redo (\x19) con Ctrl+Y: no depende de Ctrl+Shift+Z.
    let m_undo = session.raw_len();
    session.send(CTRL_Z);
    session.wait_for(m_undo, "Deshecho");

    let m_redo = session.raw_len();
    session.send(CTRL_Y);
    session.wait_for(m_redo, "Rehecho");

    // Nueva línea abajo y volvemos arriba para copiar la línea "abc" completa.
    let m_enter = session.raw_len();
    session.send(ENTER);
    session.wait_for(m_enter, "Linea 2/2");
    session.send(b"\x1b[A"); // Flecha arriba (CSI A)
    let m_copy = session.raw_len();
    session.send(CTRL_ALT_C); // \x1b\x03 -> Ctrl+Alt+C
    session.wait_for(m_copy, "Línea copiada");

    // Pegamos al final de la línea con Ctrl+V (\x16) y guardamos para probar portapapeles.
    session.send(b"\x16");
    let m_save = session.raw_len();
    session.send(CTRL_S);
    session.wait_for(m_save, "Guardar como:");
    let m_name = session.raw_len();
    session.send(b"copia.txt");
    session.wait_for(m_name, "Guardar como: copia.txt");
    let m_saved = session.raw_len();
    session.send(ENTER);
    session.wait_for(m_saved, "guardado correctamente");

    session.quit_cleanly();
    assert_eq!(fs::read_to_string(dir.join("copia.txt")).unwrap(), "abcabc\n");
}
