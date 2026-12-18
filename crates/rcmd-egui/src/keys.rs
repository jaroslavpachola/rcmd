//! egui input, spelled as the crossterm events `rcmd_tui::app` already
//! understands.
//!
//! `App::on_key` takes a `crossterm::event::KeyEvent`, and that type is
//! a plain data enum - no terminal is needed to build one. So the whole
//! of `app.rs`'s dispatch, `keymap.rs`, and every user keybinding in
//! `config.toml` are reused exactly as they are, and this file is the
//! only place that knows a window is involved.
//!
//! Two conventions are inherited from what a terminal actually sends,
//! because `keymap.rs` was written against them:
//!
//! * A shifted letter arrives as the capital with no SHIFT bit. egui's
//!   `Event::Text` has already applied the keyboard layout, so text is
//!   where printable characters come from, and the `Key` events for
//!   those are dropped to avoid delivering each keystroke twice.
//! * Ctrl and Alt combinations never produce text, so those do come
//!   from the `Key` events, lowercased the way crossterm reports them.

use eframe::egui;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use crate::grid::Metrics;

/// What one frame of egui input turned into, in arrival order.
#[derive(Clone)]
pub enum Input {
    Key(KeyEvent),
    Mouse(MouseEvent),
    /// The clipboard's text, which egui-winit has already read for
    /// Ctrl+V, or the primary selection's, for a middle click.
    Paste(String),
    /// Ctrl+Shift+V or Shift+Insert: the window is to ask for the
    /// clipboard, which comes back as a `Paste`.
    AskPaste,
    /// Ctrl+Shift+C: copy what is selected on the screen. A key of its
    /// own, because Ctrl+C is the shell's interrupt.
    Copy,
    /// The right button went down: the window's context menu, at this
    /// point and over this cell.
    Context {
        pos: egui::Pos2,
        column: u16,
        row: u16,
    },
}

/// Drain a frame's input. `origin` is where cell (0, 0) is painted, so
/// pointer positions can be turned into columns and rows.
/// `wheel` carries the part of a scroll too small to be a step yet, from
/// one frame to the next: a touchpad reports a flick as many small
/// distances, and rounding each of them up to a whole step made one
/// flick scroll a page.
pub fn collect(
    input: &egui::InputState,
    origin: egui::Pos2,
    metrics: Metrics,
    wheel: &mut f32,
) -> Vec<Input> {
    let mut out = Vec::new();
    let modifiers = to_modifiers(&input.modifiers);
    let at = |pos: egui::Pos2| -> (u16, u16) {
        let col = ((pos.x - origin.x) / metrics.width).floor().max(0.0);
        let row = ((pos.y - origin.y) / metrics.height).floor().max(0.0);
        (
            col.min(u16::MAX as f32) as u16,
            row.min(u16::MAX as f32) as u16,
        )
    };

    for event in &input.events {
        match event {
            // Printable input, layout already applied. Alt+letter is
            // excluded: some platforms send text for it as well, and
            // the Key event below is the one that carries the ALT bit.
            egui::Event::Text(text) if !input.modifiers.alt && !input.modifiers.command => {
                for c in text.chars() {
                    // a newline here would be Enter arriving twice
                    if matches!(c, '\n' | '\r' | '\t' | '\u{7f}') {
                        continue;
                    }
                    out.push(Input::Key(KeyEvent::new(
                        KeyCode::Char(c),
                        modifiers - KeyModifiers::SHIFT,
                    )));
                }
            }
            egui::Event::Key {
                key,
                pressed: true,
                modifiers: mods,
                ..
            } => {
                let mods_ct = to_modifiers(mods);
                let Some(code) = to_code(*key) else {
                    continue;
                };
                // a bare printable key was already delivered as text
                if matches!(code, KeyCode::Char(_)) && !mods.ctrl && !mods.alt && !mods.command {
                    continue;
                }
                // ...and a shifted letter is the capital with no SHIFT,
                // which is what a terminal sends and what keymap.rs
                // parses `alt+H` into
                let (code, mods_ct) = match code {
                    KeyCode::Char(c) if mods.shift && c.is_alphabetic() => (
                        KeyCode::Char(c.to_ascii_uppercase()),
                        mods_ct - KeyModifiers::SHIFT,
                    ),
                    // Shift+Tab is a key of its own to a terminal, and
                    // every "back one" in the app is waiting for it
                    KeyCode::Tab if mods.shift => (KeyCode::BackTab, mods_ct - KeyModifiers::SHIFT),
                    _ => (code, mods_ct),
                };
                // a terminal emulator keeps these for itself, and the
                // window is one: passed on, Ctrl+Shift+C would be the
                // same byte as Ctrl+C and interrupt the shell
                out.push(match (code, mods_ct) {
                    (KeyCode::Char('C'), KeyModifiers::CONTROL) => Input::Copy,
                    (KeyCode::Char('V'), KeyModifiers::CONTROL)
                    | (KeyCode::Insert, KeyModifiers::SHIFT) => Input::AskPaste,
                    _ => Input::Key(KeyEvent::new(code, mods_ct)),
                });
            }
            // egui-winit turns the clipboard shortcuts into these and
            // returns before it pushes the Key event, so without this
            // arm Ctrl+X - and with it every mc `C-x` chord - and Ctrl+C
            // never reach the app at all. A paste is text, which is
            // what the terminal build's bracketed paste delivers too.
            egui::Event::Paste(text) | egui::Event::MiddleClickPaste { text, .. } => {
                out.push(Input::Paste(text.clone()));
            }
            egui::Event::Cut | egui::Event::Copy => {
                out.push(Input::Key(clipboard_key(event, &input.modifiers)));
            }
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed: true,
                ..
            } => {
                let (column, row) = at(*pos);
                out.push(Input::Context {
                    pos: *pos,
                    column,
                    row,
                });
            }
            egui::Event::PointerButton {
                pos,
                button,
                pressed,
                ..
            } => {
                let (column, row) = at(*pos);
                let button = to_button(*button);
                out.push(Input::Mouse(MouseEvent {
                    kind: match pressed {
                        true => MouseEventKind::Down(button),
                        false => MouseEventKind::Up(button),
                    },
                    column,
                    row,
                    modifiers,
                }));
            }
            // the left button held while the pointer moves: a drag, as a
            // terminal with button tracking reports one
            egui::Event::PointerMoved(pos) if input.pointer.primary_down() => {
                let (column, row) = at(*pos);
                out.push(Input::Mouse(MouseEvent {
                    kind: MouseEventKind::Drag(MouseButton::Left),
                    column,
                    row,
                    modifiers,
                }));
            }
            // what an input method composed arrives whole, as text
            egui::Event::Ime(egui::ImeEvent::Commit(text)) => {
                for c in text.chars().filter(|c| !c.is_control()) {
                    out.push(Input::Key(KeyEvent::new(
                        KeyCode::Char(c),
                        KeyModifiers::NONE,
                    )));
                }
            }
            egui::Event::MouseWheel { unit, delta, .. } => {
                // no pointer position known: the scroll is still a scroll
                let pos = input.pointer.latest_pos().unwrap_or(origin);
                // egui reports a wheel as a distance in whichever unit
                // the device speaks; a terminal reports one event per
                // notch, and `on_wheel` moves three rows per event. A
                // notch is one step, a page is a screen's worth capped
                // at what a hand can flick, and points are rows of the
                // grid, three to a step - so a touchpad scrolls by
                // what the fingers moved, the remainder kept for the
                // next frame rather than rounded up now.
                *wheel += match unit {
                    egui::MouseWheelUnit::Line => delta.y,
                    egui::MouseWheelUnit::Page => delta.y * 10.0,
                    egui::MouseWheelUnit::Point => delta.y / metrics.height / 3.0,
                };
                let notches = (wheel.abs().floor() as usize).min(10);
                if notches == 0 {
                    continue;
                }
                let kind = if *wheel > 0.0 {
                    MouseEventKind::ScrollUp
                } else {
                    MouseEventKind::ScrollDown
                };
                *wheel -= wheel.signum() * notches as f32;
                let (column, row) = at(pos);
                for _ in 0..notches {
                    out.push(Input::Mouse(MouseEvent {
                        kind,
                        column,
                        row,
                        modifiers,
                    }));
                }
            }
            _ => {}
        }
    }
    out
}

/// The key a clipboard event was made from. egui-winit makes them
/// from Ctrl+X/C (Cmd on macOS) and, on Windows, from Shift+Delete and
/// Ctrl+Insert as well - which are mc's editor keys for the same two
/// things. Ctrl+Insert cannot be told from Ctrl+C once it is an
/// `Event::Copy`, so both come back as Ctrl+C.
fn clipboard_key(event: &egui::Event, mods: &egui::Modifiers) -> KeyEvent {
    let shifted = mods.shift && !mods.command;
    let (code, modifiers) = match event {
        egui::Event::Cut if shifted => (KeyCode::Delete, KeyModifiers::SHIFT),
        egui::Event::Cut => (KeyCode::Char('x'), KeyModifiers::CONTROL),
        _ => (KeyCode::Char('c'), KeyModifiers::CONTROL),
    };
    KeyEvent::new(code, modifiers)
}

fn to_modifiers(mods: &egui::Modifiers) -> KeyModifiers {
    let mut out = KeyModifiers::NONE;
    if mods.shift {
        out |= KeyModifiers::SHIFT;
    }
    // `command` is Ctrl everywhere but macOS, where it is Cmd; a file
    // manager whose keys are all Ctrl wants Cmd to mean Ctrl there
    if mods.ctrl || mods.mac_cmd {
        out |= KeyModifiers::CONTROL;
    }
    if mods.alt {
        out |= KeyModifiers::ALT;
    }
    out
}

fn to_button(button: egui::PointerButton) -> MouseButton {
    match button {
        egui::PointerButton::Secondary => MouseButton::Right,
        egui::PointerButton::Middle => MouseButton::Middle,
        _ => MouseButton::Left,
    }
}

/// An egui key as the code crossterm would have reported. `None` for
/// keys a terminal has no spelling for (the modifiers themselves, the
/// browser and media keys), which are simply not events here.
fn to_code(key: egui::Key) -> Option<KeyCode> {
    use egui::Key as K;
    let code = match key {
        K::ArrowDown => KeyCode::Down,
        K::ArrowLeft => KeyCode::Left,
        K::ArrowRight => KeyCode::Right,
        K::ArrowUp => KeyCode::Up,
        K::Escape => KeyCode::Esc,
        K::Tab => KeyCode::Tab,
        K::Backspace => KeyCode::Backspace,
        K::Enter => KeyCode::Enter,
        K::Space => KeyCode::Char(' '),
        K::Insert => KeyCode::Insert,
        K::Delete => KeyCode::Delete,
        K::Home => KeyCode::Home,
        K::End => KeyCode::End,
        K::PageUp => KeyCode::PageUp,
        K::PageDown => KeyCode::PageDown,
        K::Copy => return None,
        K::Cut => return None,
        K::Paste => return None,
        K::Colon => KeyCode::Char(':'),
        K::Comma => KeyCode::Char(','),
        K::Backslash => KeyCode::Char('\\'),
        K::Slash => KeyCode::Char('/'),
        K::Pipe => KeyCode::Char('|'),
        K::Questionmark => KeyCode::Char('?'),
        K::Exclamationmark => KeyCode::Char('!'),
        K::OpenBracket => KeyCode::Char('['),
        K::CloseBracket => KeyCode::Char(']'),
        K::OpenCurlyBracket => KeyCode::Char('{'),
        K::CloseCurlyBracket => KeyCode::Char('}'),
        K::Backtick => KeyCode::Char('`'),
        K::Minus => KeyCode::Char('-'),
        K::Period => KeyCode::Char('.'),
        K::Plus => KeyCode::Char('+'),
        K::Equals => KeyCode::Char('='),
        K::Semicolon => KeyCode::Char(';'),
        K::Quote => KeyCode::Char('\''),
        K::F1 => KeyCode::F(1),
        K::F2 => KeyCode::F(2),
        K::F3 => KeyCode::F(3),
        K::F4 => KeyCode::F(4),
        K::F5 => KeyCode::F(5),
        K::F6 => KeyCode::F(6),
        K::F7 => KeyCode::F(7),
        K::F8 => KeyCode::F(8),
        K::F9 => KeyCode::F(9),
        K::F10 => KeyCode::F(10),
        K::F11 => KeyCode::F(11),
        K::F12 => KeyCode::F(12),
        K::F13 => KeyCode::F(13),
        K::F14 => KeyCode::F(14),
        K::F15 => KeyCode::F(15),
        K::F16 => KeyCode::F(16),
        K::F17 => KeyCode::F(17),
        K::F18 => KeyCode::F(18),
        K::F19 => KeyCode::F(19),
        K::F20 => KeyCode::F(20),
        K::F21 => KeyCode::F(21),
        K::F22 => KeyCode::F(22),
        K::F23 => KeyCode::F(23),
        K::F24 => KeyCode::F(24),
        K::F25
        | K::F26
        | K::F27
        | K::F28
        | K::F29
        | K::F30
        | K::F31
        | K::F32
        | K::F33
        | K::F34
        | K::F35 => return None,
        other => {
            let name = other.name();
            let mut chars = name.chars();
            match (chars.next(), chars.next()) {
                // the letter and digit keys, whose names are the
                // character itself; crossterm reports the lowercase
                (Some(c), None) => KeyCode::Char(c.to_ascii_lowercase()),
                _ => return None,
            }
        }
    };
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_named_keys_are_the_terminal_ones() {
        assert_eq!(to_code(egui::Key::F5), Some(KeyCode::F(5)));
        assert_eq!(to_code(egui::Key::PageDown), Some(KeyCode::PageDown));
        assert_eq!(to_code(egui::Key::Space), Some(KeyCode::Char(' ')));
    }

    #[test]
    fn letters_and_digits_come_through_lowercase() {
        // Ctrl+O has to be Char('o'), which is what crossterm sends and
        // what `keymap.rs` parses "ctrl+o" into
        assert_eq!(to_code(egui::Key::O), Some(KeyCode::Char('o')));
        assert_eq!(to_code(egui::Key::Num7), Some(KeyCode::Char('7')));
    }

    #[test]
    fn modifiers_carry_over_and_cmd_counts_as_ctrl() {
        let mods = egui::Modifiers {
            alt: true,
            ctrl: false,
            shift: true,
            mac_cmd: false,
            command: false,
        };
        let out = to_modifiers(&mods);
        assert!(out.contains(KeyModifiers::ALT));
        assert!(out.contains(KeyModifiers::SHIFT));
        assert!(!out.contains(KeyModifiers::CONTROL));

        let cmd = egui::Modifiers {
            mac_cmd: true,
            ..Default::default()
        };
        assert!(to_modifiers(&cmd).contains(KeyModifiers::CONTROL));
    }

    /// The whole translation, on a synthetic frame's worth of input.
    // InputState keeps most of itself private, so it is built by
    // assignment rather than with struct-update syntax
    #[allow(clippy::field_reassign_with_default)]
    #[test]
    fn small_scrolls_add_up_instead_of_each_being_a_step() {
        // a touchpad: many small distances in points, a frame apiece
        let metrics = Metrics::estimate(10.0);
        let mut wheel = 0.0;
        let mut steps = 0;
        for _ in 0..30 {
            let mut input = egui::InputState::default();
            input.pointer = Default::default();
            input.events = vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -metrics.height * 0.3),
                modifiers: egui::Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Trackpad,
            }];
            steps += collect(&input, egui::Pos2::ZERO, metrics, &mut wheel).len();
        }
        // thirty tenths of a step each are three steps, not thirty
        assert!((2..=3).contains(&steps), "{steps}");
    }

    fn collected(events: Vec<egui::Event>, modifiers: egui::Modifiers) -> Vec<KeyEvent> {
        let mut input = egui::InputState::default();
        input.events = events;
        input.modifiers = modifiers;
        collect(&input, egui::Pos2::ZERO, Metrics::estimate(10.0), &mut 0.0)
            .into_iter()
            .filter_map(|i| match i {
                Input::Key(key) => Some(key),
                _ => None,
            })
            .collect()
    }

    fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn a_printable_key_arrives_once() {
        // egui reports a typed letter twice - as a Key and as Text -
        // and a file manager that acts on each keystroke twice is
        // unusable, so only the text half is delivered
        let typed = collected(
            vec![
                key(egui::Key::A, egui::Modifiers::default()),
                egui::Event::Text("a".into()),
            ],
            egui::Modifiers::default(),
        );
        assert_eq!(
            typed,
            vec![KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)]
        );
    }

    #[test]
    fn a_capital_is_the_capital_with_no_shift_bit() {
        // what a terminal sends, and what `keymap.rs` parses "shift+h"
        // into - the SHIFT bit would make it a key nobody bound
        let shift = egui::Modifiers {
            shift: true,
            ..Default::default()
        };
        let typed = collected(
            vec![key(egui::Key::H, shift), egui::Event::Text("H".into())],
            shift,
        );
        assert_eq!(
            typed,
            vec![KeyEvent::new(KeyCode::Char('H'), KeyModifiers::NONE)]
        );
    }

    #[test]
    fn ctrl_and_alt_come_from_the_key_half() {
        // Ctrl+O produces no text, so the Key event is the only one
        let ctrl = egui::Modifiers {
            ctrl: true,
            ..Default::default()
        };
        assert_eq!(
            collected(vec![key(egui::Key::O, ctrl)], ctrl),
            vec![KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)]
        );

        // Alt+Shift+H is Alt + the capital: a different key from Alt+h,
        // which is what `keymap.rs`'s own comment says
        let alt_shift = egui::Modifiers {
            alt: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            collected(vec![key(egui::Key::H, alt_shift)], alt_shift),
            vec![KeyEvent::new(KeyCode::Char('H'), KeyModifiers::ALT)]
        );
    }

    #[test]
    fn the_clipboard_shortcuts_come_back_as_their_keys() {
        // egui-winit swallows Ctrl+X/C into Cut/Copy; Ctrl+X is the
        // prefix of every mc `C-x` chord and must still arrive
        let ctrl = egui::Modifiers::CTRL;
        assert_eq!(
            collected(vec![egui::Event::Cut, egui::Event::Copy], ctrl),
            vec![
                KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ]
        );
        // Windows' Shift+Delete
        assert_eq!(
            collected(vec![egui::Event::Cut], egui::Modifiers::SHIFT),
            vec![KeyEvent::new(KeyCode::Delete, KeyModifiers::SHIFT)]
        );
    }

    #[test]
    fn shift_tab_is_back_tab_as_a_terminal_sends_it() {
        // help's previous link, a dialog's previous field and the
        // editor's unindent all wait for BackTab, which a window never
        // said: it sent Tab with the Shift bit
        let shift = egui::Modifiers::SHIFT;
        assert_eq!(
            collected(vec![key(egui::Key::Tab, shift)], shift),
            vec![KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE)]
        );
    }

    #[test]
    fn a_paste_arrives_as_its_text() {
        let mut input = egui::InputState::default();
        input.events = vec![egui::Event::Paste("some text".into())];
        let got = collect(&input, egui::Pos2::ZERO, Metrics::estimate(10.0), &mut 0.0);
        assert!(matches!(got.as_slice(), [Input::Paste(text)] if text == "some text"));
    }

    #[test]
    fn a_terminals_copy_and_paste_keys_are_the_windows_own() {
        let both = egui::Modifiers::CTRL | egui::Modifiers::SHIFT;
        let one = |event, modifiers| {
            let mut input = egui::InputState::default();
            input.events = vec![event];
            input.modifiers = modifiers;
            collect(&input, egui::Pos2::ZERO, Metrics::estimate(10.0), &mut 0.0)
        };
        // not Ctrl+C: the shell would be interrupted
        let got = one(key(egui::Key::C, both), both);
        assert!(matches!(got.as_slice(), [Input::Copy]));
        let got = one(key(egui::Key::V, both), both);
        assert!(matches!(got.as_slice(), [Input::AskPaste]));
        let shift = egui::Modifiers::SHIFT;
        let got = one(key(egui::Key::Insert, shift), shift);
        assert!(matches!(got.as_slice(), [Input::AskPaste]));
        // Insert marks a file, and Ctrl+Insert copies names
        let none = egui::Modifiers::NONE;
        let got = one(key(egui::Key::Insert, none), none);
        assert!(matches!(got.as_slice(), [Input::Key(_)]));
        let ctrl = egui::Modifiers::CTRL;
        let got = one(key(egui::Key::Insert, ctrl), ctrl);
        assert!(matches!(got.as_slice(), [Input::Key(_)]));
    }

    #[test]
    fn a_middle_click_pastes_the_primary_selection() {
        let mut input = egui::InputState::default();
        input.events = vec![egui::Event::MiddleClickPaste {
            pos: egui::Pos2::ZERO,
            text: "selected elsewhere".into(),
        }];
        let got = collect(&input, egui::Pos2::ZERO, Metrics::estimate(10.0), &mut 0.0);
        assert!(matches!(got.as_slice(), [Input::Paste(text)] if text == "selected elsewhere"));
    }

    #[test]
    fn the_keys_a_panel_is_driven_with_survive_the_trip() {
        let none = egui::Modifiers::default();
        let events = vec![
            key(egui::Key::F5, none),
            key(egui::Key::ArrowDown, none),
            key(egui::Key::Enter, none),
            key(egui::Key::Tab, none),
            key(egui::Key::Escape, none),
            // Enter and Tab can arrive as text as well; delivering them
            // twice would insert a line nobody asked for
            egui::Event::Text("\n".into()),
            egui::Event::Text("\t".into()),
        ];
        assert_eq!(
            collected(events, none),
            vec![
                KeyEvent::new(KeyCode::F(5), KeyModifiers::NONE),
                KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            ]
        );
    }
}
