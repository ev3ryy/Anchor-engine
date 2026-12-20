//! Opens a file or a folder in the OS file manager through a child process.
//!
//! Process spawning only: the editor never links a shell API, so a failure is a returned message
//! rather than a panic on the UI thread.

use std::path::Path;
use std::process::Command;

/// Opens the OS file manager with `path` selected.
pub fn reveal(path: &Path) -> Result<(), String> {
    let command = if cfg!(target_os = "windows") {
        let mut command = Command::new("explorer");
        command.arg(format!("/select,{}", path.display()));
        command
    } else if cfg!(target_os = "macos") {
        let mut command = Command::new("open");
        command.arg("-R").arg(path);
        command
    } else {
        let directory = path.parent().unwrap_or(path);
        let mut command = Command::new("xdg-open");
        command.arg(directory);
        command
    };
    launch(command)
}

/// Opens `path` in whatever application the OS associates with it.
pub fn open(path: &Path) -> Result<(), String> {
    let command = if cfg!(target_os = "windows") {
        // `start` is a cmd built-in; the empty title keeps a quoted path from being read as one.
        let mut command = Command::new("cmd");
        command.arg("/C").arg("start").arg("").arg(path);
        command
    } else if cfg!(target_os = "macos") {
        let mut command = Command::new("open");
        command.arg(path);
        command
    } else {
        let mut command = Command::new("xdg-open");
        command.arg(path);
        command
    };
    launch(command)
}

fn launch(mut command: Command) -> Result<(), String> {
    match command.spawn() {
        Ok(mut child) => {
            // Reap it so a finished file manager does not linger as a zombie on Unix.
            let _ = child.try_wait();
            Ok(())
        }
        Err(err) => Err(format!("opening {}: {err}", command_label(&command))),
    }
}

fn command_label(command: &Command) -> String {
    command.get_program().to_string_lossy().to_string()
}

#[cfg(test)]
mod tests {
    use super::command_label;

    #[test]
    fn the_program_name_is_what_a_failure_names() {
        let command = std::process::Command::new("explorer");
        assert_eq!(command_label(&command), "explorer");
    }
}
