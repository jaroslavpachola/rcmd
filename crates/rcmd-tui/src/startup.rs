//! What both front ends set up before the first frame, from the config
//! and the command line: the look of things, which lives in statics the
//! drawing code reads.

use crate::config::Config;
use crate::ui;

/// The theme by name, then the colour spec over it; the time formats
/// and units; the editor's own syntax files beside the config, and the
/// syntax theme, which may be a file among them. The answer is what went
/// wrong, for the status line. The editor's look - the tab size, white
/// space, the margin - is `App::new`'s, which sets it from the same
/// config.
pub fn apply_looks(config: &Config, theme: &str, colors: Option<&str>) -> Vec<String> {
    let mut warnings: Vec<String> = ui::init_theme(theme).into_iter().collect();
    if let Some(spec) = colors {
        warnings.extend(ui::set_color_spec(spec));
    }
    ui::set_formats(
        &config.time_format,
        &config.time_format_old,
        config.si_units,
    );
    if let Some(path) = crate::config::config_path()
        && let Some(dir) = path.parent()
    {
        rcmd_edit::set_user_syntax_dir(dir.join("syntax"));
    }
    // after the directory: a theme may be a file in it
    warnings.extend(ui::set_syntax_theme(&config.syntax_theme));
    warnings
}

/// `-l FILE`: the remote panels' dialogue - FTP, fish - logged to FILE.
/// The answer is why it cannot be, for the status line.
pub fn open_vfs_log(path: &std::path::Path) -> Option<String> {
    rcmd_core::vfslog::open(path)
        .err()
        .map(|err| format!("cannot write {}: {err}", path.display()))
}
