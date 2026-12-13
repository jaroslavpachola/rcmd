//! mc's macros in a command template - `%f`, `%d`, `%t` and the rest -
//! filled in from the panels, shell-quoted, and `%{question}`, which
//! stops the line to ask.

/// The material mc's macros are made of: the cursor file, the marked
/// files and the directory, for this panel and the other one, plus
/// whatever is in the clipboard file. All shell-quoted already - a
/// filename is not a word.
pub struct Macros {
    pub here: (String, String, String),
    pub there: (String, String, String),
    pub clip: String,
}

/// Expand a command template against `m`. Returns what it got to and
/// which side's marks the template spent (`%u` / `%U`), in this-panel /
/// other-panel order.
pub fn expand_template(template: &str, m: &Macros) -> (Expanded, [bool; 2]) {
    let (file, tagged, dir) = &m.here;
    let (other_file, other_tagged, other_dir) = &m.there;
    // mc's "selected": the marked files if there are any, and the one
    // under the cursor if there are not
    let selected = |tagged: &String, file: &String| match tagged.is_empty() {
        true => file.clone(),
        false => tagged.clone(),
    };
    let mut untag = [false, false];
    let mut out = String::new();
    let mut rest = template.char_indices();
    while let Some((_, c)) = rest.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match rest.next() {
            Some((_, 'f')) => out.push_str(file),
            Some((_, 'F')) => out.push_str(other_file),
            Some((_, 'd')) => out.push_str(dir),
            Some((_, 'D')) => out.push_str(other_dir),
            Some((_, 't')) => out.push_str(tagged),
            Some((_, 'T')) => out.push_str(other_tagged),
            Some((_, 'u')) => {
                out.push_str(tagged);
                untag[0] = true;
            }
            Some((_, 'U')) => {
                out.push_str(other_tagged);
                untag[1] = true;
            }
            Some((_, 's')) => out.push_str(&selected(tagged, file)),
            Some((_, 'S')) => out.push_str(&selected(other_tagged, other_file)),
            Some((_, 'q')) => out.push_str(&m.clip),
            Some((_, '%')) => out.push('%'),
            // %{question} asks, and the answer goes in unquoted - it is
            // how mc passes options, not filenames
            Some((at, '{')) => {
                let tail = &template[at + 1..];
                if let Some(end) = tail.find('}') {
                    return (
                        Expanded::Ask {
                            question: tail[..end].to_string(),
                            before: out,
                            rest: tail[end + 1..].to_string(),
                        },
                        untag,
                    );
                }
                out.push_str("%{");
            }
            Some((_, other)) => {
                out.push('%');
                out.push(other);
            }
            None => out.push('%'),
        }
    }
    (Expanded::Done(out), untag)
}

/// Whether a template names anything of the other panel - `%F`, `%D`,
/// `%T`, `%U` or `%S` - so that the command means something only if
/// that panel is a directory here. `%%` is a percent, not a macro.
pub fn names_other_panel(template: &str) -> bool {
    let mut rest = template.chars();
    while let Some(c) = rest.next() {
        if c == '%' && matches!(rest.next(), Some('F' | 'D' | 'T' | 'U' | 'S')) {
            return true;
        }
    }
    false
}

/// What expanding a command template produced: the finished line, or a
/// stop at a `%{question}` whose answer the rest of the line waits on.
pub enum Expanded {
    Done(String),
    Ask {
        question: String,
        /// Everything before the question, already expanded.
        before: String,
        /// Everything after it, still a template.
        rest: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn macros() -> Macros {
        Macros {
            here: ("a.txt".into(), "a.txt b.txt".into(), "/here".into()),
            there: ("z.md".into(), String::new(), "/there".into()),
            clip: "yanked".into(),
        }
    }

    fn expanded(template: &str) -> String {
        match expand_template(template, &macros()).0 {
            Expanded::Done(out) => out,
            Expanded::Ask { before, .. } => panic!("asked, got {before}"),
        }
    }

    #[test]
    fn mcs_macros_all_expand() {
        assert_eq!(expanded("e %f in %d"), "e a.txt in /here");
        assert_eq!(expanded("%F %D"), "z.md /there");
        assert_eq!(expanded("%t | %T"), "a.txt b.txt | ");
        // %s is the marked files, or the cursor file when none are
        assert_eq!(expanded("%s"), "a.txt b.txt");
        assert_eq!(expanded("%S"), "z.md");
        assert_eq!(expanded("%q"), "yanked");
        // a literal percent, and anything rcmd does not know, survive
        assert_eq!(expanded("100%% of %z"), "100% of %z");
        assert_eq!(expanded("trailing %"), "trailing %");
    }

    #[test]
    fn the_other_panels_macros_are_told_apart() {
        for named in ["cp %f %D", "%F", "x %T", "%U", "diff %f %S"] {
            assert!(names_other_panel(named), "{named}");
        }
        for not in ["rm %f", "ls %d %t %u %s", "100%%Done", "%%F", "printf %"] {
            assert!(!names_other_panel(not), "{not}");
        }
    }

    #[test]
    fn u_and_capital_u_spend_the_marks() {
        let (_, untag) = expand_template("rm %u", &macros());
        assert_eq!(untag, [true, false]);
        let (_, untag) = expand_template("rm %U", &macros());
        assert_eq!(untag, [false, true]);
        // %t and %T leave them alone - that is the whole difference
        let (_, untag) = expand_template("rm %t %T", &macros());
        assert_eq!(untag, [false, false]);
    }

    #[test]
    fn a_question_stops_the_expansion_where_it_stands() {
        let (out, _) = expand_template("tar %{Options} %f", &macros());
        match out {
            Expanded::Ask {
                question,
                before,
                rest,
            } => {
                assert_eq!(question, "Options");
                assert_eq!(before, "tar ");
                // what follows is still a template - the answer cannot
                // be allowed to bring its own macros, so the two halves
                // stay apart until the very end
                assert_eq!(rest, " %f");
            }
            Expanded::Done(out) => panic!("did not ask, got {out}"),
        }
        // an unclosed one is not a question, just text
        assert_eq!(expanded("echo %{oops"), "echo %{oops");
    }
}
