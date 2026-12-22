use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use rcmd_tui::app::Startup;
use rcmd_tui::{app, config, mcimport, remote, signals, state};

struct Args {
    printwd: Option<PathBuf>,
    /// `--remote CMD...`: hand the rest of the line to a running
    /// instance and exit.
    remote: Option<String>,
    /// `--to PID`: which instance, when there is more than one.
    remote_to: Option<u32>,
    dirs: Vec<PathBuf>,
    /// --import-mc [DIR]: print an rcmd config fragment built from mc's
    /// files instead of starting the UI.
    import_mc: Option<Option<PathBuf>>,
    /// The personality: panels, or one of mc's editor/viewer/diff modes.
    startup: Startup,
    over: Overrides,
}

/// The flags that say the config file is wrong for this one run - mc's
/// `-b -c -C -S -d -u -U -l`. All `None` means the config stands.
#[derive(Default)]
struct Overrides {
    /// `-S NAME`: the theme (mc calls it a skin).
    theme: Option<String>,
    /// `-b` / `-c`: false = black and white, true = colour.
    color: Option<bool>,
    /// `-C SPEC`: mc's `keyword=fg,bg:...`.
    colors: Option<String>,
    /// `-d`: no mouse.
    mouse: Option<bool>,
    /// `-u` / `-U`: subshell off / on.
    subshell: Option<bool>,
    /// `-l FILE`: log the FTP/fish dialogue there.
    ftplog: Option<PathBuf>,
}

fn main() -> Result<()> {
    let mut args = parse_args()?;
    // `cmd | rcview -`: what the pipe says, read before the terminal is
    // taken over - the keys come from /dev/tty, as they do for less
    if let Startup::View(file) = &args.startup
        && file.as_os_str() == "-"
    {
        args.startup = Startup::View(read_stdin()?);
    }
    if let Some(line) = &args.remote {
        return remote::send(args.remote_to, line);
    }
    if let Some(dir) = &args.import_mc {
        return import_mc(dir.clone());
    }
    let (mut cfg, load_warning) = config::load();
    let mut warnings: Vec<String> = load_warning.into_iter().collect();
    if let Some(mouse) = args.over.mouse {
        cfg.mouse = mouse;
    }
    if let Some(subshell) = args.over.subshell {
        cfg.subshell = subshell;
    }
    let theme = match (args.over.theme.clone(), args.over.color) {
        // -b wins over -S: it is what you type when the colours are
        // not arriving at all, and a skin is still colours
        (_, Some(false)) => "bw".to_string(),
        (Some(name), _) => name,
        // -c against a black-and-white config means "colour, please"
        (None, Some(true)) if cfg.theme == "bw" => "mc".to_string(),
        (None, _) => cfg.theme.clone(),
    };
    warnings.extend(rcmd_tui::startup::apply_looks(
        &cfg,
        &theme,
        args.over.colors.as_deref(),
    ));
    if let Some(path) = &args.over.ftplog {
        warnings.extend(rcmd_tui::startup::open_vfs_log(path));
    }
    let mouse = cfg.mouse;
    let title = cfg.terminal_title;
    signals::install();
    let mut terminal = ratatui::init();
    // ratatui's panic hook leaves raw mode and the alternate screen; the
    // modes turned on below are ours to turn off, or a panic hands the
    // shell a terminal still reporting the mouse and the kitty keys
    let restore = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        release_terminal(title);
        restore(info);
    }));
    // keep the title the terminal had, to put back on the way out (the
    // xterm title stack: CSI 22 t pushes, CSI 23 t pops)
    if cfg.terminal_title {
        print!("\x1b[22;0t");
    }
    if mouse {
        app::set_mouse_capture(true);
    }
    app::set_bracketed_paste(true);
    if cfg.kitty_keyboard {
        app::start_kitty_keys();
    }
    let mut notes = Vec::new();
    let result = run(args, cfg, warnings, &mut terminal, &mut notes);
    // after run(): the App, and the subshell in it, are gone by now
    rcmd_tui::scratch::cleanup();
    release_terminal(title);
    // not ratatui::restore(): that prints its failure, and printing to a
    // terminal that has closed is a panic
    let _ = ratatui::try_restore();
    for note in notes {
        say(&note);
    }
    signals::pass_on();
    result
}

/// A line on stderr - which may be a terminal that has closed, where
/// `eprintln!` would panic.
fn say(note: &str) {
    let _ = writeln!(std::io::stderr(), "rcmd: {note}");
}

/// Turn off what main turned on, and put the title back.
fn release_terminal(title: bool) {
    // Unconditional: the options form can turn the mouse on mid-session
    // (disabling an inactive capture is a harmless escape sequence).
    app::set_mouse_capture(false);
    app::set_bracketed_paste(false);
    app::set_keyboard_protocol(false);
    // not print!, which panics when the terminal has closed; flushed,
    // as a process that ends by a signal flushes nothing
    let mut out = std::io::stdout();
    if title {
        let _ = out.write_all(b"\x1b[23;0t");
    }
    let _ = out.flush();
}

fn run(
    args: Args,
    cfg: config::Config,
    warnings: Vec<String>,
    terminal: &mut ratatui::DefaultTerminal,
    notes: &mut Vec<String>,
) -> Result<()> {
    let mut app = app::App::new(&args.dirs, cfg, warnings, &args.startup)?;
    app.open_startup(args.startup)?;
    if let Some(warning) = app.serve_remote() {
        app.status = Some(format!(" {warning} "));
    }
    let result = app.run(terminal);
    // before the uploads below: whoever sent a SIGTERM may not wait for
    // a slow server
    if let Err(err) = state::save_session(&app) {
        notes.push(format!("could not save state: {err}"));
    }

    if let Some(path) = &args.printwd {
        let cwd = &app.panels[app.active].cwd;
        let _ = std::fs::write(path, cwd.as_os_str().as_encoded_bytes());
    }

    // a way out that skipped quit_now (an error, a lost terminal, a
    // signal) still owes the servers their edits
    app.finish_remote_edits();
    notes.extend(app.take_exit_notes());
    result
}

/// `rcmd --import-mc [DIR]`: convert mc's menu / mc.ext / keymap files
/// into an rcmd config fragment on stdout. Never writes config.toml -
/// that file is the user's, so the conversion is theirs to paste.
fn import_mc(dir: Option<PathBuf>) -> Result<()> {
    let dir = match dir.or_else(mcimport::default_dir) {
        Some(dir) => dir,
        None => anyhow::bail!("cannot locate mc's config directory (pass it explicitly)"),
    };
    if !dir.is_dir() {
        anyhow::bail!("{} is not a directory", dir.display());
    }
    let imported = mcimport::import_dir(&dir);
    print!("{}", mcimport::to_toml(&imported));
    for warning in &imported.warnings {
        eprintln!("rcmd: {warning}");
    }
    eprintln!(
        "rcmd: imported {} command(s), {} opener(s), {} view filter(s), {} key(s) from {}",
        imported.commands.len(),
        imported.open.len(),
        imported.view.len(),
        imported.keys.len(),
        dir.display()
    );
    Ok(())
}

/// What the binary was called: mc ships `mcedit`, `mcview` and `mcdiff`
/// as links to itself and reads argv[0] to decide what it is. rcmd does
/// the same, and answers to mc's names too - somebody's muscle memory
/// is already typing them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Alias {
    None,
    Edit,
    View,
    Diff,
}

fn alias_of(argv0: &Path) -> Alias {
    let name = argv0
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match name.trim_start_matches("rc").trim_start_matches("mc") {
        "edit" => Alias::Edit,
        "view" => Alias::View,
        "diff" => Alias::Diff,
        _ => Alias::None,
    }
}

fn parse_args() -> Result<Args> {
    let mut it = std::env::args_os();
    let alias = alias_of(Path::new(&it.next().unwrap_or_default()));
    let mut printwd = None;
    let mut remote = None;
    let mut remote_to = None;
    let mut import_mc = None;
    let mut over = Overrides::default();
    let mut edit: Vec<PathBuf> = Vec::new();
    let mut view: Option<PathBuf> = None;
    let mut free = Vec::new();
    while let Some(arg) = it.next() {
        let mut next = |flag: &str| -> Result<PathBuf> {
            it.next()
                .map(PathBuf::from)
                .with_context(|| format!("{flag} requires a file argument"))
        };
        match arg.to_str() {
            Some("-P" | "--printwd") => printwd = Some(next("-P")?),
            // the rest of the line is the command: `--remote prompt
            // "Your name?"` as well as `--remote 'cd /tmp'`
            Some("--remote") => {
                let words: Vec<String> = it
                    .by_ref()
                    .map(|w| w.to_string_lossy().into_owned())
                    .collect();
                anyhow::ensure!(!words.is_empty(), "--remote requires a command");
                remote = Some(words.join(" "));
            }
            Some("--to") => {
                remote_to = Some(
                    next("--to")?
                        .to_string_lossy()
                        .parse()
                        .context("--to takes a process id")?,
                );
            }
            Some("-e" | "--edit") => edit.push(next("-e")?),
            Some("-v" | "--view") => view = Some(next("-v")?),
            Some("-l" | "--ftplog") => over.ftplog = Some(next("-l")?),
            Some("-S" | "--skin") => {
                over.theme = Some(next("-S")?.to_string_lossy().into_owned());
            }
            Some("-C" | "--colors") => {
                over.colors = Some(next("-C")?.to_string_lossy().into_owned());
            }
            Some("-b" | "--nocolor") => over.color = Some(false),
            Some("-c" | "--color") => over.color = Some(true),
            Some("-d" | "--nomouse") => over.mouse = Some(false),
            Some("-u" | "--nosubshell") => over.subshell = Some(false),
            Some("-U" | "--subshell") => over.subshell = Some(true),
            Some("--import-mc") => {
                // an optional directory argument, but not the next flag
                let next = it.next();
                import_mc = Some(next.map(PathBuf::from));
            }
            Some("-h" | "--help") => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            Some("-V" | "--version") => {
                println!("rcmd {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            Some("--print-config") => {
                print!("{}", config::print_config());
                std::process::exit(0);
            }
            Some(flag) if flag.starts_with('-') && flag != "-" => {
                anyhow::bail!("unknown option: {flag}")
            }
            _ => free.push(PathBuf::from(arg)),
        }
    }
    // argv[0] decides what the free arguments are: files to rcedit and
    // its cousins, starting directories to rcmd
    let (startup, dirs) = match alias {
        Alias::Edit => (
            Startup::Edit(take_files(&mut free, "rcedit", 0)?),
            Vec::new(),
        ),
        Alias::View => (
            Startup::View(one(take_files(&mut free, "rcview", 1)?)),
            Vec::new(),
        ),
        Alias::Diff => {
            let files = take_files(&mut free, "rcdiff", 2)?;
            (
                Startup::Diff(files[0].clone(), files[1].clone()),
                Vec::new(),
            )
        }
        Alias::None if !edit.is_empty() => (Startup::Edit(edit), free),
        Alias::None => match view {
            Some(file) => (Startup::View(file), free),
            None => (Startup::Panels, free),
        },
    };
    Ok(Args {
        printwd,
        remote,
        remote_to,
        dirs,
        import_mc,
        startup,
        over,
    })
}

/// The files an alias was invoked on, checked for how many it needs.
fn take_files(free: &mut Vec<PathBuf>, name: &str, want: usize) -> Result<Vec<PathBuf>> {
    let files = std::mem::take(free);
    match want {
        0 if files.is_empty() => anyhow::bail!("{name}: no file to open"),
        0 => Ok(files),
        n if files.len() == n => Ok(files),
        1 => anyhow::bail!("{name}: expects one file"),
        n => anyhow::bail!("{name}: expects {n} files"),
    }
}

fn one(files: Vec<PathBuf>) -> PathBuf {
    files.into_iter().next().unwrap_or_default()
}

const USAGE: &str = "\
usage: rcmd [OPTIONS] [DIR1 [DIR2]]
       rcedit FILE...    rcview FILE    rcdiff FILE1 FILE2
       rcmd --import-mc [MC_CONFIG_DIR]

  -e, --edit FILE     start in the editor on FILE (repeatable)
  -v, --view FILE     start in the viewer on FILE (- reads standard input)
  -P, --printwd FILE  write the last active directory to FILE on exit
  -S, --skin NAME     theme: mc, dark, bw
  -b, --nocolor       black and white
  -c, --color         colour (the default)
  -C, --colors SPEC   mc colour spec: keyword=fg,bg:keyword=fg,bg
  -d, --nomouse       no mouse
  -u, --nosubshell    no persistent subshell
  -U, --subshell      persistent subshell
  -l, --ftplog FILE   log the FTP/fish dialogue to FILE
      --remote CMD... hand the rest of the line to a running rcmd and exit
                      (--to PID before it, where several are running)
      --to PID        which one, when several are running
      --print-config  print every setting at its default, commented,
                      as a config.toml to start from
  -V, --version       print the version
  -h, --help          this text
  --import-mc [DIR]   print an rcmd config built from mc's menu,
                      mc.ext and keymap files (default ~/.config/mc)

DIR1/DIR2 are the starting directories for the left/right panel.
";

/// Standard input into a scratch file, for the viewer to page through.
fn read_stdin() -> Result<PathBuf> {
    let (mut out, path) =
        rcmd_tui::scratch::create("stdin").context("cannot make a scratch file")?;
    std::io::copy(&mut std::io::stdin().lock(), &mut out).context("cannot read standard input")?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argv0_decides_the_personality() {
        assert!(matches!(alias_of(Path::new("/usr/bin/rcmd")), Alias::None));
        assert!(matches!(alias_of(Path::new("rcedit")), Alias::Edit));
        assert!(matches!(alias_of(Path::new("./rcview")), Alias::View));
        assert!(matches!(alias_of(Path::new("/opt/b/rcdiff")), Alias::Diff));
        // somebody's links are still named after mc
        assert!(matches!(alias_of(Path::new("mcedit")), Alias::Edit));
        assert!(matches!(alias_of(Path::new("MCDIFF")), Alias::Diff));
        // not an alias, just a name that starts the same way
        assert!(matches!(alias_of(Path::new("rcmdx")), Alias::None));
    }

    #[test]
    fn an_alias_says_how_many_files_it_wants() {
        let mut two = vec![PathBuf::from("a"), PathBuf::from("b")];
        assert_eq!(take_files(&mut two, "rcdiff", 2).unwrap().len(), 2);
        let mut one = vec![PathBuf::from("a")];
        assert!(take_files(&mut one, "rcdiff", 2).is_err());
        let mut none: Vec<PathBuf> = Vec::new();
        assert!(take_files(&mut none, "rcedit", 0).is_err());
        let mut many = vec![PathBuf::from("a"), PathBuf::from("b")];
        assert_eq!(take_files(&mut many, "rcedit", 0).unwrap().len(), 2);
    }
}
