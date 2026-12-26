//! Process tree termination

use std::process::Child;
#[cfg(any(unix, windows))]
use std::process::{Command, Stdio};

/// Kill a child process and everything it spawned, then reap it.
///
/// Dev commands such as `npm run dev` start the real server as a grandchild,
/// which survives if only the direct child is killed. The processes stay in our
/// process group so that Ctrl+C in a terminal still reaches them.
pub fn kill_process_tree(child: &mut Child) {
    // An exited child has been reaped, so its PID may already belong to someone else
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }

    #[cfg(unix)]
    let descendants = descendants_of(child.id());

    #[cfg(windows)]
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let _ = child.kill();

    #[cfg(unix)]
    if !descendants.is_empty() {
        let _ = Command::new("kill")
            .arg("-9")
            .args(descendants.iter().map(u32::to_string))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    let _ = child.wait();
}

/// List all descendants of a process. Empty if `ps` is unavailable.
#[cfg(unix)]
fn descendants_of(root: u32) -> Vec<u32> {
    let Ok(output) = Command::new("ps")
        .args(["-A", "-o", "pid=,ppid="])
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };

    let processes: Vec<(u32, u32)> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
        })
        .collect();

    let mut descendants = Vec::new();
    let mut pending = vec![root];
    while let Some(parent) = pending.pop() {
        for &(pid, ppid) in &processes {
            if ppid == parent && pid != root && !descendants.contains(&pid) {
                descendants.push(pid);
                pending.push(pid);
            }
        }
    }
    descendants
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn kills_grandchildren() {
        // The trailing `:` stops the shell from exec'ing sleep in its own place
        let mut child = Command::new("sh")
            .args(["-c", "sleep 60; :"])
            .spawn()
            .unwrap();

        let start = Instant::now();
        let mut descendants = descendants_of(child.id());
        while descendants.is_empty() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
            descendants = descendants_of(child.id());
        }
        assert_eq!(descendants.len(), 1);

        kill_process_tree(&mut child);

        // Until init reaps it, a killed orphan can linger as a zombie
        let start = Instant::now();
        loop {
            let output = Command::new("ps")
                .args(["-o", "stat=", "-p", &descendants[0].to_string()])
                .output()
                .unwrap();
            let state = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if state.is_empty() || state.starts_with('Z') {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "grandchild survived: {state}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
