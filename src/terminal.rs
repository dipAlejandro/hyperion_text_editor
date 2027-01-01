/// Terminal.rs
use std::io::{self, Write};

use crossterm::{
    cursor,
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyCode, KeyEventKind, KeyModifiers,
    },
    terminal::{self, ClearType},
    ExecutableCommand, QueueableCommand,
};

// Constantes para declarar teclas de control
pub mod keys {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    pub fn is_quit(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('q')) && key.modifiers.contains(KeyModifiers::CONTROL)
    }

    pub fn is_save(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('s')) && key.modifiers.contains(KeyModifiers::CONTROL)
    }

    pub fn is_open(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('o')) && key.modifiers.contains(KeyModifiers::CONTROL)
    }

    pub fn is_search(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('f')) && key.modifiers.contains(KeyModifiers::CONTROL)
    }

    pub fn is_replace_current(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('r'))
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::SHIFT)
            && !key.modifiers.contains(KeyModifiers::ALT)
    }

    // En terminales sin protocolo Kitty, Ctrl+Shift+R llega igual que Ctrl+R (\x12).
    // Ctrl+Alt+R llega como ESC + \x12 (\x1b\x12) y crossterm lo decodifica con ALT,
    // por eso aceptamos SHIFT (cuando la terminal lo reporta) o ALT como alternativa.
    pub fn is_replace_all(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('r') | KeyCode::Char('R'))
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && (key.modifiers.contains(KeyModifiers::SHIFT)
                || key.modifiers.contains(KeyModifiers::ALT))
    }

    pub fn is_next_match(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('n')) && key.modifiers.contains(KeyModifiers::CONTROL)
    }

    pub fn is_prev_match(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('p')) && key.modifiers.contains(KeyModifiers::CONTROL)
    }

    pub fn is_goto_line(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('g')) && key.modifiers.contains(KeyModifiers::CONTROL)
    }

    /*pub fn is_copy(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('c')) && key.modifiers.contains(KeyModifiers::CONTROL)
    }*/

    pub fn is_copy_selection(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('c'))
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::SHIFT)
            && !key.modifiers.contains(KeyModifiers::ALT)
    }

    // Igual que is_replace_all: Ctrl+Shift+C llega como \x03 (sin SHIFT) en terminales
    // legacy, así que Ctrl+Alt+C (\x1b\x03) es la alternativa que funciona en todas.
    pub fn is_copy_line(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && (key.modifiers.contains(KeyModifiers::SHIFT)
                || key.modifiers.contains(KeyModifiers::ALT))
    }

    pub fn is_paste(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('v') | KeyCode::Char('V'))
            && key.modifiers.contains(KeyModifiers::CONTROL)
    }

    pub fn is_cut(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('x')) && key.modifiers.contains(KeyModifiers::CONTROL)
    }

    pub fn is_undo(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('z'))
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::SHIFT)
    }

    pub fn is_redo(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('z') | KeyCode::Char('y'))
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && (key.code == KeyCode::Char('y') || key.modifiers.contains(KeyModifiers::SHIFT))
    }
    pub fn is_select_all(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('a')) && key.modifiers.contains(KeyModifiers::CONTROL)
    }
    pub fn is_new_tab(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('t')) && key.modifiers.contains(KeyModifiers::CONTROL)
    }

    pub fn is_close_tab(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('w')) && key.modifiers.contains(KeyModifiers::CONTROL)
    }

    pub fn is_next_tab(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Right) && key.modifiers.contains(KeyModifiers::ALT)
    }

    pub fn is_previous_tab(key: &KeyEvent) -> bool {
        matches!(key.code, KeyCode::Left) && key.modifiers.contains(KeyModifiers::ALT)
    }
}

// Constantes para manejar el estado por defecto
pub mod messages {
    pub const DEFAULT_STATUS: &str =
        "Ctrl+Q: Salir | Ctrl+S: Guardar | Ctrl+O: Abrir | Ctrl+Z: Deshacer | Ctrl+Y: Rehacer";
    pub const SAVE_CANCELLED: &str = "Guardado cancelado";
    pub const OPEN_CANCELLED: &str = "Apertura cancelada";
    pub const SEARCH_CANCELLED: &str = "Búsqueda cancelada";
    pub const REPLACE_CANCELLED: &str = "Reemplazo cancelado";
    pub const GOTO_CANCELLED: &str = "Ir a línea cancelado";
    pub const NO_ACTIVE_SEARCH: &str = "No hay búsqueda activa";
    pub const INVALID_FORMAT: &str = "Formato inválido. Use: linea,columna";
    pub const INVALID_NUMBERS: &str = "Ingrese números válidos";
    pub const LINES_START_AT_ONE: &str = "Las líneas y columnas empiezan en 1";
}

pub fn init_raw_mode() -> io::Result<io::Stdout> {
    terminal::enable_raw_mode()?;
    let mut stdout = io::stdout();
    stdout.execute(EnableMouseCapture)?;
    stdout.execute(EnableBracketedPaste)?;
    Ok(stdout)
}

pub fn cleanup() -> io::Result<()> {
    terminal::disable_raw_mode()?;
    let mut stdout = io::stdout();
    stdout.execute(DisableBracketedPaste)?;
    stdout.execute(DisableMouseCapture)?;
    stdout.execute(cursor::Show)?;
    Ok(())
}

/// Lee el siguiente evento del terminal
pub fn read_event() -> io::Result<Event> {
    loop {
        let event = event::read()?;
        match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => return Ok(Event::Key(key)),
            Event::Resize(_, _) => return Ok(event),
            Event::Mouse(_) | Event::FocusGained | Event::FocusLost | Event::Paste(_) => {
                return Ok(event);
            }
            _ => {}
        }
    }
}

/// Solicita entrada del usuario con un prompt.
///
/// Devuelve `Some(texto)` al presionar `Enter` y `None` si se cancela con `Esc`,
/// `Ctrl+C` o si falla la lectura de eventos (nunca devuelve input parcial al cancelar).
pub fn request_input<W: Write>(stdout: &mut W, prompt: &str) -> Option<String> {
    request_input_with(stdout, prompt, read_event)
}

fn clear_prompt_line<W: Write>(stdout: &mut W, row: u16, content: &str) {
    stdout
        .queue(cursor::MoveTo(0, row))
        .unwrap()
        .queue(terminal::Clear(ClearType::CurrentLine))
        .unwrap();
    write!(stdout, "{}", content).unwrap();
    stdout.flush().unwrap();
}

/// Igual que `request_input`, pero recibe la fuente de eventos para poder testearla sin TTY.
fn request_input_with<W: Write, F>(stdout: &mut W, prompt: &str, mut next_event: F) -> Option<String>
where
    F: FnMut() -> io::Result<Event>,
{
    let mut user_input = String::new();
    let (_, height) = terminal::size().unwrap_or((80, 24));
    let prompt_row = height.saturating_sub(1);

    clear_prompt_line(stdout, prompt_row, prompt);

    loop {
        let Ok(event) = next_event() else {
            clear_prompt_line(stdout, prompt_row, "");
            return None;
        };

        let Event::Key(key) = event else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }

        match key.code {
            KeyCode::Enter => {
                clear_prompt_line(stdout, prompt_row, "");
                return Some(user_input);
            }
            KeyCode::Esc => {
                clear_prompt_line(stdout, prompt_row, "");
                return None;
            }
            KeyCode::Char('c')
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                clear_prompt_line(stdout, prompt_row, "");
                return None;
            }
            KeyCode::Char(c) => {
                let ctrl_without_alt = key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT);
                if ctrl_without_alt || key.modifiers.contains(KeyModifiers::SUPER) || c.is_control()
                {
                    continue;
                }
                user_input.push(c);
                clear_prompt_line(
                    stdout,
                    prompt_row,
                    &format!("{}{}", prompt, user_input),
                );
            }
            KeyCode::Backspace if !user_input.is_empty() => {
                user_input.pop();
                // Redibujar la línea completa maneja bien caracteres de ancho variable (UTF-8).
                clear_prompt_line(
                    stdout,
                    prompt_row,
                    &format!("{}{}", prompt, user_input),
                );
            }
            _ => {}
        }
    }
}

/// Limpiar pantalla y resetear cursor
pub fn clear_screen<W: Write>(stdout: &mut W) {
    stdout
        .queue(terminal::Clear(ClearType::All))
        .unwrap()
        .queue(cursor::MoveTo(0, 0))
        .unwrap();
    stdout.flush().unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEvent;
    use std::collections::VecDeque;

    fn run_with_events(events: Vec<Event>) -> Option<String> {
        let mut queue: VecDeque<io::Result<Event>> =
            events.into_iter().map(Ok).collect();
        let mut out = Vec::new();
        request_input_with(&mut out, "Prompt: ", move || {
            queue.pop_front().unwrap_or(Ok(Event::Key(
                crossterm::event::KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            )))
        })
    }

    fn key(code: KeyCode) -> Event {
        Event::Key(crossterm::event::KeyEvent::new(code, KeyModifiers::NONE))
    }

    #[test]
    fn esc_cancels_without_returning_partial_input() {
        let result = run_with_events(vec![
            key(KeyCode::Char('h')),
            key(KeyCode::Char('o')),
            key(KeyCode::Esc),
        ]);
        assert_eq!(result, None);
    }

    #[test]
    fn ctrl_c_cancels_prompt() {
        let result = run_with_events(vec![
            key(KeyCode::Char('x')),
            Event::Key(crossterm::event::KeyEvent::new(
                KeyCode::Char('c'),
                KeyModifiers::CONTROL,
            )),
        ]);
        assert_eq!(result, None);
    }

    #[test]
    fn enter_returns_typed_input() {
        let result = run_with_events(vec![
            key(KeyCode::Char('a')),
            key(KeyCode::Char('é')),
            key(KeyCode::Enter),
        ]);
        assert_eq!(result, Some("aé".to_string()));
    }

    #[test]
    fn backspace_removes_whole_multibyte_char() {
        let result = run_with_events(vec![
            key(KeyCode::Char('á')),
            key(KeyCode::Char('ñ')),
            key(KeyCode::Backspace),
            key(KeyCode::Enter),
        ]);
        assert_eq!(result, Some("á".to_string()));
    }

    #[test]
    fn ctrl_modified_letters_and_altgr_are_distinguished() {
        let altgr_e = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Char('€'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ));
        let result = run_with_events(vec![
            Event::Key(crossterm::event::KeyEvent::new(
                KeyCode::Char('s'),
                KeyModifiers::CONTROL,
            )),
            key(KeyCode::Char('a')),
            altgr_e,
            key(KeyCode::Enter),
        ]);
        assert_eq!(result, Some("a€".to_string()));
    }

    #[test]
    fn read_error_cancels_instead_of_returning_partial_input() {
        let mut calls = 0;
        let mut out = Vec::new();
        let result = request_input_with(&mut out, "Prompt: ", move || {
            calls += 1;
            if calls == 1 {
                Ok(key(KeyCode::Char('z')))
            } else {
                Err(io::Error::new(io::ErrorKind::Interrupted, "fin de eventos"))
            }
        });
        assert_eq!(result, None);
    }

    fn key_with_mods(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn ctrl_alt_shortcuts_do_not_trigger_plain_ctrl_actions() {
        const ALT: KeyModifiers = KeyModifiers::ALT;
        const CONTROL: KeyModifiers = KeyModifiers::CONTROL;
        const SHIFT: KeyModifiers = KeyModifiers::SHIFT;

        // Ctrl+R sigue siendo reemplazo actual; Ctrl+Alt+R es reemplazo todo.
        assert!(keys::is_replace_current(&key_with_mods(
            KeyCode::Char('r'),
            CONTROL
        )));
        let ctrl_alt_r = key_with_mods(KeyCode::Char('r'), CONTROL | ALT);
        assert!(!keys::is_replace_current(&ctrl_alt_r));
        assert!(keys::is_replace_all(&ctrl_alt_r));

        // Ctrl+Shift+R sigue funcionando en terminales que reportan SHIFT.
        let ctrl_shift_r = key_with_mods(KeyCode::Char('r'), CONTROL | SHIFT);
        assert!(!keys::is_replace_current(&ctrl_shift_r));
        assert!(keys::is_replace_all(&ctrl_shift_r));

        // Ctrl+C sigue siendo copiar selección; Ctrl+Alt+C y Ctrl+Shift+C copian línea.
        assert!(keys::is_copy_selection(&key_with_mods(
            KeyCode::Char('c'),
            CONTROL
        )));
        let ctrl_alt_c = key_with_mods(KeyCode::Char('c'), CONTROL | ALT);
        assert!(!keys::is_copy_selection(&ctrl_alt_c));
        assert!(keys::is_copy_line(&ctrl_alt_c));

        let ctrl_shift_c = key_with_mods(KeyCode::Char('c'), CONTROL | SHIFT);
        assert!(!keys::is_copy_selection(&ctrl_shift_c));
        assert!(keys::is_copy_line(&ctrl_shift_c));

        // Ctrl+Y es redo sin depender de SHIFT.
        assert!(keys::is_redo(&key_with_mods(KeyCode::Char('y'), CONTROL)));
    }
}
