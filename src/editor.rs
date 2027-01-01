//! Módulo principal del editor de texto
//!
//! Contiene la estructura `Editor` que coordina todas las operaciones
//! del editor incluyendo navegación, edición, búsqueda y renderizado.

use std::collections::VecDeque;
use std::io::Write;

use crossterm::{cursor, terminal};
use ropey::Rope;

use crate::{
    buffer::TextBuffer,
    config::{AppConfig, LanguageConfig, SyntaxTheme, UiTheme},
    search::SearchState,
    terminal::messages,
    ui,
};

pub struct Editor {
    buffer: TextBuffer,
    cursor_x: usize,
    cursor_y: usize,
    pub filename: Option<String>,
    status_msg: Option<String>,
    window_sizes: (u16, u16),
    offset_row: usize,
    offset_col: usize,
    search: SearchState,
    clipboard: String,
    selection_anchor: Option<(usize, usize)>,
    replacement: String,
    syntax_theme: SyntaxTheme,
    ui_theme: UiTheme,
    tab_size: usize,
    language_config: LanguageConfig,
    show_line_numbers: bool,
    undo_stack: VecDeque<UndoState>,
    redo_stack: Vec<UndoState>,
    last_edit_group: Option<EditGroup>,
    dirty: bool,
    pending_quit: bool,
}

struct UndoState {
    rope: Rope,
    cursor_x: usize,
    cursor_y: usize,
    dirty: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditKind {
    Insert,
    DeleteBackward,
    DeleteForward,
}

struct EditGroup {
    kind: EditKind,
    end_cursor: (usize, usize),
}

impl Editor {
    const MAX_UNDO_HISTORY: usize = 200;
    #[cfg(test)]
    pub fn new() -> Self {
        Self::with_config(&AppConfig::load())
    }

    /// Crea un editor usando una configuración ya cargada (no lee disco).
    pub fn with_config(config: &AppConfig) -> Self {
        let window_sizes = terminal::size().unwrap_or((80, 24));

        Editor {
            buffer: TextBuffer::new(),
            cursor_x: 0,
            cursor_y: 0,
            filename: None,
            status_msg: None,
            window_sizes,
            offset_row: 0,
            offset_col: 0,
            search: SearchState::new(),
            clipboard: String::new(),
            syntax_theme: config.syntax_theme,
            ui_theme: config.ui_theme,
            tab_size: config.editor.tab_size,
            language_config: config.languages.clone(),
            show_line_numbers: config.editor.show_line_numbers,
            replacement: String::new(),
            selection_anchor: None,
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            last_edit_group: None,
            dirty: false,
            pending_quit: false,
        }
    }

    #[cfg(test)]
    pub fn tab_size(&self) -> usize {
        self.tab_size
    }

    #[cfg(test)]
    pub fn show_line_numbers(&self) -> bool {
        self.show_line_numbers
    }
    pub fn width(&self) -> usize {
        self.window_sizes.0 as usize
    }

    pub fn cursor_screen_position(&self) -> (u16, u16) {
        let line_num_width = self.line_num_width();
        let line = self.buffer.line(self.cursor_y);
        let cursor_visual_x = ui::visual_col_for_char(&line, self.cursor_x, self.tab_size);
        let (x, y) = ui::calculate_visual_cursor_position(
            cursor_visual_x,
            self.cursor_y,
            self.offset_col,
            self.offset_row,
            line_num_width,
        );
        (x, y + 1)
    }
    fn line_num_width(&self) -> usize {
        if self.show_line_numbers {
            ui::calculate_line_number_width(self.buffer.line_count())
        } else {
            0
        }
    }
    /// Snapshot de una acción no agrupable (pegar, Enter, reemplazar...).
    fn push_undo_snapshot(&mut self) {
        self.last_edit_group = None;
        self.push_snapshot();
    }

    /// Snapshot para operaciones que se agrupan (teclear o borrar de corrido).
    /// Se reutiliza el snapshot anterior solo si el cursor no se movió entre medio
    /// y no hubo un undo (en cuyo caso hay que bifurcar el historial).
    fn push_coalescible_undo_snapshot(&mut self, kind: EditKind) {
        let can_merge = self.selection_range().is_none()
            && self.redo_stack.is_empty()
            && self.last_edit_group.as_ref().is_some_and(|group| {
                group.kind == kind && group.end_cursor == (self.cursor_x, self.cursor_y)
            });

        if !can_merge {
            self.push_snapshot();
        }
    }

    fn push_snapshot(&mut self) {
        self.undo_stack.push_back(UndoState {
            rope: self.buffer.snapshot(),
            cursor_x: self.cursor_x,
            cursor_y: self.cursor_y,
            dirty: self.dirty,
        });
        if self.undo_stack.len() > Self::MAX_UNDO_HISTORY {
            self.undo_stack.pop_front();
        }
        self.redo_stack.clear();
        self.dirty = true
    }

    fn end_coalescible_edit(&mut self, kind: EditKind) {
        self.last_edit_group = Some(EditGroup {
            kind,
            end_cursor: (self.cursor_x, self.cursor_y),
        });
    }
    /// Inserta texto crudo (multilínea) sin pasar por la auto-indentación
    /// de `new_line`. Usado para pegado externo (bracketed paste) y clipboard interno.
    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }

        let normalized = if text.contains('\r') {
            std::borrow::Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
        } else {
            std::borrow::Cow::Borrowed(text)
        };
        let text = normalized.as_ref();

        self.push_undo_snapshot();
        self.delete_selection_raw();

        let lines: Vec<&str> = text.split('\n').collect();
        self.buffer.insert_str(self.cursor_y, self.cursor_x, text);

        if lines.len() == 1 {
            self.cursor_x += lines[0].chars().count();
        } else {
            self.cursor_y += lines.len() - 1;
            self.cursor_x = lines.last().unwrap_or(&"").chars().count();
        }
        self.search.clear();
    }
    pub fn undo(&mut self) {
        let Some(state) = self.undo_stack.pop_back() else {
            self.set_message("Nada para deshacer");
            return;
        };

        self.redo_stack.push(UndoState {
            rope: self.buffer.snapshot(),
            cursor_x: self.cursor_x,
            cursor_y: self.cursor_y,
            dirty: self.dirty,
        });

        self.buffer.restore(state.rope);
        self.cursor_x = state.cursor_x;
        self.cursor_y = state.cursor_y;
        self.dirty = state.dirty;
        self.last_edit_group = None;
        self.search.clear();
        self.selection_anchor = None;
        self.set_message("Deshecho");
    }

    pub fn redo(&mut self) {
        let Some(state) = self.redo_stack.pop() else {
            self.set_message("Nada para rehacer");
            return;
        };

        self.undo_stack.push_back(UndoState {
            rope: self.buffer.snapshot(),
            cursor_x: self.cursor_x,
            cursor_y: self.cursor_y,
            dirty: self.dirty,
        });

        self.buffer.restore(state.rope);
        self.cursor_x = state.cursor_x;
        self.cursor_y = state.cursor_y;
        self.dirty = state.dirty;
        self.last_edit_group = None;
        self.search.clear();
        self.selection_anchor = None;
        self.set_message("Rehecho");
    }
    pub fn set_replacement(&mut self, replacement: &str) {
        self.replacement = replacement.to_string();
    }

    pub fn has_replacement(&self) -> bool {
        !self.replacement.is_empty()
    }

    pub fn replace_current_match(&mut self) {
        let Some(m) = self.search.current_match().cloned() else {
            self.set_message(messages::NO_ACTIVE_SEARCH);
            return;
        };

        self.push_undo_snapshot();

        self.buffer.replace_range(
            (m.line, m.start_col),
            (m.line, m.end_col),
            &self.replacement,
        );

        // Recalcular matches ya que el texto cambió.
        let query = self.search.query().cloned().unwrap_or_default();
        let lines: Vec<String> = self.buffer.iter_lines().collect();
        let count = self.search.search(&query, &lines);

        self.cursor_y = m.line;
        self.cursor_x = m.start_col + self.replacement.chars().count();

        if count > 0 {
            self.jump_to_current_match();
            self.set_message(format!("Reemplazado. {} coincidencias restantes", count));
        } else {
            self.set_message("Reemplazado. Sin más coincidencias");
        }
    }
    pub fn replace_all_matches(&mut self) {
        let Some(query) = self.search.query().cloned() else {
            self.set_message(messages::NO_ACTIVE_SEARCH);
            return;
        };
        let replacement = self.replacement.clone();

        let lines: Vec<String> = self.buffer.iter_lines().collect();
        let mut temp_search = SearchState::new();
        let count = temp_search.search(&query, &lines);

        if count == 0 {
            self.set_message(format!("No se encontró '{}'", query));
            return;
        }

        self.push_undo_snapshot();

        // Reemplazar de atrás hacia adelante para no invalidar posiciones ya calculadas.
        for m in temp_search.matches().iter().rev() {
            self.buffer
                .replace_range((m.line, m.start_col), (m.line, m.end_col), &replacement);
        }

        self.cursor_y = 0;
        self.cursor_x = 0;
        self.selection_anchor = None;
        self.search.clear();
        self.set_message(format!("{} reemplazos de '{}' por '{}'", count, query, replacement));
    }
    pub fn open_file(&mut self, path: &str) {
        match TextBuffer::from_file(path) {
            Ok(buffer) => {
                self.buffer = buffer;
                self.filename = Some(path.to_string());
                self.cursor_x = 0;
                self.cursor_y = 0;
                self.offset_row = 0;
                self.offset_col = 0;
                self.undo_stack.clear();
                self.redo_stack.clear();
                self.last_edit_group = None;
                self.search.clear();
                self.selection_anchor = None;
                self.replacement.clear();
                self.dirty = false;
                self.pending_quit = false;
                self.set_message(format!("Archivo '{}' cargado correctamente", path));
            }
            Err(e) => {
                self.set_message(format!("Error al abrir el archivo: {}", e));
            }
        }
    }

    pub fn ui_theme(&self) -> UiTheme {
        self.ui_theme
    }

    pub fn save_file(&mut self, path: &str) {
        match self.buffer.save_to_file(path) {
            Ok(_) => {
                self.filename = Some(path.to_string());
                self.set_message(format!("Archivo '{}' guardado correctamente.", path));
                self.dirty = false;
                self.last_edit_group = None;
                self.pending_quit = false;
            }
            Err(e) => {
                self.set_message(format!("Error al intentar guardar el archivo: {}", e));
            }
        }
    }
    #[cfg(test)]
    pub fn cursor_position(&self) -> (usize, usize) {
        (self.cursor_x, self.cursor_y)
    }
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn set_message(&mut self, message: impl Into<String>) {
        self.status_msg = Some(message.into());
    }

    pub fn clear_message(&mut self) {
        self.status_msg = None;
    }

    #[cfg(test)]
    pub fn message(&self) -> Option<&str> {
        self.status_msg.as_deref()
    }

    /// Marca que se pidió salir con cambios sin guardar. Devuelve true
    /// si ya se había pedido antes (confirmación) y por lo tanto se puede salir.
    pub fn confirm_quit(&mut self) -> bool {
        if !self.dirty {
            return true;
        }

        if self.pending_quit {
            return true;
        }

        self.pending_quit = true;
        self.set_message("Cambios sin guardar. Presioná Ctrl+Q de nuevo para salir sin guardar.");
        false
    }

    pub fn insert_char(&mut self, c: char) {
        self.push_coalescible_undo_snapshot(EditKind::Insert);
        self.delete_selection_raw();
        self.buffer.insert_char(self.cursor_y, self.cursor_x, c);
        self.cursor_x += 1;
        self.search.clear();
        self.end_coalescible_edit(EditKind::Insert);
    }

    pub fn reset_pending_quit(&mut self) {
        self.pending_quit = false;
    }

    pub fn new_line(&mut self) {
        self.push_undo_snapshot();
        self.delete_selection_raw();

        let indent = self.buffer.leading_whitespace(self.cursor_y);
        let (new_y, new_x) = self.buffer.split_line(self.cursor_y, self.cursor_x);
        self.cursor_y = new_y;
        self.cursor_x = new_x;

        if !indent.is_empty() {
            self.buffer
                .insert_str(self.cursor_y, self.cursor_x, &indent);
            self.cursor_x += indent.chars().count();
        }

        self.search.clear();
    }

    pub fn insert_tab(&mut self) {
        self.push_undo_snapshot();
        let spaces = " ".repeat(self.tab_size);
        self.buffer
            .insert_str(self.cursor_y, self.cursor_x, &spaces);
        self.cursor_x += spaces.chars().count();
        self.search.clear();
    }

    pub fn delete_char(&mut self) {
        if self.delete_selection() {
            return;
        }
        if self.cursor_x == 0 && self.cursor_y == 0 {
            return;
        }
        self.push_coalescible_undo_snapshot(EditKind::DeleteBackward);
        if self.buffer.delete_char(self.cursor_y, self.cursor_x) {
            self.cursor_x -= 1;
        } else if self.cursor_y > 0 {
            let prev_len = self.buffer.join_with_previous(self.cursor_y);
            self.cursor_y -= 1;
            self.cursor_x = prev_len;
        }
        self.search.clear();
        self.end_coalescible_edit(EditKind::DeleteBackward);
    }

    fn delete_selection(&mut self) -> bool {
        if self.selection_range().is_none() {
            return false;
        }
        self.push_undo_snapshot();
        self.delete_selection_raw();
        true
    }

    fn delete_selection_raw(&mut self) -> bool {
        let Some((start, end)) = self.selection_range() else {
            return false;
        };

        self.buffer.delete_range(start, end);
        self.cursor_y = start.0;
        self.cursor_x = start.1;
        self.selection_anchor = None;
        self.search.clear();
        true
    }
    pub fn select_all(&mut self) {
        let last_line = self.buffer.line_count() - 1;
        let last_col = self.buffer.line_length(last_line);

        self.selection_anchor = Some((0, 0));
        self.cursor_y = last_line;
        self.cursor_x = last_col;
        self.set_message("Todo seleccionado");
    }
    pub fn cut_selection(&mut self) {
        let Some((start, end)) = self.selection_range() else {
            self.set_message("Nada seleccionado");
            return;
        };

        self.clipboard = self.extract_range(start, end);
        self.delete_selection();
        self.set_message("Selección cortada");
    }
    pub fn move_up(&mut self) {
        if self.cursor_y > 0 {
            self.cursor_y -= 1;
            self.cursor_x = self.buffer.clamp_column(self.cursor_y, self.cursor_x);
        }
    }

    pub fn move_down(&mut self) {
        if self.cursor_y < self.buffer.line_count() - 1 {
            self.cursor_y += 1;
            self.cursor_x = self.buffer.clamp_column(self.cursor_y, self.cursor_x);
        }
    }

    pub fn move_left(&mut self) {
        if self.cursor_x > 0 {
            self.cursor_x -= 1;
        } else if self.cursor_y > 0 {
            self.cursor_y -= 1;
            self.cursor_x = self.buffer.line_length(self.cursor_y);
        }
    }

    pub fn move_right(&mut self) {
        let line_length = self.buffer.line_length(self.cursor_y);
        if self.cursor_x < line_length {
            self.cursor_x += 1;
        } else if self.cursor_y < self.buffer.line_count() - 1 {
            self.cursor_y += 1;
            self.cursor_x = 0;
        }
    }

    pub fn move_to_line_start(&mut self) {
        self.cursor_x = 0;
    }

    pub fn move_to_line_end(&mut self) {
        self.cursor_x = self.buffer.line_length(self.cursor_y);
    }

    pub fn move_page_up(&mut self) {
        let page_size = self.window_sizes.1.saturating_sub(4).max(1) as usize;
        self.cursor_y = self.cursor_y.saturating_sub(page_size);
        self.cursor_x = self.buffer.clamp_column(self.cursor_y, self.cursor_x);
    }

    pub fn move_page_down(&mut self) {
        let page_size = self.window_sizes.1.saturating_sub(4).max(1) as usize;
        let max_row = self.buffer.line_count().saturating_sub(1);
        self.cursor_y = (self.cursor_y + page_size).min(max_row);
        self.cursor_x = self.buffer.clamp_column(self.cursor_y, self.cursor_x);
    }

    /// Convierte coordenadas de pantalla a una posición (línea, columna) del buffer.
    fn resolve_click_position(&self, screen_col: u16, screen_row: u16) -> Option<(usize, usize)> {
        let visible_lines = self.window_sizes.1.saturating_sub(4) as usize;

        // La fila 0 es la barra de pestañas; el contenido arranca en la fila 1.
        if screen_row == 0 {
            return None;
        }
        let clicked_row = (screen_row - 1) as usize;

        if visible_lines == 0 || clicked_row >= visible_lines {
            return None;
        }

        let last_line = self.buffer.line_count().saturating_sub(1);
        let target_y = (self.offset_row + clicked_row).min(last_line);

        let line_num_width = self.line_num_width();
        let clicked_col = screen_col as usize;
        let target_visual_x = clicked_col
            .saturating_sub(line_num_width)
            .saturating_add(self.offset_col);
        let line = self.buffer.line(target_y);
        let target_x = ui::char_col_for_visual(&line, target_visual_x, self.tab_size);
        let target_x = self.buffer.clamp_column(target_y, target_x);

        Some((target_y, target_x))
    }



    /// Inicia una selección en el punto donde se presionó el botón del mouse.
    pub fn start_selection_at(&mut self, screen_col: u16, screen_row: u16) {
        if let Some((y, x)) = self.resolve_click_position(screen_col, screen_row) {
            self.cursor_y = y;
            self.cursor_x = x;
            self.selection_anchor = Some((y, x));
        }
    }

    /// Extiende la selección activa hasta la posición arrastrada (drag de mouse).
    pub fn extend_selection_to(&mut self, screen_col: u16, screen_row: u16) {
        if self.selection_anchor.is_none() {
            return;
        }
        if let Some((y, x)) = self.resolve_click_position(screen_col, screen_row) {
            self.cursor_y = y;
            self.cursor_x = x;
        }
    }
    /// Desplaza la vista hacia arriba (rueda del mouse).
    pub fn scroll_up(&mut self, lines: usize) {
        self.offset_row = self.offset_row.saturating_sub(lines);
    }

    /// Desplaza la vista hacia abajo (rueda del mouse).
    pub fn scroll_down(&mut self, lines: usize) {
        let visible_lines = self.window_sizes.1.saturating_sub(4).max(1) as usize;
        let max_offset = self.buffer.line_count().saturating_sub(visible_lines);
        self.offset_row = (self.offset_row + lines).min(max_offset);
    }

    pub fn delete_forward_char(&mut self) {
        if self.delete_selection() {
            return;
        }
        let line_len = self.buffer.line_length(self.cursor_y);
        let last_line = self.buffer.line_count().saturating_sub(1);
        if self.cursor_x >= line_len && self.cursor_y >= last_line {
            return;
        }
        self.push_coalescible_undo_snapshot(EditKind::DeleteForward);
        self.buffer
            .delete_forward_char(self.cursor_y, self.cursor_x);
        self.search.clear();
        self.end_coalescible_edit(EditKind::DeleteForward);
    }

    pub fn adjust_scroll(&mut self) {
        let visible_lines = self.window_sizes.1.saturating_sub(4) as usize;

        if self.cursor_y < self.offset_row {
            self.offset_row = self.cursor_y;
        }

        if self.cursor_y >= self.offset_row + visible_lines {
            self.offset_row = self.cursor_y - visible_lines + 1;
        }

        let line_num_width = self.line_num_width();
        let visible_cols = (self.window_sizes.0 as usize).saturating_sub(line_num_width);
        let line = self.buffer.line(self.cursor_y);
        let cursor_visual_x = ui::visual_col_for_char(&line, self.cursor_x, self.tab_size);

        if cursor_visual_x < self.offset_col {
            self.offset_col = cursor_visual_x;
        }

        if visible_cols == 0 {
            self.offset_col = 0;
            return;
        }

        if cursor_visual_x >= self.offset_col + visible_cols {
            self.offset_col = cursor_visual_x - visible_cols + 1;
        }
    }

    pub fn update_window_size(&mut self, width: u16, height: u16) {
        self.window_sizes = (width, height);

        let visible_lines = height.saturating_sub(4) as usize;
        let line_count = self.buffer.line_count();
        let max_visible_lines = visible_lines.max(1);
        let max_offset_row = line_count.saturating_sub(max_visible_lines);

        if self.offset_row > self.cursor_y {
            self.offset_row = self.cursor_y;
        }
        if self.offset_row > max_offset_row {
            self.offset_row = max_offset_row;
        }

        let line_num_width = self.line_num_width();
        let visible_cols = width.saturating_sub(line_num_width as u16).max(1) as usize;
        let line = self.buffer.line(self.cursor_y);
        let line_visual_width = ui::visual_col_for_char(&line, line.chars().count(), self.tab_size);
        let cursor_visual_x = ui::visual_col_for_char(&line, self.cursor_x, self.tab_size);
        let max_offset_col = line_visual_width.saturating_sub(visible_cols);

        if self.offset_col > cursor_visual_x {
            self.offset_col = cursor_visual_x;
        }
        if self.offset_col > max_offset_col {
            self.offset_col = max_offset_col;
        }
    }

    pub fn search(&mut self, query: &str) {
        self.replacement.clear();
        let lines: Vec<String> = self.buffer.iter_lines().collect();
        let count = self.search.search(query, &lines);

        if query.is_empty() {
            self.set_message(messages::SEARCH_CANCELLED);
            return;
        }

        if count > 0 {
            self.jump_to_current_match();
            self.set_message(format!("Encontradas {} coincidencias de '{}'", count, query));
        } else {
            self.set_message(format!("No se encontró '{}'", query));
        }
    }

    pub fn jump_to_current_match(&mut self) {
        if let Some(m) = self.search.current_match() {
            self.cursor_y = m.line;
            self.cursor_x = m.start_col;
            if let Some(idx) = self.search.current_index() {
                self.set_message(format!(
                    "Coincidencia {}/{}: '{}'",
                    idx + 1,
                    self.search.match_count(),
                    self.search.query().unwrap_or(&String::new())
                ));
            }
        }
    }

    pub fn next_match(&mut self) {
        if self.search.next_match().is_some() {
            self.jump_to_current_match();
        } else {
            self.set_message(messages::NO_ACTIVE_SEARCH);
        }
    }

    pub fn previous_match(&mut self) {
        if self.search.previous_match().is_some() {
            self.jump_to_current_match();
        } else {
            self.set_message(messages::NO_ACTIVE_SEARCH);
        }
    }

    pub fn go_to_line(&mut self, coords: (usize, usize)) {
        if !self.buffer.is_valid_line(coords.0) {
            self.set_message(format!(
                "Línea {} no existe. El documento tiene {} líneas",
                coords.0 + 1,
                self.buffer.line_count()
            ));
            return;
        }

        self.cursor_y = coords.0;
        let line_length = self.buffer.line_length(self.cursor_y);

        if coords.1 >= line_length {
            self.cursor_x = line_length;
            self.set_message(format!(
                "Columna {} fuera de rango. Posicionado al final de la línea (columna {})",
                coords.1 + 1,
                line_length
            ));
        } else {
            self.cursor_x = coords.1;
            self.set_message(format!(
                "Posicionado en línea {}, columna {}",
                self.cursor_y + 1,
                self.cursor_x + 1
            ));
        }
    }

    pub fn copy_line(&mut self) {
        self.clipboard = self.buffer.line(self.cursor_y);
        if self.clipboard.is_empty() {
            self.set_message("Línea vacía copiada");
        } else {
            self.set_message("Línea copiada");
        }
    }

    pub fn paste_clipboard(&mut self) {
        if self.clipboard.is_empty() {
            self.set_message("Portapapeles vacío");
            return;
        }

        let clipboard = self.clipboard.clone();
        self.insert_text(&clipboard);
    }

    pub fn start_or_clear_selection(&mut self) {
        if self.selection_anchor.is_none() {
            self.selection_anchor = Some((self.cursor_y, self.cursor_x));
        }
    }

    pub fn clear_selection(&mut self) {
        self.selection_anchor = None;
    }

    pub fn copy_selection(&mut self) {
        let Some(anchor) = self.selection_anchor else {
            self.set_message("Nada seleccionado");
            return;
        };

        let (start, end) = order_positions(anchor, (self.cursor_y, self.cursor_x));

        if start == end {
            self.set_message("Nada seleccionado");
            return;
        }

        self.clipboard = self.extract_range(start, end);
        self.set_message("Selección copiada");
    }

    fn extract_range(&self, start: (usize, usize), end: (usize, usize)) -> String {
        if start.0 == end.0 {
            let line = self.buffer.line(start.0);
            return line.chars().skip(start.1).take(end.1 - start.1).collect();
        }

        let mut result = String::new();
        for line_idx in start.0..=end.0 {
            let line = self.buffer.line(line_idx);
            let chars: Vec<char> = line.chars().collect();

            let slice: String = if line_idx == start.0 {
                chars[start.1..].iter().collect()
            } else if line_idx == end.0 {
                chars[..end.1.min(chars.len())].iter().collect()
            } else {
                chars.iter().collect()
            };

            result.push_str(&slice);
            if line_idx != end.0 {
                result.push('\n');
            }
        }

        result
    }

    pub fn selection_range(&self) -> Option<((usize, usize), (usize, usize))> {
        let anchor = self.selection_anchor?;
        let cursor = (self.cursor_y, self.cursor_x);
        if anchor == cursor {
            return None;
        }

        Some(order_positions(anchor, cursor))
    }
    #[cfg(test)]
    pub fn line_content(&self, idx: usize) -> String {
        self.buffer.line(idx)
    }
    pub fn write<W: Write>(&self, stdout: &mut W) {
        let mut out: Vec<u8> = Vec::with_capacity(16 * 1024);

        write!(out, "{}", cursor::Hide).unwrap();
        write!(out, "{}", cursor::MoveTo(0, 1)).unwrap();
        write!(
            out,
            "{}",
            terminal::Clear(terminal::ClearType::FromCursorDown)
        )
        .unwrap();

        let visible_lines = self.window_sizes.1.saturating_sub(4) as usize;
        let width = self.window_sizes.0 as usize;

        if visible_lines == 0 || self.window_sizes.0 == 0 {
            ui::render_message(&mut out, 1, width, "Ventana demasiado pequeña");
            write!(out, "{}", cursor::Show).unwrap();
            stdout.write_all(&out).unwrap();
            stdout.flush().unwrap();
            return;
        }
        let line_num_width = self.line_num_width();
        let language = ui::language_from_filename(self.filename.as_deref(), &self.language_config);

        let start = self.offset_row;
        let end = (self.offset_row + visible_lines).min(self.buffer.line_count());

        let selection = self.selection_range();

        for i in start..end {
            let line_num = i + 1;
            let window_row = 1 + (i - self.offset_row) as u16;

            if self.show_line_numbers {
                ui::render_line_number(&mut out, line_num, window_row, line_num_width);
            }
            let line = self.buffer.line(i);
            let visible_cols = width.saturating_sub(line_num_width);
            ui::render_line_content(
                &mut out,
                &line,
                i,
                ui::LineViewport {
                    start_col: self.offset_col,
                    visible_cols,
                    tab_size: self.tab_size,
                },
                ui::LineHighlights {
                    search: &self.search,
                    selection,
                    selection_bg: self.ui_theme.selection_bg,
                },
                ui::SyntaxRenderConfig {
                    language,
                    syntax_theme: &self.syntax_theme,
                },
            );
        }

        let status_row = self.window_sizes.1.saturating_sub(3);
        let message_row = self.window_sizes.1.saturating_sub(2);
        let default_row = self.window_sizes.1.saturating_sub(1);
        ui::render_status_bar(
            &mut out,
            status_row,
            width,
            ui::StatusBarInfo {
                filename: self.filename.as_deref(),
                cursor_line: self.cursor_y + 1,
                total_lines: self.buffer.line_count(),
                cursor_col: self.cursor_x + 1,
                dirty: self.is_dirty(),
            },
            ui::StatusBarStyle {
                bg: self.ui_theme.status_bar_bg,
                fg: self.ui_theme.status_bar_fg,
            },
        );

        ui::render_message(
            &mut out,
            message_row,
            width,
            self.status_msg.as_deref().unwrap_or(""),
        );
        ui::render_message(&mut out, default_row, width, messages::DEFAULT_STATUS);

        let (visual_x, visual_y) = self.cursor_screen_position();
        ui::position_cursor(&mut out, visual_x, visual_y);

        write!(out, "{}", cursor::Show).unwrap();

        stdout.write_all(&out).unwrap();
        stdout.flush().unwrap();
    }
}

fn order_positions(a: (usize, usize), b: (usize, usize)) -> ((usize, usize), (usize, usize)) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

#[cfg(test)]
mod tests {
    use super::{AppConfig, Editor};

    #[test]
    fn insert_tab_adds_spaces_and_moves_cursor() {
        let mut editor = Editor::new();

        editor.insert_tab();

        assert_eq!(editor.buffer.line(0), "    ");
        assert_eq!(editor.cursor_x, 4);
        assert_eq!(editor.cursor_y, 0);
    }

    #[test]
    fn move_to_line_boundaries_updates_cursor() {
        let mut editor = Editor::new();
        editor.insert_char('h');
        editor.insert_char('o');
        editor.insert_char('l');
        editor.insert_char('a');

        editor.move_to_line_start();
        assert_eq!(editor.cursor_x, 0);

        editor.move_to_line_end();
        assert_eq!(editor.cursor_x, 4);
    }

    #[test]
    fn delete_forward_char_removes_character_under_cursor() {
        let mut editor = Editor::new();
        editor.insert_char('a');
        editor.insert_char('b');
        editor.insert_char('c');
        editor.move_to_line_start();
        editor.move_right();

        editor.delete_forward_char();

        assert_eq!(editor.buffer.line(0), "ac");
        assert_eq!(editor.cursor_x, 1);
    }

    #[test]
    fn open_file_clears_editor_state() {
        let path = std::env::temp_dir().join(format!(
            "hyperion_open_state_{}_{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path_str = path.to_str().unwrap();

        let mut editor = Editor::new();
        editor.insert_char('v');
        editor.insert_char('i');
        editor.insert_char('e');
        editor.insert_char('j');
        editor.insert_char('o');
        editor.start_selection_at(0, 1);
        editor.search("viejo");

        std::fs::write(&path, "nuevo\n").unwrap();
        editor.open_file(path_str);

        assert_eq!(editor.line_content(0), "nuevo");
        assert!(!editor.is_dirty());
        assert!(!editor.search.is_active());
        assert!(editor.selection_range().is_none());

        editor.undo();
        assert_eq!(editor.line_content(0), "nuevo");

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn backspace_at_document_start_does_not_mark_dirty() {
        let mut editor = Editor::new();
        editor.delete_char();
        assert!(!editor.is_dirty());
        assert!(editor.undo_stack.is_empty());
    }

    #[test]
    fn undo_after_save_restores_dirty_flag() {
        let path = std::env::temp_dir().join(format!(
            "hyperion_dirty_undo_{}_{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path_str = path.to_str().unwrap();

        let mut editor = Editor::new();
        editor.insert_char('a');
        editor.save_file(path_str);
        assert!(!editor.is_dirty());

        editor.insert_char('b');
        assert!(editor.is_dirty());

        editor.undo();
        assert!(!editor.is_dirty());
        assert_eq!(editor.line_content(0), "a");

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn backspace_burst_is_undone_in_one_step() {
        let mut editor = Editor::new();
        editor.insert_text("hola");
        for _ in 0..4 {
            editor.delete_char();
        }
        assert_eq!(editor.line_content(0), "");

        editor.undo();
        assert_eq!(editor.line_content(0), "hola");
    }

    #[test]
    fn save_breaks_undo_coalescing() {
        let path = std::env::temp_dir().join(format!(
            "hyperion_undo_save_group_{}_{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path_str = path.to_str().unwrap();

        let mut editor = Editor::new();
        editor.insert_char('a');
        editor.save_file(path_str);
        editor.insert_char('b');
        assert_eq!(editor.line_content(0), "ab");

        editor.undo();
        assert_eq!(editor.line_content(0), "a");
        assert!(!editor.is_dirty());

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn typing_after_undo_does_not_merge_with_pre_undo_group() {
        let mut editor = Editor::new();
        editor.insert_char('a');
        editor.insert_char('b');
        editor.undo();
        assert_eq!(editor.line_content(0), "");

        editor.insert_char('x');
        assert_eq!(editor.line_content(0), "x");

        editor.undo();
        assert_eq!(editor.line_content(0), "");
    }

    #[test]
    fn redo_restores_whole_typed_burst() {
        let mut editor = Editor::new();
        for c in ['r', 'u', 's', 't'] {
            editor.insert_char(c);
        }
        editor.undo();
        assert_eq!(editor.line_content(0), "");

        editor.redo();
        assert_eq!(editor.line_content(0), "rust");
        assert!(editor.is_dirty());
    }

    #[test]
    fn replacing_selection_is_single_undo_step() {
        let mut editor = Editor::new();
        editor.insert_text("hola");
        editor.select_all();
        editor.insert_char('x');

        assert_eq!(editor.line_content(0), "x");
        editor.undo();
        assert_eq!(editor.line_content(0), "hola");
    }

    #[test]
    fn replace_all_with_repeated_query_replaces_non_overlapping_matches() {
        let mut editor = Editor::new();
        editor.insert_text("aaaa");
        editor.search("aa");
        assert_eq!(editor.search.match_count(), 2);

        editor.set_replacement("b");
        editor.replace_all_matches();

        assert_eq!(editor.line_content(0), "bb");
    }

    #[test]
    fn crlf_file_edits_at_end_of_line_stay_on_same_line() {
        let path = std::env::temp_dir().join(format!(
            "hyperion_crlf_editor_{}_{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path_str = path.to_str().unwrap();

        std::fs::write(&path, "abc\r\ndef\r\n").unwrap();

        let mut editor = Editor::new();
        editor.open_file(path_str);
        editor.move_to_line_end();
        editor.insert_char('x');
        editor.save_file(path_str);

        assert_eq!(std::fs::read_to_string(&path).unwrap(), "abcx\r\ndef\r\n");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn cursor_after_tab_uses_visual_screen_column() {
        let mut editor = Editor::new();
        editor.tab_size = 4;
        editor.show_line_numbers = false;
        editor.update_window_size(80, 24);
        editor.insert_text("\tfoo");

        // 4 caracteres de buffer (\t f o o) ocupan 4 + 3 = 7 celdas visuales.
        editor.move_to_line_end();
        assert_eq!(editor.cursor_screen_position(), (7, 1));

        editor.insert_char('!');
        assert_eq!(editor.cursor_screen_position(), (8, 1));
    }

    #[test]
    fn click_with_tabs_maps_visual_cells_to_char_columns() {
        let mut editor = Editor::new();
        editor.tab_size = 4;
        editor.show_line_numbers = false;
        editor.update_window_size(80, 24);
        editor.insert_text("\tfoo");

        // Celdas visuales 0..4 son el tab; la celda 4 corresponde a 'f' (char 1).
        editor.start_selection_at(2, 1);
        assert_eq!(editor.cursor_position(), (0, 0));

        editor.start_selection_at(4, 1);
        assert_eq!(editor.cursor_position(), (1, 0));

        editor.start_selection_at(7, 1);
        assert_eq!(editor.cursor_position(), (4, 0));
    }

    #[test]
    fn horizontal_scroll_with_tabs_uses_visual_columns() {
        let mut editor = Editor::new();
        editor.tab_size = 4;
        editor.show_line_numbers = false;
        editor.update_window_size(6, 24);
        editor.insert_text("\tabcdef");
        editor.move_to_line_end();
        editor.adjust_scroll();

        // Cursor visual en 10, ancho visible 6 -> offset visual 5.
        assert_eq!(editor.offset_col, 5);
        assert_eq!(editor.cursor_screen_position().0, 5);
    }

    #[test]
    fn opened_file_tabs_are_preserved_on_disk() {
        let path = std::env::temp_dir().join(format!(
            "hyperion_tabs_keep_{}_{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path_str = path.to_str().unwrap();

        std::fs::write(&path, "\tfoo\n\tbar\n").unwrap();

        let mut editor = Editor::new();
        editor.open_file(path_str);
        editor.move_to_line_end();
        editor.insert_char('!');
        editor.save_file(path_str);

        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "\tfoo!\n\tbar\n"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn with_config_applies_injected_settings_without_disk() {
        let config = AppConfig {
            editor: crate::config::EditorConfig {
                tab_size: 2,
                show_line_numbers: false,
            },
            ..AppConfig::default()
        };

        let mut editor = Editor::with_config(&config);

        assert_eq!(editor.tab_size(), 2);
        assert!(!editor.show_line_numbers());
        assert_eq!(editor.syntax_theme, config.syntax_theme);
        assert_eq!(editor.ui_theme, config.ui_theme);

        editor.insert_tab();
        assert_eq!(editor.line_content(0), "  ");
    }
}
