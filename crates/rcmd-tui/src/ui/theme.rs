//! The look: the themes, the colour spec and the highlight rules, and
//! the syntax theme the editor and viewer take.

use super::*;

/// All colors in one place; selected from config (`theme = "mc" |
/// "dark"`) at startup or from the options form, read through [`th`].
#[derive(Clone, Copy)]
pub struct Theme {
    pub panel_bg: Color,
    pub panel_fg: Color,
    pub dir_fg: Color,
    pub exec_fg: Color,
    pub broken_fg: Color,
    pub header_fg: Color,
    pub mark_fg: Color,
    pub select_bg: Color,
    pub select_fg: Color,
    pub dialog_bg: Color,
    pub dialog_fg: Color,
    pub error_bg: Color,
    pub error_fg: Color,
    pub help_bg: Color,
    pub help_fg: Color,
    pub help_header_fg: Color,
    pub prompt_fg: Color,
    pub key_fg: Color,
    pub key_bg: Color,
    pub label_fg: Color,
    pub label_bg: Color,
    /// The menu bar and its dropdowns - mc's `[menu]`, which is its own
    /// surface rather than a dialog: white on cyan in mc's skin.
    pub menu_fg: Color,
    pub menu_bg: Color,
    /// The hotkey letter in a menu entry (mc's `menuhot`).
    pub menu_hot_fg: Color,
    pub menu_sel_fg: Color,
    pub menu_sel_bg: Color,
    /// Section headings and hotkey letters inside a dialog (mc's
    /// `dhotnormal` / `dtitle`): a colour that reads on `dialog_bg`,
    /// which the panel's `header_fg` was never chosen to do.
    pub dialog_hot_fg: Color,
}

/// A dialog's section heading: the "Layout" over the layout rows.
pub(super) fn head_style() -> Style {
    Style::new()
        .fg(th().dialog_hot_fg)
        .bg(th().dialog_bg)
        .add_modifier(Modifier::BOLD)
}

pub(super) fn mc_theme() -> Theme {
    Theme {
        panel_bg: Color::Blue,
        panel_fg: Color::Gray,
        dir_fg: Color::White,
        exec_fg: Color::LightGreen,
        broken_fg: Color::LightRed,
        header_fg: Color::Yellow,
        mark_fg: Color::Yellow,
        select_bg: Color::Cyan,
        select_fg: Color::Black,
        dialog_bg: Color::Gray,
        dialog_fg: Color::Black,
        error_bg: Color::Red,
        error_fg: Color::White,
        help_bg: Color::Cyan,
        help_fg: Color::Black,
        help_header_fg: Color::White,
        prompt_fg: Color::LightCyan,
        key_fg: Color::White,
        key_bg: Color::Black,
        label_fg: Color::Black,
        label_bg: Color::Cyan,
        menu_fg: Color::White,
        menu_bg: Color::Cyan,
        menu_hot_fg: Color::Yellow,
        menu_sel_fg: Color::White,
        menu_sel_bg: Color::Black,
        dialog_hot_fg: Color::Blue,
    }
}

/// mc's `-b`: no colour at all. Everything is the terminal's own
/// foreground and background, and the things that must stand out do it
/// with reverse video - which is what a monochrome terminal, or an
/// `ssh` into one, has always had. Marks and directories are bold
/// wherever they are drawn, so they survive this too.
pub(super) fn bw_theme() -> Theme {
    Theme {
        panel_bg: Color::Reset,
        panel_fg: Color::Reset,
        dir_fg: Color::Reset,
        exec_fg: Color::Reset,
        broken_fg: Color::Reset,
        header_fg: Color::Reset,
        mark_fg: Color::Reset,
        select_bg: Color::White,
        select_fg: Color::Black,
        dialog_bg: Color::Reset,
        dialog_fg: Color::Reset,
        error_bg: Color::White,
        error_fg: Color::Black,
        help_bg: Color::Reset,
        help_fg: Color::Reset,
        help_header_fg: Color::Reset,
        prompt_fg: Color::Reset,
        key_fg: Color::Black,
        key_bg: Color::White,
        label_fg: Color::Reset,
        label_bg: Color::Reset,
        menu_fg: Color::Reset,
        menu_bg: Color::Reset,
        menu_hot_fg: Color::Reset,
        menu_sel_fg: Color::Black,
        menu_sel_bg: Color::White,
        dialog_hot_fg: Color::Reset,
    }
}

/// Truecolor dark theme (One Dark-ish).
pub(super) fn dark_theme() -> Theme {
    Theme {
        panel_bg: Color::Rgb(0x1e, 0x22, 0x2a),
        panel_fg: Color::Rgb(0xc8, 0xcc, 0xd4),
        dir_fg: Color::Rgb(0x61, 0xaf, 0xef),
        exec_fg: Color::Rgb(0x98, 0xc3, 0x79),
        broken_fg: Color::Rgb(0xe0, 0x6c, 0x75),
        header_fg: Color::Rgb(0xe5, 0xc0, 0x7b),
        mark_fg: Color::Rgb(0xe5, 0xc0, 0x7b),
        select_bg: Color::Rgb(0x3e, 0x44, 0x51),
        select_fg: Color::Rgb(0xff, 0xff, 0xff),
        dialog_bg: Color::Rgb(0x2c, 0x31, 0x3a),
        dialog_fg: Color::Rgb(0xc8, 0xcc, 0xd4),
        error_bg: Color::Rgb(0xbe, 0x50, 0x46),
        error_fg: Color::Rgb(0xff, 0xff, 0xff),
        help_bg: Color::Rgb(0x2c, 0x31, 0x3a),
        help_fg: Color::Rgb(0xc8, 0xcc, 0xd4),
        help_header_fg: Color::Rgb(0x61, 0xaf, 0xef),
        prompt_fg: Color::Rgb(0x56, 0xb6, 0xc2),
        key_fg: Color::Rgb(0xff, 0xff, 0xff),
        key_bg: Color::Rgb(0x1e, 0x22, 0x2a),
        label_fg: Color::Rgb(0xc8, 0xcc, 0xd4),
        label_bg: Color::Rgb(0x3e, 0x44, 0x51),
        menu_fg: Color::Rgb(0xc8, 0xcc, 0xd4),
        menu_bg: Color::Rgb(0x2c, 0x31, 0x3a),
        menu_hot_fg: Color::Rgb(0xe5, 0xc0, 0x7b),
        menu_sel_fg: Color::Rgb(0xff, 0xff, 0xff),
        menu_sel_bg: Color::Rgb(0x3e, 0x44, 0x51),
        dialog_hot_fg: Color::Rgb(0x61, 0xaf, 0xef),
    }
}

/// What a `[[highlight]]` rule looks at: what the entry is called, or
/// what it is.
enum Matcher {
    /// The same mask list the select and filter dialogs take, so
    /// `match = "*.c,*.h|*_test.*"` says here what it says there.
    Masks(rcmd_core::pattern::Masks),
    Kind(HighlightKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HighlightKind {
    Dir,
    LinkDir,
    Exe,
    Link,
    Broken,
    File,
}

/// A `[[highlight]]` rule with its glob compiled and its colour parsed.
pub(super) struct Rule {
    matcher: Matcher,
    pub(super) color: Color,
    pub(super) bold: Option<bool>,
}

impl Rule {
    // the glob is matched against the name read as UTF-8 rather than
    // through the panel's codepage: a highlight rule is an extension
    // pattern, and those are ASCII whatever the rest of the name is
    pub(super) fn matches(&self, entry: &Entry) -> bool {
        match &self.matcher {
            Matcher::Masks(masks) => masks.matches(&entry.name.to_string_lossy()),
            Matcher::Kind(kind) => *kind == entry_kind(entry),
        }
    }
}

fn entry_kind(entry: &Entry) -> HighlightKind {
    match entry.kind {
        EntryKind::Dir => HighlightKind::Dir,
        EntryKind::SymlinkDir => HighlightKind::LinkDir,
        EntryKind::SymlinkFile => HighlightKind::Link,
        EntryKind::SymlinkBroken => HighlightKind::Broken,
        EntryKind::File if entry.is_executable() => HighlightKind::Exe,
        EntryKind::File => HighlightKind::File,
    }
}

pub(super) static HIGHLIGHT: std::sync::RwLock<Vec<Rule>> = std::sync::RwLock::new(Vec::new());

/// Compile `[[highlight]]`; returns a warning per rule that could not be
/// understood. A bad rule is dropped, never fatal - a colour typo should
/// cost that one rule, not the listing.
pub fn init_highlight(rules: &[crate::config::HighlightRule]) -> Vec<String> {
    let (compiled, warnings) = compile_highlight(rules);
    *HIGHLIGHT
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = compiled;
    warnings
}

pub(super) fn compile_highlight(
    rules: &[crate::config::HighlightRule],
) -> (Vec<Rule>, Vec<String>) {
    let mut warnings = Vec::new();
    let mut compiled = Vec::new();
    for rule in rules {
        let matcher = match (&rule.pattern, &rule.kind) {
            (Some(_), Some(_)) => {
                warnings.push("highlight: rule has both match and type".into());
                continue;
            }
            (Some(pattern), None) => {
                Matcher::Masks(rcmd_core::pattern::Masks::parse(pattern, false))
            }
            (None, Some(kind)) => match parse_kind(kind) {
                Some(kind) => Matcher::Kind(kind),
                None => {
                    warnings.push(format!("highlight: unknown type '{kind}'"));
                    continue;
                }
            },
            (None, None) => {
                warnings.push("highlight: rule has neither match nor type".into());
                continue;
            }
        };
        match parse_color(&rule.color) {
            Some(color) => compiled.push(Rule {
                matcher,
                color,
                bold: rule.bold,
            }),
            None => warnings.push(format!("highlight: unknown colour '{}'", rule.color)),
        }
    }
    (compiled, warnings)
}

fn parse_kind(name: &str) -> Option<HighlightKind> {
    Some(match name {
        "dir" => HighlightKind::Dir,
        "linkdir" => HighlightKind::LinkDir,
        "exe" => HighlightKind::Exe,
        "link" => HighlightKind::Link,
        "broken" => HighlightKind::Broken,
        "file" => HighlightKind::File,
        _ => return None,
    })
}

/// MC's colour names (its skin files use these), `#rrggbb`, or
/// `default` for the terminal's own foreground.
pub fn parse_color(name: &str) -> Option<Color> {
    if let Some(hex) = name.strip_prefix('#')
        && hex.len() == 6
        && let Ok(rgb) = u32::from_str_radix(hex, 16)
    {
        return Some(Color::Rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8));
    }
    // mc spells the bright half "bright*"; "light*" is accepted too,
    // because that is what everything else calls them - except
    // "lightgray", which is a colour of mc's own
    let owned;
    let name = match name.strip_prefix("light") {
        Some("gray" | "grey") => "lightgray",
        Some(rest) => {
            owned = format!("bright{rest}");
            owned.as_str()
        }
        None => name,
    };
    // mc's skins also name the 256-colour cube: colorN, rgbRGB (three
    // digits 0-5) and grayN
    if let Some(n) = name.strip_prefix("color")
        && let Ok(n) = n.parse::<u8>()
    {
        return Some(Color::Indexed(n));
    }
    if let Some(digits) = name.strip_prefix("rgb")
        && digits.len() == 3
        && let Some(cube) = digits
            .chars()
            .map(|c| c.to_digit(6))
            .collect::<Option<Vec<_>>>()
    {
        let index = 16 + 36 * cube[0] + 6 * cube[1] + cube[2];
        return Some(Color::Indexed(index as u8));
    }
    if let Some(n) = name.strip_prefix("gray")
        && let Ok(n) = n.parse::<u8>()
        && n < 24
    {
        return Some(Color::Indexed(232 + n));
    }
    Some(match name {
        "default" => Color::Reset,
        "black" => Color::Black,
        // mc's gray is bright black, and its lightgray is the plain one
        "gray" | "grey" => Color::DarkGray,
        "lightgray" | "lightgrey" => Color::Gray,
        "white" => Color::White,
        "red" => Color::Red,
        "brightred" => Color::LightRed,
        "green" => Color::Green,
        "brightgreen" => Color::LightGreen,
        "brown" => Color::Yellow,
        "yellow" | "brightyellow" => Color::LightYellow,
        "blue" => Color::Blue,
        "brightblue" => Color::LightBlue,
        "magenta" => Color::Magenta,
        "brightmagenta" => Color::LightMagenta,
        "cyan" => Color::Cyan,
        "brightcyan" => Color::LightCyan,
        _ => return None,
    })
}

static THEME: std::sync::RwLock<Option<Theme>> = std::sync::RwLock::new(None);
static SPEC: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

/// Install the theme; returns a warning for unknown names. Called at
/// startup and again when the options form switches themes - which is
/// why a `-C` spec is kept and laid over the new theme as well: it was
/// asked for on the command line, and a theme switch is not a retraction.
pub fn init_theme(name: &str) -> Option<String> {
    let (mut theme, warning) = match builtin(name) {
        Some(theme) => (theme, None),
        None => load_theme_file(name),
    };
    let spec = SPEC
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(spec) = spec {
        apply_color_spec(&spec, &mut theme);
    }
    *THEME
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(theme);
    // "auto" follows the theme, so a new theme can mean new syntax colours
    let syntax = apply_syntax_theme();
    match (warning, syntax) {
        (Some(a), Some(b)) => Some(format!("{a}; {b}")),
        (a, b) => a.or(b),
    }
}

/// `syntax_theme` as configured; empty until set, which is "auto".
static SYNTAX_THEME: std::sync::RwLock<String> = std::sync::RwLock::new(String::new());

/// Choose the colours syntax is drawn in (`syntax_theme`); returns a
/// warning for one that cannot be had, and the colours stay as they
/// were.
pub fn set_syntax_theme(choice: &str) -> Option<String> {
    *SYNTAX_THEME
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = choice.to_string();
    apply_syntax_theme()
}

fn apply_syntax_theme() -> Option<String> {
    let choice = SYNTAX_THEME
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let name = match choice.as_str() {
        "" | "auto" => auto_syntax_theme(&th()).map(str::to_string),
        "none" => None,
        name => Some(name.to_string()),
    };
    rcmd_edit::set_syntax_theme(name.as_deref())
        .err()
        .map(|err| format!("syntax_theme: {err}"))
}

/// The syntax theme that reads on this theme's background: none on
/// `bw`, which has no colour to give, a light one on a light panel,
/// and the dark one everywhere else.
pub(super) fn auto_syntax_theme(theme: &Theme) -> Option<&'static str> {
    if theme.panel_bg == Color::Reset && theme.panel_fg == Color::Reset {
        return None;
    }
    Some(match is_light(theme.panel_bg) {
        true => "InspiredGitHub",
        false => "base16-eighties.dark",
    })
}

/// Whether text is dark on this background, by its luminance. A named
/// colour is judged by what terminals usually make of it, and the
/// terminal's own default is taken to be dark, as most are.
pub(super) fn is_light(color: Color) -> bool {
    let (r, g, b) = match color {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::White | Color::Gray => return true,
        Color::LightYellow | Color::LightCyan | Color::LightGreen => return true,
        // the 6x6x6 cube, then the gray ramp
        Color::Indexed(n @ 16..=231) => {
            let step = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            let n = n - 16;
            (step(n / 36), step(n / 6 % 6), step(n % 6))
        }
        Color::Indexed(n @ 232..=255) => {
            let v = 8 + (n - 232) * 10;
            (v, v, v)
        }
        Color::Indexed(7 | 15) => return true,
        _ => return false,
    };
    0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b) > 140.0
}

fn builtin(name: &str) -> Option<Theme> {
    Some(match name {
        "mc" => mc_theme(),
        "dark" => dark_theme(),
        "bw" => bw_theme(),
        _ => return None,
    })
}

/// A theme that is not built in is a file - rcmd's own TOML or an mc
/// skin, whichever [`crate::theme`] finds under the name. A theme that
/// cannot be read is a warning and the mc palette, never a refusal to
/// start: nobody should lose their file manager to a colour typo.
fn load_theme_file(name: &str) -> (Theme, Option<String>) {
    let Some(path) = crate::theme::find(name) else {
        return (
            mc_theme(),
            Some(format!("unknown theme '{name}', using mc")),
        );
    };
    let loaded = match crate::theme::load(&path) {
        Ok(loaded) => loaded,
        Err(err) => return (mc_theme(), Some(format!("theme {name}: {err}"))),
    };
    let mut warnings = loaded.warnings;
    let mut theme = builtin(&loaded.base).unwrap_or_else(|| {
        warnings.push(format!("unknown base '{}'", loaded.base));
        mc_theme()
    });
    for (field, value) in &loaded.fields {
        match parse_color(value) {
            None => warnings.push(format!("unknown colour '{value}'")),
            Some(color) if !set_field(&mut theme, field, color) => {
                warnings.push(format!("no field '{field}'"));
            }
            Some(_) => {}
        }
    }
    let warning = (!warnings.is_empty()).then(|| format!("theme {name}: {}", warnings.join(", ")));
    (theme, warning)
}

/// Set one field by its rcmd name; false = there is no such field.
/// The names are the struct's own, which is what a theme file writes.
fn set_field(theme: &mut Theme, name: &str, color: Color) -> bool {
    match name {
        "panel_bg" => theme.panel_bg = color,
        "panel_fg" => theme.panel_fg = color,
        "dir_fg" => theme.dir_fg = color,
        "exec_fg" => theme.exec_fg = color,
        "broken_fg" => theme.broken_fg = color,
        "header_fg" => theme.header_fg = color,
        "mark_fg" => theme.mark_fg = color,
        "select_bg" => theme.select_bg = color,
        "select_fg" => theme.select_fg = color,
        "dialog_bg" => theme.dialog_bg = color,
        "dialog_fg" => theme.dialog_fg = color,
        "error_bg" => theme.error_bg = color,
        "error_fg" => theme.error_fg = color,
        "help_bg" => theme.help_bg = color,
        "help_fg" => theme.help_fg = color,
        "help_header_fg" => theme.help_header_fg = color,
        "prompt_fg" => theme.prompt_fg = color,
        "key_fg" => theme.key_fg = color,
        "key_bg" => theme.key_bg = color,
        "label_fg" => theme.label_fg = color,
        "label_bg" => theme.label_bg = color,
        "menu_fg" => theme.menu_fg = color,
        "menu_bg" => theme.menu_bg = color,
        "menu_hot_fg" => theme.menu_hot_fg = color,
        "menu_sel_fg" => theme.menu_sel_fg = color,
        "menu_sel_bg" => theme.menu_sel_bg = color,
        "dialog_hot_fg" => theme.dialog_hot_fg = color,
        _ => return false,
    }
    true
}

/// mc's `-C keyword=fg,bg:...`: colours named one at a time on the
/// command line, laid over whatever theme is installed. Keywords mc has
/// and rcmd has nowhere to put are reported together rather than one
/// complaint per word - a spec pasted out of an old `.bashrc` carries a
/// lot of them.
pub fn set_color_spec(spec: &str) -> Vec<String> {
    *SPEC
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(spec.to_string());
    let mut theme = th();
    let warnings = apply_color_spec(spec, &mut theme);
    *THEME
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(theme);
    warnings
}

fn apply_color_spec(spec: &str, theme: &mut Theme) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut unmapped: Vec<&str> = Vec::new();
    for item in spec.split(':').map(str::trim).filter(|s| !s.is_empty()) {
        let Some((keyword, colors)) = item.split_once('=') else {
            warnings.push(format!("colors: '{item}' is not keyword=fg,bg"));
            continue;
        };
        let mut fields = colors.split(',').map(str::trim);
        let mut color = |warnings: &mut Vec<String>| match fields.next() {
            None | Some("") => None,
            Some(name) => match parse_color(name) {
                Some(color) => Some(color),
                None => {
                    warnings.push(format!("colors: unknown colour '{name}'"));
                    None
                }
            },
        };
        let fg = color(&mut warnings);
        let bg = color(&mut warnings);
        // mc's third field is an attribute list (bold, underline); rcmd
        // decides those per element, so it is read and dropped
        let pair = |theme_fg: &mut Color, theme_bg: &mut Color| {
            if let Some(fg) = fg {
                *theme_fg = fg;
            }
            if let Some(bg) = bg {
                *theme_bg = bg;
            }
        };
        let only = |theme_fg: &mut Color| {
            if let Some(fg) = fg {
                *theme_fg = fg;
            }
        };
        match keyword.trim() {
            "normal" => pair(&mut theme.panel_fg, &mut theme.panel_bg),
            "selected" => pair(&mut theme.select_fg, &mut theme.select_bg),
            "errors" => pair(&mut theme.error_fg, &mut theme.error_bg),
            "dnormal" => pair(&mut theme.dialog_fg, &mut theme.dialog_bg),
            "helpnormal" => pair(&mut theme.help_fg, &mut theme.help_bg),
            "marked" => only(&mut theme.mark_fg),
            "directory" => only(&mut theme.dir_fg),
            "executable" => only(&mut theme.exec_fg),
            "stalelink" => only(&mut theme.broken_fg),
            "header" => only(&mut theme.header_fg),
            "input" => only(&mut theme.prompt_fg),
            "helpbold" => only(&mut theme.help_header_fg),
            other => unmapped.push(other),
        }
    }
    if !unmapped.is_empty() {
        warnings.push(format!(
            "colors: no rcmd equivalent for {}",
            unmapped.join(", ")
        ));
    }
    warnings
}

pub(super) fn th() -> Theme {
    THEME
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .unwrap_or_else(mc_theme)
}
