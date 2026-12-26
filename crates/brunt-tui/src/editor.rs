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

/// `command` may contain arguments, such as `code --wait`.
fn edit_with(command: &str, path: &Path) -> Result<(), String> {
    let mut words = command.split_whitespace();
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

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
