//! The window's own settings: the font and its size, and the menus'.
//!
//! `config.toml` is the user's and read-only, as it is for the terminal
//! build; the window reads a `[window]` table of it that `rcmd_tui`'s
//! `Config` does not know and so ignores. What the Font dialog and the
//! Ctrl+= / Ctrl+- keys change goes to `window.toml` beside rcmd's
//! `state.toml`, sparse and overlaid at load, the same layering as
//! the rest of rcmd: defaults < `config.toml` < the state file <
//! `$RCMD_EGUI_FONT` and `--font-size` for the one session.

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Big enough to read on a HiDPI screen, small enough for two panels.
pub const DEFAULT_FONT_SIZE: f32 = 14.0;

/// Every field optional: `None` = "not set here", so the layer below
/// decides.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Window {
    /// A family name ("DejaVu Sans Mono") looked up among the system
    /// fonts, or a path to a `.ttf`/`.otf`. Empty means the built-in
    /// search: DejaVu, Liberation, Menlo, Consolas, whichever is there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    /// Point size of the grid font.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    /// Point size of the menu bar and its dropdowns, which are egui's
    /// own text and not the grid's; unset is egui's size.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub menu_font_size: Option<f32>,
}

impl Window {
    /// This layer with `over` on top: whatever `over` sets wins.
    pub fn overlaid(&self, over: &Window) -> Window {
        Window {
            font: over.font.clone().or_else(|| self.font.clone()),
            font_size: over.font_size.or(self.font_size),
            menu_font_size: over.menu_font_size.or(self.menu_font_size),
        }
    }

    pub fn size(&self) -> f32 {
        self.font_size.unwrap_or(DEFAULT_FONT_SIZE)
    }
}

/// The `[window]` table of `config.toml`, the rest of the file skipped.
#[derive(Default, Deserialize)]
#[serde(default)]
struct ConfigFile {
    window: Window,
}

/// `[window]` from the config file, with the state file's values on
/// top. Neither being there is fine; either being unreadable is a
/// warning, never a refusal to start.
pub fn load() -> (Window, Window, Vec<String>) {
    let mut warnings = Vec::new();
    let config =
        match rcmd_tui::config::config_path().and_then(|path| std::fs::read_to_string(path).ok()) {
            Some(text) => match parse_config(&text) {
                Ok(window) => window,
                Err(err) => {
                    warnings.push(format!("config [window]: {err}"));
                    Window::default()
                }
            },
            None => Window::default(),
        };
    let state = match state_path().and_then(|path| std::fs::read_to_string(path).ok()) {
        Some(text) => match toml::from_str::<Window>(&text) {
            Ok(window) => window,
            Err(err) => {
                let first = err.to_string().lines().next().unwrap_or("").to_string();
                warnings.push(format!("window state: {first}"));
                Window::default()
            }
        },
        None => Window::default(),
    };
    (config, state, warnings)
}

fn parse_config(text: &str) -> Result<Window, String> {
    toml::from_str::<ConfigFile>(text)
        .map(|file| file.window)
        .map_err(|err| err.to_string().lines().next().unwrap_or("").to_string())
}

/// `window.toml` beside rcmd's `state.toml`.
pub fn state_path() -> Option<PathBuf> {
    rcmd_tui::state::state_path().map(|path| path.with_file_name("window.toml"))
}

/// Write the state file: read-modify-write against what is on disk, so
/// a second window's save is not lost under this one's.
pub fn save(f: impl FnOnce(&mut Window)) -> Result<()> {
    match state_path() {
        Some(path) => save_at(&path, f),
        None => Ok(()),
    }
}

/// [`save`] to a file of the caller's choosing. A file that is there but
/// cannot be read or parsed is left as it is rather than replaced by
/// the defaults, and the file is written whole or not at all - as
/// rcmd's own `state.toml` is.
fn save_at(path: &Path, f: impl FnOnce(&mut Window)) -> Result<()> {
    let mut state: Window = match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).map_err(|err| {
            let first = err.to_string().lines().next().unwrap_or("").to_string();
            anyhow::anyhow!("{} left as it is: {first}", path.display())
        })?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Window::default(),
        Err(err) => anyhow::bail!("{} left as it is: {err}", path.display()),
    };
    f(&mut state);
    rcmd_tui::state::write_whole(path, &toml::to_string_pretty(&state)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_table_is_read_and_the_rest_of_the_file_is_not_its_business() {
        let text = "theme = \"dark\"\nshow_hidden = true\n\n[window]\nfont = \"DejaVu Sans Mono\"\nfont_size = 16\nmenu_font_size = 20\n\n[[hotlist]]\nname = \"x\"\npath = \"/\"\n";
        let window = parse_config(text).unwrap();
        assert_eq!(window.font.as_deref(), Some("DejaVu Sans Mono"));
        assert_eq!(window.size(), 16.0);
        assert_eq!(window.menu_font_size, Some(20.0));
        // no table at all is the default, not an error
        assert_eq!(parse_config("theme = \"mc\"\n").unwrap(), Window::default());
        assert!(parse_config("[window]\nfont_size = \"big\"\n").is_err());
    }

    #[test]
    fn the_state_wins_only_where_it_says_something() {
        let config = Window {
            font: Some("Liberation Mono".into()),
            font_size: Some(12.0),
            menu_font_size: Some(16.0),
        };
        let state = Window {
            font: None,
            font_size: Some(18.0),
            menu_font_size: None,
        };
        let effective = config.overlaid(&state);
        assert_eq!(effective.font.as_deref(), Some("Liberation Mono"));
        assert_eq!(effective.size(), 18.0);
        assert_eq!(effective.menu_font_size, Some(16.0));
        assert_eq!(Window::default().size(), DEFAULT_FONT_SIZE);
    }

    #[test]
    fn a_window_file_that_does_not_parse_is_not_saved_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window.toml");
        std::fs::write(&path, "font_size = [\n").unwrap();
        assert!(save_at(&path, |w| w.font_size = Some(20.0)).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "font_size = [\n");
        // and a missing one is made
        let fresh = dir.path().join("new/window.toml");
        save_at(&fresh, |w| w.font_size = Some(20.0)).unwrap();
        assert!(
            std::fs::read_to_string(&fresh)
                .unwrap()
                .contains("font_size = 20")
        );
    }

    #[test]
    fn the_state_file_is_sparse() {
        let state = Window {
            font: None,
            font_size: Some(15.0),
            menu_font_size: None,
        };
        let text = toml::to_string_pretty(&state).unwrap();
        assert!(!text.contains("font ="), "{text}");
        assert!(!text.contains("menu_font_size"), "{text}");
        assert!(text.contains("font_size = 15"), "{text}");
    }
}
