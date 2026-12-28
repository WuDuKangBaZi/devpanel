use crate::{
    memory_monitor,
    pty_manager::{ActiveSessionProcessInfo, is_local_port_in_use},
};
use serde::Serialize;
use std::process::Command;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortReport {
    port: u16,
    occupied: bool,
    pid: Option<u32>,
    name: Option<String>,
    session_key: Option<String>,
}

#[cfg(windows)]
fn owner(port: u16) -> Option<(u32, Option<String>)> {
    use std::os::windows::process::CommandExt;
    let system = std::path::PathBuf::from(std::env::var_os("SystemRoot")?).join("System32");
    let output = Command::new(system.join("netstat.exe"))
        .args(["-ano"])
        .creation_flags(0x08000000)
        .output()
        .ok()?;
    let pid = parse_listener(&String::from_utf8_lossy(&output.stdout), port)?;
    let name = memory_monitor::process_name(pid);
    Some((pid, name))
}

#[cfg(any(windows, test))]
fn parse_listener(table: &str, port: u16) -> Option<u32> {
    table.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        if fields.next()? != "TCP" {
            return None;
        }
        let (addr, p) = fields.next()?.rsplit_once(':')?;
        if !matches!(addr, "0.0.0.0" | "127.0.0.1" | "[::]" | "[::1]")
            || p.parse::<u16>().ok()? != port
        {
            return None;
        }
        fields.next()?;
        if fields.next()? != "LISTENING" {
            return None;
        }
        fields.next()?.parse().ok()
    })
}

#[cfg(not(windows))]
fn owner(port: u16) -> Option<(u32, Option<String>)> {
    let output = Command::new("lsof")
        .args([
            "-nP",
            "-a",
            &format!("-iTCP:{port}"),
            "-sTCP:LISTEN",
            "-Fpcn",
        ])
        .output()
        .ok()?;
    let mut pid = None;
    let mut name = None;
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Some(p) = line.strip_prefix('p') {
            pid = p.parse().ok();
            name = None;
        }
        if let Some(c) = line.strip_prefix('c') {
            name = Some(c.to_string());
        }
        if let Some((addr, _)) = line.strip_prefix('n').and_then(|s| s.rsplit_once(':'))
            && matches!(addr, "*" | "127.0.0.1" | "[::1]" | "[::]" | "0.0.0.0")
        {
            return Some((pid?, name));
        }
    }
    None
}

pub fn diagnose(port: u16, sessions: &[ActiveSessionProcessInfo]) -> PortReport {
    let mut result = PortReport {
        port,
        occupied: is_local_port_in_use(port),
        pid: None,
        name: None,
        session_key: None,
    };
    if result.occupied
        && let Some((pid, name)) = owner(port)
    {
        let snapshot = memory_monitor::collect_memory_snapshot(sessions, false, 0);
        result.occupied = is_local_port_in_use(port);
        if result.occupied {
            result.pid = Some(pid);
            result.name = name;
            if let Some(s) = snapshot
                .sessions
                .into_iter()
                .find(|s| s.processes.iter().any(|p| p.pid == pid))
            {
                result.session_key = Some(s.session_key);
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage3_listener_only() {
        let table = "TCP 127.0.0.1:80 127.0.0.1:2 ESTABLISHED 12\nTCP 0.0.0.0:800 0.0.0.0:0 LISTENING 14\nTCP [::1]:80 [::]:0 LISTENING 55";
        assert_eq!(parse_listener(table, 80), Some(55));
        assert_eq!(parse_listener(table, 8), None);
        assert_eq!(parse_listener("", 80), None);
    }

    #[test]
    fn stage3_local_owner() {
        let db = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = db.local_addr().unwrap().port();
        let process = ActiveSessionProcessInfo {
            session_key: "test::db".into(),
            root_pid: Some(std::process::id()),
            job_pids: vec![],
        };
        let report = diagnose(port, &[process]);
        assert!(report.occupied);
        #[cfg(windows)]
        {
            assert_eq!(report.pid, Some(std::process::id()));
            assert!(report.name.is_some());
            assert_eq!(report.session_key.as_deref(), Some("test::db"));
        }
        drop(db);
        assert!(!diagnose(port, &[]).occupied);
    }
}
