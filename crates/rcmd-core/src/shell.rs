//! Words for a POSIX shell: the one place rcmd quotes what it hands to
//! one - a name on the command line, a path in a remote command, an
//! archive tool's template.

/// `text` as one word a POSIX shell takes as it is. Bare when every
/// character is one no shell does anything with anywhere in a word;
/// otherwise in single quotes, which stop everything but a single quote
/// itself, which is closed, escaped and reopened.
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
        false => format!("'{}'", text.replace('\'', "'\\''")),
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
