use std::env;
use std::path::Path;
use std::process::Command;

/// Opens `path` in the user's editor and waits until it is closed.
pub(crate) fn edit(path: &Path) -> Result<(), String> {
    let configured = ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(|name| env::var(name).ok())
        .find(|command| !command.trim().is_empty());
    let default = if cfg!(windows) { "notepad" } else { "vi" };
    edit_with(configured.as_deref().unwrap_or(default), path)
}

/// `command` may contain arguments, such as `code --wait`, and quotes.
fn edit_with(command: &str, path: &Path) -> Result<(), String> {
    let mut words = split_words(command)
        .ok_or_else(|| format!("the editor `{command}` has an unclosed quote"))?
        .into_iter();
    let program = words.next().ok_or("no editor is configured")?;
    let status = Command::new(program)
        .args(words)
        .arg(path)
        .status()
        .map_err(|err| format!("could not run the editor `{command}`: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "the editor `{command}` reported an error ({status}), so nothing was sent"
        ))
    }
}

/// Splits like a shell, or returns `None` if a quote is not closed.
fn split_words(command: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            _ if quote == Some(c) => quote = None,
            // Windows uses backslashes in paths instead.
            '\\' if cfg!(unix) && quote != Some('\'') => {
                word.get_or_insert_default().extend(chars.next());
            }
            _ if quote.is_some() => word.get_or_insert_default().push(c),
            '"' | '\'' => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            _ if c.is_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    quote.is_none().then_some(words)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn splits_commands_like_a_shell() {
        let split = |command| split_words(command).unwrap();
        assert_eq!(split(" code  --wait "), ["code", "--wait"]);
        assert_eq!(split(r#""/My Apps/code" -w"#), ["/My Apps/code", "-w"]);
        assert_eq!(
            split(r"/My\ Apps/code '' 'a\b'"),
            ["/My Apps/code", "", r"a\b"]
        );
        assert_eq!(split_words("'/My Apps/code"), None);
    }

    #[test]
    fn runs_the_editor_with_its_arguments() {
        let path = Path::new("/");
        assert_eq!(edit_with("test -d", path), Ok(()));
        let err = edit_with("test -f", path).unwrap_err();
        assert!(err.contains("nothing was sent"), "{err}");
        let err = edit_with("/no/such/editor", path).unwrap_err();
        assert!(err.contains("could not run"), "{err}");
    }
}
