#[cfg(windows)]
use super::win_job::WindowsJob;
use crate::config::{ResolvedCommand, RunMode};
use crate::i18n;
#[cfg(windows)]
use crate::logger;
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub(super) struct SpawnedPty {
    pub(super) master: Box<dyn MasterPty + Send>,
    pub(super) child: Box<dyn portable_pty::Child + Send + Sync>,
    pub(super) pid: Option<u32>,
    #[cfg(windows)]
    pub(super) job: Option<Arc<WindowsJob>>,
}

pub(super) struct SessionStopHandle {
    pub(super) id: String,
    pub(super) session_id: u64,
    pub(super) mode: RunMode,
    pub(super) writer: Arc<Mutex<Box<dyn Write + Send>>>,
    pub(super) pid: Option<u32>,
    pub(super) exited: Arc<(Mutex<bool>, Condvar)>,
    #[cfg(windows)]
    pub(super) job: Option<Arc<WindowsJob>>,
}

pub(super) fn spawn_managed_pty(
    resolved: &ResolvedCommand,
    default_shell: Option<&str>,
    size: PtySize,
) -> Result<SpawnedPty, String> {
    let pty_system = native_pty_system();
    let pair = pty_system.openpty(size).map_err(|e| {
        if i18n::is_en() {
            format!("Failed to open PTY: {}", e)
        } else {
            format!("创建伪终端失败: {}", e)
        }
    })?;

    let cmd = build_shell_command(resolved, default_shell);
    let child = pair.slave.spawn_command(cmd).map_err(|e| {
        if i18n::is_en() {
            format!("Failed to spawn process: {}", e)
        } else {
            format!("启动进程失败: {}", e)
        }
    })?;
    drop(pair.slave);

    let pid = child.process_id();

    // Only bind a kill-on-close Job Object in service mode; launcher mode must let detached children survive shell exit.
    #[cfg(windows)]
    let job = if resolved.mode == RunMode::Service {
        pid.and_then(|p| {
            let j = WindowsJob::new()?;
            if !j.assign_pid(p) {
                logger::warn("pty", &format!("Failed to assign PID {} to Job Object", p));
            }
            Some(Arc::new(j))
        })
    } else {
        None
    };

    Ok(SpawnedPty {
        master: pair.master,
        child,
        pid,
        #[cfg(windows)]
        job,
    })
}

pub(super) fn build_shell_command(
    resolved: &ResolvedCommand,
    default_shell: Option<&str>,
) -> CommandBuilder {
    let preferred_shell = resolved
        .shell
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            default_shell
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });

    #[cfg(windows)]
    let shell_bin = preferred_shell.unwrap_or("powershell.exe").to_string();

    #[cfg(not(windows))]
    let shell_bin = preferred_shell
        .map(str::to_string)
        .unwrap_or_else(|| std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string()));

    let mut cmd = CommandBuilder::new(&shell_bin);
    let shell_name = Path::new(&shell_bin)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&shell_bin)
        .to_ascii_lowercase();

    #[cfg(windows)]
    {
        if matches!(
            shell_name.as_str(),
            "powershell.exe" | "powershell" | "pwsh.exe" | "pwsh"
        ) {
            let utf8_command = format!(
                "[Console]::InputEncoding=[Console]::OutputEncoding=$OutputEncoding=[System.Text.UTF8Encoding]::new($false); {}",
                resolved.command
            );
            cmd.args(["-NoLogo", "-Command", &utf8_command]);
        } else if matches!(shell_name.as_str(), "cmd.exe" | "cmd") {
            cmd.args(["/C", &resolved.command]);
        } else {
            cmd.args(["-c", &resolved.command]);
        }
    }

    #[cfg(not(windows))]
    {
        let _ = shell_name;
        cmd.args(["-lc", &resolved.command]);
    }

    cmd.cwd(&resolved.cwd);
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("FORCE_COLOR", "1");
    cmd.env("PYTHONIOENCODING", "utf-8");
    cmd.env("PYTHONUTF8", "1");
    for (k, v) in &resolved.env {
        cmd.env(k, v);
    }
    cmd
}

pub(super) fn is_exited(exited: &Arc<(Mutex<bool>, Condvar)>) -> bool {
    let (lock, _) = &**exited;
    lock.lock().map(|g| *g).unwrap_or(true)
}

pub(super) fn wait_for_exit(exited: &Arc<(Mutex<bool>, Condvar)>, timeout: Duration) -> bool {
    let (lock, cvar) = &**exited;
    let Ok(guard) = lock.lock() else {
        return true;
    };
    if *guard {
        return true;
    }
    let result = cvar.wait_timeout_while(guard, timeout, |done| !*done);
    match result {
        Ok((g, _)) => *g,
        Err(_) => true,
    }
}

pub(super) fn force_kill_process_tree(snap: &SessionStopHandle) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        match snap.mode {
            RunMode::Service => {
                if let Some(pid) = snap.pid {
                    let _ = Command::new("taskkill")
                        .args(["/F", "/T", "/PID", &pid.to_string()])
                        .creation_flags(CREATE_NO_WINDOW)
                        .output();
                }
                if let Some(job) = &snap.job {
                    job.terminate();
                }
            }
            RunMode::Launcher => {
                if let Some(pid) = snap.pid {
                    let _ = Command::new("taskkill")
                        .args(["/F", "/PID", &pid.to_string()])
                        .creation_flags(CREATE_NO_WINDOW)
                        .output();
                }
            }
        }
        let _ = wait_for_exit(&snap.exited, Duration::from_millis(800));
    }

    #[cfg(not(windows))]
    {
        if let Some(pid) = snap.pid {
            let pid_str = pid.to_string();
            match snap.mode {
                RunMode::Service => {
                    let pgid_arg = format!("-{}", pid);
                    let _ = Command::new("kill").args(["-TERM", &pgid_arg]).output();
                    let _ = Command::new("kill").args(["-TERM", &pid_str]).output();
                    if wait_for_exit(&snap.exited, Duration::from_millis(400)) {
                        return;
                    }
                    let _ = Command::new("kill").args(["-9", &pgid_arg]).output();
                    let _ = Command::new("kill").args(["-9", &pid_str]).output();
                }
                RunMode::Launcher => {
                    let _ = Command::new("kill").args(["-TERM", &pid_str]).output();
                    if wait_for_exit(&snap.exited, Duration::from_millis(400)) {
                        return;
                    }
                    let _ = Command::new("kill").args(["-9", &pid_str]).output();
                }
            }
        }
        let _ = wait_for_exit(&snap.exited, Duration::from_millis(800));
    }
}

pub fn is_local_port_in_use(port: u16) -> bool {
    if port == 0 {
        return false;
    }
    let addrs = [
        SocketAddr::from(([127, 0, 0, 1], port)),
        SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port)),
    ];
    addrs
        .iter()
        .any(|addr| TcpStream::connect_timeout(addr, Duration::from_millis(120)).is_ok())
}

pub fn wait_for_port_release(port: u16, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if !is_local_port_in_use(port) {
            return true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        thread::sleep(remaining.min(Duration::from_millis(50)));
    }
}
