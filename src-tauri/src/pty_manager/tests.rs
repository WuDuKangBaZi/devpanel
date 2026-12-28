use super::output::{extract_local_url, trim_history_buffer};
use super::*;
use std::collections::VecDeque;

#[test]
fn trims_history_on_clean_utf8_and_line_boundary() {
    let mut buf = VecDeque::new();
    buf.extend(
        b"first line\n\x1b[32m\xe4\xb8\xad\xe6\x96\x87\xe6\x97\xa5\xe5\xbf\x97\x1b[0m\nthird line ok\n",
    );
    trim_history_buffer(&mut buf, 22);
    let kept: Vec<u8> = buf.into_iter().collect();
    let text = String::from_utf8(kept).expect("trimmed buffer should be valid UTF-8");
    assert_eq!(text, "third line ok\n");
}

#[test]
fn extracts_local_urls_with_ansi_and_wildcards() {
    assert_eq!(
        extract_local_url(
            b"  \x1b[32m->\x1b[0m  Local:   \x1b[36mhttp://localhost:5173/\x1b[0m\n"
        ),
        Some("http://localhost:5173".to_string())
    );
    assert_eq!(
        extract_local_url(b"Listening on http://0.0.0.0:8080/api\n"),
        Some("http://localhost:8080/api".to_string())
    );
    assert_eq!(
        extract_local_url(b"Server ready at https://[::1]:8443"),
        Some("https://[::1]:8443".to_string())
    );
    assert_eq!(extract_local_url(b"https://example.com:443"), None);
}

#[test]
fn extracts_local_port_and_waits_for_release() {
    assert_eq!(extract_local_port("http://localhost:5173/app"), Some(5173));
    assert_eq!(extract_local_port("https://127.0.0.1:8443"), Some(8443));
    assert_eq!(extract_local_port("http://[::1]:3000"), Some(3000));
    assert_eq!(extract_local_port("https://example.com:443"), None);

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let port = listener.local_addr().expect("local addr").port();
    assert!(is_local_port_in_use(port));

    thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        drop(listener);
    });

    assert!(wait_for_port_release(port, Duration::from_millis(1500)));
    assert!(!is_local_port_in_use(port));
}

#[cfg(windows)]
mod windows_process_mode_tests {
    use super::super::output::strip_ansi_sequences;
    use super::super::process::{
        force_kill_process_tree, spawn_managed_pty, SessionStopHandle, SpawnedPty,
    };
    use super::*;
    use std::collections::BTreeMap;
    use std::mem::size_of;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_TERMINATE,
    };

    const STILL_ACTIVE_CODE: u32 = 259;

    struct PidCleanupGuard(Vec<u32>);

    impl PidCleanupGuard {
        fn new() -> Self {
            Self(Vec::new())
        }

        fn track(&mut self, pid: u32) {
            if pid > 0 && !self.0.contains(&pid) {
                self.0.push(pid);
            }
        }
    }

    impl Drop for PidCleanupGuard {
        fn drop(&mut self) {
            for &pid in &self.0 {
                terminate_pid(pid);
            }
        }
    }

    fn is_process_alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut exit_code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut exit_code);
            CloseHandle(handle);
            ok != 0 && exit_code == STILL_ACTIVE_CODE
        }
    }

    fn terminate_pid(pid: u32) {
        if pid == 0 {
            return;
        }
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !handle.is_null() {
                let _ = TerminateProcess(handle, 1);
                CloseHandle(handle);
            }
        }
    }

    fn list_process_pids_by_name(target_exe: &str) -> HashSet<u32> {
        let mut pids = HashSet::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return pids;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    if name.eq_ignore_ascii_case(target_exe) {
                        pids.insert(entry.th32ProcessID);
                    }
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        pids
    }

    fn make_resolved(mode: RunMode, command: &str) -> ResolvedCommand {
        let cwd = std::env::temp_dir().to_string_lossy().to_string();
        ResolvedCommand {
            health: None,
            session_key: "test-session".to_string(),
            project_id: "test".to_string(),
            command_id: None,
            display_name: "Test".to_string(),
            cwd,
            command: command.to_string(),
            shell: Some("powershell.exe".to_string()),
            url: None,
            env: BTreeMap::new(),
            mode,
        }
    }

    fn extract_pid_marker(text: &str, marker: &str) -> Option<u32> {
        let mut search_from = 0;
        while let Some(rel) = text[search_from..].find(marker) {
            let start = search_from + rel + marker.len();
            let rest = &text[start..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            let after = &rest[digits.len()..];
            if !digits.is_empty()
                && (after.starts_with('\r') || after.starts_with('\n'))
                && let Ok(pid) = digits.parse::<u32>()
            {
                return Some(pid);
            }
            search_from = start;
        }
        None
    }

    fn spawn_and_read_markers(
        resolved: &ResolvedCommand,
        wait_for_parent: bool,
    ) -> (SpawnedPty, u32, Option<u32>) {
        let size = PtySize {
            rows: 24,
            cols: 120,
            pixel_width: 0,
            pixel_height: 0,
        };
        let spawned = spawn_managed_pty(resolved, None, size).expect("spawn_managed_pty");
        let mut reader = spawned.master.try_clone_reader().expect("clone reader");

        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });

        let mut collected = String::new();
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let clean = strip_ansi_sequences(&collected);
            let child_pid = extract_pid_marker(&clean, "CHILD_PID=");
            let parent_pid = extract_pid_marker(&clean, "PARENT_PID=");
            if let Some(cpid) = child_pid
                && (!wait_for_parent || parent_pid.is_some())
            {
                return (spawned, cpid, parent_pid);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!(
                    "timed out waiting for PID marker; captured output: {:?}",
                    clean
                );
            }
            if let Ok(chunk) = rx.recv_timeout(remaining) {
                collected.push_str(&String::from_utf8_lossy(&chunk));
            }
        }
    }

    #[test]
    fn service_mode_kills_detached_child_on_exit() {
        let mut guard = PidCleanupGuard::new();
        let script = "node -e \"const {spawn}=require('child_process');const c=spawn(process.execPath,['-e','setTimeout(()=>{},30000)'],{detached:true,stdio:'ignore',windowsHide:true});console.log('CHILD_PID='+c.pid);c.unref();\"";
        let resolved = make_resolved(RunMode::Service, script);
        let (mut spawned, child_pid, _) = spawn_and_read_markers(&resolved, false);
        guard.track(child_pid);

        let status = spawned.child.wait().expect("wait shell");
        assert_eq!(status.exit_code(), 0);
        drop(spawned);

        let deadline = Instant::now() + Duration::from_secs(2);
        while is_process_alive(child_pid) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !is_process_alive(child_pid),
            "service mode should terminate detached child PID {} when session closes",
            child_pid
        );
    }

    #[test]
    fn launcher_mode_keeps_detached_child_alive_on_exit() {
        let mut guard = PidCleanupGuard::new();
        let script = "node -e \"const {spawn}=require('child_process');const c=spawn(process.execPath,['-e','setTimeout(()=>{},30000)'],{detached:true,stdio:'ignore',windowsHide:true});console.log('CHILD_PID='+c.pid);c.unref();\"";
        let resolved = make_resolved(RunMode::Launcher, script);
        let (mut spawned, child_pid, _) = spawn_and_read_markers(&resolved, false);
        guard.track(child_pid);

        let status = spawned.child.wait().expect("wait shell");
        assert_eq!(status.exit_code(), 0);
        drop(spawned);

        thread::sleep(Duration::from_millis(800));
        assert!(
            is_process_alive(child_pid),
            "launcher mode should keep detached child PID {} alive after shell exit",
            child_pid
        );
    }

    #[test]
    fn launcher_mode_keeps_detached_child_alive_without_stdio_ignore() {
        let mut guard = PidCleanupGuard::new();
        let script = "node -e \"const {spawn}=require('child_process');const c=spawn(process.execPath,['-e','setTimeout(()=>{},30000)'],{detached:true,windowsHide:true});console.log('CHILD_PID='+c.pid);c.unref();process.exit(0);\"";
        let resolved = make_resolved(RunMode::Launcher, script);
        let started = Instant::now();
        let (mut spawned, child_pid, _) = spawn_and_read_markers(&resolved, false);
        guard.track(child_pid);

        let status = spawned.child.wait().expect("wait shell");
        assert_eq!(status.exit_code(), 0);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "launcher script should exit promptly without waiting for child timer"
        );
        drop(spawned);

        thread::sleep(Duration::from_millis(800));
        assert!(
            is_process_alive(child_pid),
            "launcher mode should keep detached child PID {} alive even without stdio:'ignore'",
            child_pid
        );
    }

    #[test]
    fn service_mode_stop_kills_detached_child() {
        let mut guard = PidCleanupGuard::new();
        let script = "node -e \"const {spawn}=require('child_process');const c=spawn(process.execPath,['-e','setTimeout(()=>{},30000)'],{detached:true,stdio:'ignore',windowsHide:true});console.log('PARENT_PID='+process.pid);console.log('CHILD_PID='+c.pid);c.unref();setTimeout(()=>{},30000);\"";
        let resolved = make_resolved(RunMode::Service, script);
        let (mut spawned, child_pid, parent_pid) = spawn_and_read_markers(&resolved, true);
        guard.track(child_pid);
        if let Some(ppid) = parent_pid {
            guard.track(ppid);
        }
        if let Some(shell_pid) = spawned.pid {
            guard.track(shell_pid);
        }

        let writer = spawned.master.take_writer().expect("take writer");
        let snap = SessionStopHandle {
            id: "test-stop-service".to_string(),
            session_id: 1,
            mode: RunMode::Service,
            writer: Arc::new(Mutex::new(writer)),
            pid: spawned.pid,
            exited: Arc::new((Mutex::new(false), Condvar::new())),
            job: spawned.job.clone(),
        };

        force_kill_process_tree(&snap);
        let _ = spawned.child.wait();
        drop(spawned);

        let deadline = Instant::now() + Duration::from_secs(2);
        while is_process_alive(child_pid) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !is_process_alive(child_pid),
            "stopping in service mode should kill detached child PID {}",
            child_pid
        );
    }

    #[test]
    fn launcher_mode_stop_does_not_kill_detached_child() {
        let mut guard = PidCleanupGuard::new();
        let script = "node -e \"const {spawn}=require('child_process');const c=spawn(process.execPath,['-e','setTimeout(()=>{},30000)'],{detached:true,stdio:'ignore',windowsHide:true});console.log('PARENT_PID='+process.pid);console.log('CHILD_PID='+c.pid);c.unref();setTimeout(()=>{},30000);\"";
        let resolved = make_resolved(RunMode::Launcher, script);
        let (mut spawned, child_pid, parent_pid) = spawn_and_read_markers(&resolved, true);
        guard.track(child_pid);
        if let Some(ppid) = parent_pid {
            guard.track(ppid);
        }
        if let Some(shell_pid) = spawned.pid {
            guard.track(shell_pid);
        }

        let writer = spawned.master.take_writer().expect("take writer");
        let snap = SessionStopHandle {
            id: "test-stop-launcher".to_string(),
            session_id: 2,
            mode: RunMode::Launcher,
            writer: Arc::new(Mutex::new(writer)),
            pid: spawned.pid,
            exited: Arc::new((Mutex::new(false), Condvar::new())),
            job: spawned.job.clone(),
        };

        force_kill_process_tree(&snap);
        let _ = spawned.child.wait();
        drop(spawned);

        thread::sleep(Duration::from_millis(800));
        assert!(
            is_process_alive(child_pid),
            "stopping launcher shell must not kill detached child PID {}",
            child_pid
        );
    }

    #[test]
    #[ignore = "Launches interactive notepad.exe GUI; run explicitly with --ignored --nocapture"]
    fn verify_notepad_service_vs_launcher() {
        let script = "node -e \"const {spawn}=require('child_process');const c=spawn('notepad.exe',[],{detached:true,stdio:'ignore'});console.log('CHILD_PID='+c.pid);c.unref();\"";

        // 1. Service mode: spawned child should be cleaned up on exit
        {
            let mut guard = PidCleanupGuard::new();
            let before_notepads = list_process_pids_by_name("Notepad.exe");
            let resolved = make_resolved(RunMode::Service, script);
            let (mut spawned, child_pid, _) = spawn_and_read_markers(&resolved, false);
            guard.track(child_pid);

            let status = spawned.child.wait().expect("wait service shell");
            assert_eq!(status.exit_code(), 0);
            drop(spawned);

            let deadline = Instant::now() + Duration::from_secs(2);
            while is_process_alive(child_pid) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(50));
            }
            let after_notepads = list_process_pids_by_name("Notepad.exe");
            let new_notepads: Vec<u32> = after_notepads
                .difference(&before_notepads)
                .copied()
                .collect();
            for &np in &new_notepads {
                guard.track(np);
            }
            let child_alive = is_process_alive(child_pid);
            println!(
                "[service] child_pid={} alive_after_exit={} new_notepad_pids={:?}",
                child_pid, child_alive, new_notepads
            );
            assert!(
                !child_alive,
                "service mode left child_pid {} alive",
                child_pid
            );
        }

        // 2. Launcher mode: spawned Notepad must survive shell exit
        {
            let mut guard = PidCleanupGuard::new();
            let before_notepads = list_process_pids_by_name("Notepad.exe");
            let resolved = make_resolved(RunMode::Launcher, script);
            let (mut spawned, child_pid, _) = spawn_and_read_markers(&resolved, false);
            guard.track(child_pid);

            let status = spawned.child.wait().expect("wait launcher shell");
            assert_eq!(status.exit_code(), 0);
            drop(spawned);

            thread::sleep(Duration::from_millis(1500));
            let after_notepads = list_process_pids_by_name("Notepad.exe");
            let new_notepads: Vec<u32> = after_notepads
                .difference(&before_notepads)
                .copied()
                .collect();
            for &np in &new_notepads {
                guard.track(np);
            }
            let child_alive = is_process_alive(child_pid);
            let any_new_notepad_alive = new_notepads.iter().any(|&pid| is_process_alive(pid));
            println!(
                "[launcher] child_pid={} alive_after_1500ms={} new_notepad_pids={:?} any_new_notepad_alive={}",
                child_pid, child_alive, new_notepads, any_new_notepad_alive
            );
            assert!(
                child_alive || any_new_notepad_alive,
                "launcher mode did not keep notepad alive (child_pid={}, new_notepads={:?})",
                child_pid,
                new_notepads
            );
        }
    }
}

#[test]
fn starting_cancellation_fences_old_generation() {
    let manager = PtyManager::new();
    let mut guard = manager.sessions.lock().unwrap();
    guard.insert("a".into(), SessionEntry::Starting { session_id: 1 });
    guard.insert("b".into(), SessionEntry::Starting { session_id: 2 });
    guard.insert("c".into(), SessionEntry::Launched);
    assert_eq!(cancel_starting(&mut guard, |id| id == "a"), ["a"]);
    guard.insert("a".into(), SessionEntry::Starting { session_id: 3 });
    drop(guard);
    assert!(!manager.owns_start("a", 1));
    assert!(manager.owns_start("a", 3));
    assert!(manager.owns_start("b", 2));
    assert_eq!(cancel_starting(&mut manager.sessions.lock().unwrap(), |_| true).len(), 2);
    assert_eq!(manager.get_all_statuses()["c"], ProjectStatus::Launched);
}

#[test]
fn history_delta_clear_and_truncation() {
    let manager = PtyManager::new();
    let mut history = SessionHistory::new();
    history.total_bytes = 12;
    history.marks.extend([(10, 100), (12, 200)]);
    history.buf.extend(b"abcd");
    manager.history.lock().unwrap().insert("x".into(), history);
    assert_eq!(manager.get_history("x", 10).data, BASE64.encode(b"cd"));
    assert_eq!(manager.get_history("x", 3).data, BASE64.encode(b"abcd"));
    assert_eq!(manager.get_history("x", 10).marks, [(12, 200)]);
    assert_eq!(manager.clear_history("x"), 12);
    assert!(manager.get_history("x", 0).marks.is_empty());
    assert_eq!(manager.get_history("x", 0).data, "");
    let mut buf = VecDeque::from(b"abcd\x1b[32mtest".to_vec());
    trim_history_buffer(&mut buf, 6);
    assert_eq!(buf, b"test");
}
