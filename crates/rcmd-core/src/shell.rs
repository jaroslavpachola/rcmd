//! Words for a shell: the one place rcmd quotes what it hands to one -
//! a name on the command line, a path in a remote command, an archive
//! tool's template.

/// `text` as one word a shell takes as it is - sh, bash, zsh and fish
/// alike. Bare when every character is one no shell does anything with
/// anywhere in a word; otherwise in single quotes, which stop
/// everything but a single quote itself, closed, escaped and reopened.
///
/// A backslash goes outside them, as `"\\"`: fish reads `\\` and `\'`
/// as escapes inside single quotes where a POSIX shell reads nothing, so
/// `'dir\'` is `dir\` to sh and an unclosed quote to fish. Inside double
/// quotes `\\` is one backslash to all of them.
///
/// `~` and `=` are not among the bare ones: at the start of a word the
/// first names a home directory (`~root` is `/root`), and in zsh the
/// second a command's path (`=ls` is `/bin/ls`).
pub fn quote(text: &str) -> String {
    let bare = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-+/:,@%".contains(c));
    match bare {
        true => text.to_string(),
        false => {
            let mut out = String::with_capacity(text.len() + 2);
            out.push('\'');
            for c in text.chars() {
                match c {
                    '\'' => out.push_str("'\\''"),
                    '\\' => out.push_str("'\"\\\\\"'"),
                    c => out.push(c),
                }
            }
            out.push('\'');
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::quote;

    #[test]
    fn quotes_only_what_a_shell_would_touch() {
        assert_eq!(quote("plain-name.txt"), "plain-name.txt");
        assert_eq!(quote("/a/b,c@d:e%f+g"), "/a/b,c@d:e%f+g");
        assert_eq!(quote("with space"), "'with space'");
        assert_eq!(quote("it's"), "'it'\\''s'");
        assert_eq!(quote(""), "''");
        assert_eq!(quote("$HOME *.txt"), "'$HOME *.txt'");
    }

    /// The command line's quoting left `~` and `=` bare, and a file
    /// named `~root` went onto it as the home directory.
    #[test]
    fn a_word_that_would_expand_at_its_start_is_quoted() {
        assert_eq!(quote("~root"), "'~root'");
        assert_eq!(quote("=ls"), "'=ls'");
        assert_eq!(quote("a~b"), "'a~b'");
    }

    /// fish reads `\\` and `\'` as escapes inside single quotes, where
    /// a POSIX shell reads nothing: a name ending in a backslash left
    /// fish waiting for the quote to close, and the subshell hung. The
    /// quoting reads back the same in sh, bash, zsh and fish
    /// (PLAN11 D2.11).
    #[test]
    fn every_shell_reads_back_what_was_quoted() {
        let words = [
            "dir\\",
            "a\\'b",
            "x\\\\y",
            "\\",
            "it's",
            "a b",
            "$x",
            "~root",
            "back\\slash name",
        ];
        for shell in ["sh", "bash", "zsh", "fish"] {
            let found = std::env::var("PATH")
                .unwrap_or_default()
                .split(':')
                .any(|d| std::path::Path::new(d).join(shell).is_file());
            if !found {
                continue;
            }
            for word in words {
                let out = std::process::Command::new(shell)
                    .args(["-c", &format!("printf %s {}", quote(word))])
                    .stdin(std::process::Stdio::null())
                    .output()
                    .unwrap();
                assert_eq!(
                    String::from_utf8_lossy(&out.stdout),
                    word,
                    "{shell}: {}",
                    quote(word)
                );
            }
        }
    }

    /// What a shell makes of each, back: the quoting round-trips.
    #[test]
    fn sh_reads_back_what_was_quoted() {
        for word in [
            "~root", "it's", "a b", "$x", "`id`", "\\", "\"", "=ls", "-n", "*",
        ] {
            let out = std::process::Command::new("sh")
                .args(["-c", &format!("printf %s {}", quote(word))])
                .output()
                .unwrap();
            assert_eq!(String::from_utf8(out.stdout).unwrap(), word);
        }
    }
}
