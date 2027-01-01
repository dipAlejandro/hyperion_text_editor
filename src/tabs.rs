use crate::config::AppConfig;
use crate::editor::Editor;

pub struct Tabs {
    editors: Vec<Editor>,
    active: usize,
    config: AppConfig,
}

impl Tabs {
    pub fn new() -> Self {
        Self::with_config(AppConfig::load())
    }

    /// Crea la colección con una configuración ya cargada; las pestañas nuevas
    /// reutilizan esa misma instancia sin volver a leer el archivo TOML.
    pub fn with_config(config: AppConfig) -> Self {
        Tabs {
            editors: vec![Editor::with_config(&config)],
            active: 0,
            config,
        }
    }

    pub fn current(&self) -> &Editor {
        &self.editors[self.active]
    }

    pub fn current_mut(&mut self) -> &mut Editor {
        &mut self.editors[self.active]
    }

    pub fn new_tab(&mut self) {
        self.editors.push(Editor::with_config(&self.config));
        self.active = self.editors.len() - 1;
    }

    /// Cierra la pestaña activa. Devuelve true si no quedan pestañas
    /// (el programa debería salir).
    pub fn close_current(&mut self) -> bool {
        self.editors.remove(self.active);
        if self.editors.is_empty() {
            return true;
        }
        if self.active >= self.editors.len() {
            self.active = self.editors.len() - 1;
        }
        false
    }

    pub fn next_tab(&mut self) {
        self.active = (self.active + 1) % self.editors.len();
    }

    pub fn previous_tab(&mut self) {
        self.active = (self.active + self.editors.len() - 1) % self.editors.len();
    }

    /// (etiqueta, es_activa, tiene_cambios_sin_guardar)
    pub fn labels(&self) -> Vec<(String, bool, bool)> {
        self.editors
            .iter()
            .enumerate()
            .map(|(idx, editor)| {
                let name = editor.filename.as_deref().unwrap_or("[Sin nombre]");
                (
                    format!("{}: {}", idx + 1, name),
                    idx == self.active,
                    editor.is_dirty(),
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_tabs_reuse_injected_config_instead_of_reloading() {
        let config = AppConfig {
            editor: crate::config::EditorConfig {
                tab_size: 8,
                show_line_numbers: false,
            },
            ..AppConfig::default()
        };
        let mut tabs = Tabs::with_config(config);

        assert_eq!(tabs.current().tab_size(), 8);
        assert!(!tabs.current().show_line_numbers());

        tabs.new_tab();
        tabs.new_tab();

        assert_eq!(tabs.labels().len(), 3);
        assert_eq!(tabs.current().tab_size(), 8);
        assert!(!tabs.current().show_line_numbers());

        tabs.previous_tab();
        assert_eq!(tabs.current().tab_size(), 8);
        assert!(!tabs.current().show_line_numbers());
    }
}
