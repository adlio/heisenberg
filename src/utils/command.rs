//! Cross-platform command creation

use std::process::Command;

/// Create a command, finding programs the way a shell would
///
/// On Windows, `npm`, `yarn`, and `pnpm` are `.cmd` scripts, but
/// `Command::new` only finds `.exe` files unless given the extension.
pub fn command(program: &str) -> Command {
    #[cfg(windows)]
    if let Some(path) = find_on_path(program) {
        return Command::new(path);
    }

    Command::new(program)
}

/// Create a command that runs a command line in the platform's shell
pub fn shell_command(command_line: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        // With /S, cmd strips the outer quotes and runs the rest unchanged
        let mut command = Command::new("cmd");
        command
            .args(["/D", "/S", "/C"])
            .raw_arg(format!("\"{}\"", command_line));
        command
    }

    #[cfg(not(windows))]
    {
        let mut command = Command::new("sh");
        command.arg("-c").arg(command_line);
        command
    }
}

#[cfg(windows)]
fn find_on_path(program: &str) -> Option<std::path::PathBuf> {
    let is_bare_name = !program.contains(['/', '\\', '.']);
    if !is_bare_name {
        return None;
    }

    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|dir| {
        ["exe", "cmd", "bat"]
            .iter()
            .map(|ext| dir.join(format!("{}.{}", program, ext)))
            .find(|path| path.is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_command_supports_chaining_and_quotes() {
        let output = shell_command(r#"echo one && echo "two words""#)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success());
        assert!(stdout.contains("one"), "{stdout}");
        assert!(stdout.contains("two words"), "{stdout}");
    }

    #[test]
    fn command_reports_missing_programs() {
        assert!(command("heisenberg-no-such-program").output().is_err());
    }
}
