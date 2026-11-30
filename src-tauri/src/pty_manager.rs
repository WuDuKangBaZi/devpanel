use crate::config::{ResolvedCommand, RunMode};
use crate::i18n;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

const MAX_HISTORY_BYTES: usize = 256 * 1024;
const GRACEFUL_TIMEOUT_MS: u64 = 2500;
const OUTPUT_FLUSH_INTERVAL_MS: u64 = 16;
const OUTPUT_FLUSH_MAX_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ProjectStatus {
    Stopped,
    Starting,
    Running,
    Stopping,
    Launched,
}

#[derive(Debug, Clone, Serialize)]
pub struct PtyOutputEvent {
    pub id: String,
    pub data: String,
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PtyHistoryPayload {
    pub data: String,
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PtyStatusEvent {
    pub id: String,
    pub status: ProjectStatus,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PtyUrlEvent {
    pub id: String,
    pub url: Option<String>,
}

#[cfg(windows)]
mod win_job {
    use std::ffi::c_void;
    use std::mem::{offset_of, size_of};
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_MORE_DATA, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicProcessIdList,
        JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
        TerminateJobObject, JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    pub struct WindowsJob {
        handle: isize,
    }

    // Win32 Job HANDLE is safe to send/share across threads for assignment and termination.
    unsafe impl Send for WindowsJob {}
    unsafe impl Sync for WindowsJob {}

    impl WindowsJob {
        pub fn new() -> Option<Self> {
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return None;
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const c_void,
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 {
                    CloseHandle(handle);
                    return None;
                }
                Some(Self {
                    handle: handle as isize,
                })
            }
        }

        pub fn assign_pid(&self, pid: u32) -> bool {
            unsafe {
                let proc_handle = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
                if proc_handle.is_null() {
                    return false;
                }
                let ok = AssignProcessToJobObject(self.handle as HANDLE, proc_handle);
                CloseHandle(proc_handle);
                ok != 0
            }
        }

        pub fn terminate(&self) {
            unsafe {
                let _ = TerminateJobObject(self.handle as HANDLE, 1);
            }
        }

        pub fn list_pids(&self) -> Vec<u32> {
            const HEADER_BYTES: usize = offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
            const WORD_BYTES: usize = size_of::<usize>();
            let header_words = HEADER_BYTES.div_ceil(WORD_BYTES);
            let mut slot_cap: usize = 128;

            for attempt in 0..2 {
                let mut buf = vec![0usize; header_words + slot_cap];
                let byte_len = (buf.len() * WORD_BYTES) as u32;
                let mut returned: u32 = 0;

                let ok = unsafe {
                    QueryInformationJobObject(
                        self.handle as HANDLE,
                        JobObjectBasicProcessIdList,
                        buf.as_mut_ptr() as *mut c_void,
                        byte_len,
                        &mut returned,
                    )
                };

                let header = unsafe { &*(buf.as_ptr() as *const JOBOBJECT_BASIC_PROCESS_ID_LIST) };

                if ok != 0 {
                    let count = (header.NumberOfProcessIdsInList as usize).min(slot_cap);
                    let list_ptr = unsafe {
                        (buf.as_ptr() as *const u8).add(HEADER_BYTES) as *const usize
                    };
                    let mut pids = Vec::with_capacity(count);
                    for idx in 0..count {
                        let raw_pid = unsafe { *list_ptr.add(idx) };
                        if raw_pid > 0 && raw_pid <= u32::MAX as usize {
                            pids.push(raw_pid as u32);
                        }
                    }
                    return pids;
                }

                let err = unsafe { GetLastError() };
                if attempt == 0 && err == ERROR_MORE_DATA {
                    let assigned = header.NumberOfAssignedProcesses as usize;
                    slot_cap = assigned.saturating_add(32).clamp(128, 4096);
                    continue;
                }
                break;
            }

            Vec::new()
        }
    }

    impl Drop for WindowsJob {
        fn drop(&mut self) {
            unsafe {
                if self.handle != 0 {
                    CloseHandle(self.handle as HANDLE);
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct ActiveSessionProcessInfo {
    pub session_key: String,
    pub root_pid: Option<u32>,
    pub job_pids: Vec<u32>,
}

struct PtySession {
    session_id: u64,
    mode: RunMode,
    master: Arc<Mutex<Box<dyn MasterPty + Send>>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    pid: Option<u32>,
    status: ProjectStatus,
    exited: Arc<(Mutex<bool>, Condvar)>,
    #[cfg(windows)]
    job: Option<Arc<win_job::WindowsJob>>,
}

enum SessionEntry {
    Starting { session_id: u64 },
    Active(PtySession),
    Launched,
}

struct SpawnedPty {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    pid: Option<u32>,
    #[cfg(windows)]
    job: Option<Arc<win_job::WindowsJob>>,
}

fn spawn_managed_pty(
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
            let j = win_job::WindowsJob::new()?;
            if !j.assign_pid(p) {
                eprintln!("[DevPanel] warning: failed to assign PID {} to Job Object", p);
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

struct SessionHistory {
    buf: VecDeque<u8>,
    total_bytes: u64,
}

impl SessionHistory {
    fn new() -> Self {
        Self {
            buf: VecDeque::with_capacity(64 * 1024),
            total_bytes: 0,
        }
    }
}

pub struct PtyManager {
    sessions: Arc<Mutex<HashMap<String, SessionEntry>>>,
    history: Arc<Mutex<HashMap<String, SessionHistory>>>,
    subscribed_sessions: Arc<Mutex<HashSet<String>>>,
    detected_urls: Arc<Mutex<HashMap<String, String>>>,
    next_session_id: AtomicU64,
}

impl PtyManager {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            history: Arc::new(Mutex::new(HashMap::new())),
            subscribed_sessions: Arc::new(Mutex::new(HashSet::new())),
            detected_urls: Arc::new(Mutex::new(HashMap::new())),
            next_session_id: AtomicU64::new(1),
        }
    }

    pub fn get_all_statuses(&self) -> HashMap<String, ProjectStatus> {
        let Ok(guard) = self.sessions.lock() else {
            return HashMap::new();
        };
        guard
            .iter()
            .map(|(id, entry)| {
                let status = match entry {
                    SessionEntry::Starting { .. } => ProjectStatus::Starting,
                    SessionEntry::Active(s) => s.status,
                    SessionEntry::Launched => ProjectStatus::Launched,
                };
                (id.clone(), status)
            })
            .collect()
    }

    pub fn get_detected_urls(&self) -> HashMap<String, String> {
        self.detected_urls
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn get_active_session_processes(&self) -> Vec<ActiveSessionProcessInfo> {
        #[cfg(windows)]
        let collected: Vec<(String, Option<u32>, Option<Arc<win_job::WindowsJob>>)> = {
            let Ok(guard) = self.sessions.lock() else {
                return Vec::new();
            };
            guard
                .iter()
                .filter_map(|(id, entry)| match entry {
                    SessionEntry::Active(s) if s.status != ProjectStatus::Stopped => {
                        Some((id.clone(), s.pid, s.job.clone()))
                    }
                    _ => None,
                })
                .collect()
        };

        #[cfg(not(windows))]
        let collected: Vec<(String, Option<u32>)> = {
            let Ok(guard) = self.sessions.lock() else {
                return Vec::new();
            };
            guard
                .iter()
                .filter_map(|(id, entry)| match entry {
                    SessionEntry::Active(s) if s.status != ProjectStatus::Stopped => {
                        Some((id.clone(), s.pid))
                    }
                    _ => None,
                })
                .collect()
        };

        #[cfg(windows)]
        {
            collected
                .into_iter()
                .map(|(session_key, root_pid, job)| ActiveSessionProcessInfo {
                    session_key,
                    root_pid,
                    job_pids: job.map(|j| j.list_pids()).unwrap_or_default(),
                })
                .collect()
        }

        #[cfg(not(windows))]
        {
            collected
                .into_iter()
                .map(|(session_key, root_pid)| ActiveSessionProcessInfo {
                    session_key,
                    root_pid,
                    job_pids: Vec::new(),
                })
                .collect()
        }
    }

    pub fn set_subscription(&self, id: &str, subscribed: bool) {
        if let Ok(mut guard) = self.subscribed_sessions.lock() {
            if subscribed {
                guard.insert(id.to_string());
            } else {
                guard.remove(id);
            }
        }
    }

    pub fn get_history(&self, id: &str) -> PtyHistoryPayload {
        let Ok(guard) = self.history.lock() else {
            return PtyHistoryPayload {
                data: String::new(),
                seq: 0,
            };
        };
        let Some(hist) = guard.get(id) else {
            return PtyHistoryPayload {
                data: String::new(),
                seq: 0,
            };
        };
        let (first, second) = hist.buf.as_slices();
        let mut combined = Vec::with_capacity(hist.buf.len());
        combined.extend_from_slice(first);
        combined.extend_from_slice(second);
        PtyHistoryPayload {
            data: BASE64.encode(&combined),
            seq: hist.total_bytes,
        }
    }

    pub fn clear_history(&self, id: &str) {
        if let Ok(mut guard) = self.history.lock()
            && let Some(hist) = guard.get_mut(id)
        {
            hist.buf.clear();
        }
    }

    pub fn remove_project_history(&self, project_id: &str) {
        let prefix = format!("{}::", project_id);
        let matches = |key: &String| key == project_id || key.starts_with(&prefix);
        if let Ok(mut guard) = self.sessions.lock() {
            guard.retain(|k, entry| !matches(k) || !matches!(entry, SessionEntry::Launched));
        }
        if let Ok(mut guard) = self.history.lock() {
            guard.retain(|k, _| !matches(k));
        }
        if let Ok(mut guard) = self.detected_urls.lock() {
            guard.retain(|k, _| !matches(k));
        }
        if let Ok(mut guard) = self.subscribed_sessions.lock() {
            guard.retain(|k| !matches(k));
        }
    }

    fn cleanup_starting(&self, app: &AppHandle, session_key: &str, session_id: u64) {
        if let Ok(mut guard) = self.sessions.lock()
            && let Some(SessionEntry::Starting { session_id: sid }) = guard.get(session_key)
            && *sid == session_id
        {
            guard.remove(session_key);
        }
        emit_status(app, session_key, ProjectStatus::Stopped, None);
    }

    pub fn start_command(
        &self,
        app: &AppHandle,
        resolved: &ResolvedCommand,
        default_shell: Option<&str>,
        cols: u16,
        rows: u16,
    ) -> Result<(), String> {
        let session_key = &resolved.session_key;
        let session_id = {
            let mut guard = self
                .sessions
                .lock()
                .map_err(|_| i18n::tr("PTY 会话锁异常", "PTY session lock poisoned").to_string())?;
            if let Some(existing) = guard.get(session_key) {
                let busy = match existing {
                    SessionEntry::Starting { .. } => true,
                    SessionEntry::Active(s) => s.status != ProjectStatus::Stopped,
                    SessionEntry::Launched => false,
                };
                if busy {
                    return Err(if i18n::is_en() {
                        format!("\"{}\" is already running or transitioning", resolved.display_name)
                    } else {
                        format!("「{}」已在运行或正在切换状态", resolved.display_name)
                    });
                }
            }
            let sid = self.next_session_id.fetch_add(1, Ordering::SeqCst);
            guard.insert(
                session_key.clone(),
                SessionEntry::Starting { session_id: sid },
            );
            sid
        };

        let cwd_path = Path::new(&resolved.cwd);
        if !cwd_path.is_dir() {
            self.cleanup_starting(app, session_key, session_id);
            return Err(if i18n::is_en() {
                format!("Working directory does not exist: {}", resolved.cwd)
            } else {
                format!("工作目录不存在: {}", resolved.cwd)
            });
        }

        emit_status(app, session_key, ProjectStatus::Starting, None);

        let size = PtySize {
            rows: rows.max(2),
            cols: cols.max(2),
            pixel_width: 0,
            pixel_height: 0,
        };
        let spawned = match spawn_managed_pty(resolved, default_shell, size) {
            Ok(s) => s,
            Err(err) => {
                self.cleanup_starting(app, session_key, session_id);
                return Err(err);
            }
        };
        let SpawnedPty {
            master,
            mut child,
            pid,
            #[cfg(windows)]
            job,
        } = spawned;

        let reader = match master.try_clone_reader() {
            Ok(r) => r,
            Err(e) => {
                self.cleanup_starting(app, session_key, session_id);
                return Err(if i18n::is_en() {
                    format!("Failed to clone PTY reader: {}", e)
                } else {
                    format!("读取 PTY 输出流失败: {}", e)
                });
            }
        };
        let writer = match master.take_writer() {
            Ok(w) => w,
            Err(e) => {
                self.cleanup_starting(app, session_key, session_id);
                return Err(if i18n::is_en() {
                    format!("Failed to take PTY writer: {}", e)
                } else {
                    format!("获取 PTY 输入流失败: {}", e)
                });
            }
        };

        let exited = Arc::new((Mutex::new(false), Condvar::new()));

        if let Ok(mut urls) = self.detected_urls.lock()
            && urls.remove(session_key).is_some()
        {
            emit_url(app, session_key, None);
        }

        let has_prior_history = if let Ok(mut hist_map) = self.history.lock() {
            let entry = hist_map
                .entry(session_key.clone())
                .or_insert_with(SessionHistory::new);
            !entry.buf.is_empty()
        } else {
            false
        };

        if has_prior_history {
            let mut banner = match resolved.mode {
                RunMode::Service => i18n::tr(
                    "\r\n\x1b[2m─── [DevPanel] 启动进程 ───\x1b[0m\r\n",
                    "\r\n\x1b[2m─── [DevPanel] Starting process ───\x1b[0m\r\n",
                ),
                RunMode::Launcher => i18n::tr(
                    "\r\n\x1b[2m─── [DevPanel] 触发启动器 ───\x1b[0m\r\n",
                    "\r\n\x1b[2m─── [DevPanel] Launching command ───\x1b[0m\r\n",
                ),
            }
            .as_bytes()
            .to_vec();
            flush_output_batch(
                app,
                session_key,
                &self.history,
                &self.subscribed_sessions,
                &self.detected_urls,
                &mut banner,
            );
        }

        {
            let mut guard = self
                .sessions
                .lock()
                .map_err(|_| i18n::tr("PTY 会话锁异常", "PTY session lock poisoned").to_string())?;
            guard.insert(
                session_key.clone(),
                SessionEntry::Active(PtySession {
                    session_id,
                    mode: resolved.mode,
                    master: Arc::new(Mutex::new(master)),
                    writer: Arc::new(Mutex::new(writer)),
                    pid,
                    status: ProjectStatus::Running,
                    exited: Arc::clone(&exited),
                    #[cfg(windows)]
                    job,
                }),
            );
        }

        emit_status(app, session_key, ProjectStatus::Running, None);

        // Output reader + coalesced flusher threads
        let (chunk_tx, chunk_rx) = mpsc::channel::<Vec<u8>>();
        thread::spawn(move || {
            let mut reader = reader;
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if chunk_tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        let app_out = app.clone();
        let id_out = session_key.clone();
        let history_out = Arc::clone(&self.history);
        let subscribed_out = Arc::clone(&self.subscribed_sessions);
        let urls_out = Arc::clone(&self.detected_urls);
        thread::spawn(move || {
            let mut batch: Vec<u8> = Vec::with_capacity(OUTPUT_FLUSH_MAX_BYTES);
            while let Ok(first) = chunk_rx.recv() {
                batch.extend_from_slice(&first);

                let deadline = Instant::now() + Duration::from_millis(OUTPUT_FLUSH_INTERVAL_MS);
                while batch.len() < OUTPUT_FLUSH_MAX_BYTES {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    match chunk_rx.recv_timeout(remaining) {
                        Ok(more) => batch.extend_from_slice(&more),
                        Err(_) => break,
                    }
                }

                flush_output_batch(
                    &app_out,
                    &id_out,
                    &history_out,
                    &subscribed_out,
                    &urls_out,
                    &mut batch,
                );
            }
            if !batch.is_empty() {
                flush_output_batch(
                    &app_out,
                    &id_out,
                    &history_out,
                    &subscribed_out,
                    &urls_out,
                    &mut batch,
                );
            }
        });

        // Process waiter thread
        let app_wait = app.clone();
        let id_wait = session_key.clone();
        let run_mode = resolved.mode;
        let sessions_wait = Arc::clone(&self.sessions);
        let history_wait = Arc::clone(&self.history);
        let subscribed_wait = Arc::clone(&self.subscribed_sessions);
        let urls_wait = Arc::clone(&self.detected_urls);
        thread::spawn(move || {
            let exit_code = match child.wait() {
                Ok(status) => Some(status.exit_code() as i32),
                Err(_) => None,
            };

            {
                let (lock, cvar) = &*exited;
                if let Ok(mut done) = lock.lock() {
                    *done = true;
                    cvar.notify_all();
                }
            }

            let is_launcher_success = run_mode == RunMode::Launcher && exit_code == Some(0);
            let (updated, removed_entry) = if let Ok(mut guard) = sessions_wait.lock() {
                let matches = matches!(
                    guard.get(&id_wait),
                    Some(SessionEntry::Active(s)) if s.session_id == session_id
                );
                if matches {
                    let old = if is_launcher_success {
                        guard.insert(id_wait.clone(), SessionEntry::Launched)
                    } else {
                        guard.remove(&id_wait)
                    };
                    (true, old)
                } else {
                    (false, None)
                }
            } else {
                (false, None)
            };
            // Drop PTY/Job handles outside the session map lock.
            drop(removed_entry);

            if updated {
                let (exit_msg, next_status) = if is_launcher_success {
                    let msg = if i18n::is_en() {
                        "\r\n\x1b[2m─── [DevPanel] Launch triggered (exit 0, target running detached) ───\x1b[0m\r\n"
                            .to_string()
                    } else {
                        "\r\n\x1b[2m─── [DevPanel] 已完成触发 (exit 0，目标进程已独立运行) ───\x1b[0m\r\n"
                            .to_string()
                    };
                    (msg, ProjectStatus::Launched)
                } else {
                    let msg = match (i18n::is_en(), exit_code) {
                        (true, Some(code)) => format!(
                            "\r\n\x1b[2m─── [DevPanel] Process exited (exit {}) ───\x1b[0m\r\n",
                            code
                        ),
                        (true, None) => {
                            "\r\n\x1b[2m─── [DevPanel] Process exited ───\x1b[0m\r\n".to_string()
                        }
                        (false, Some(code)) => format!(
                            "\r\n\x1b[2m─── [DevPanel] 进程已退出 (exit {}) ───\x1b[0m\r\n",
                            code
                        ),
                        (false, None) => {
                            "\r\n\x1b[2m─── [DevPanel] 进程已退出 ───\x1b[0m\r\n".to_string()
                        }
                    };
                    (msg, ProjectStatus::Stopped)
                };
                let mut bytes = exit_msg.into_bytes();
                flush_output_batch(
                    &app_wait,
                    &id_wait,
                    &history_wait,
                    &subscribed_wait,
                    &urls_wait,
                    &mut bytes,
                );
                emit_status(&app_wait, &id_wait, next_status, exit_code);
            }
        });

        Ok(())
    }

    pub fn write_pty(&self, id: &str, data: &str) -> Result<(), String> {
        let writer = {
            let guard = self
                .sessions
                .lock()
                .map_err(|_| i18n::tr("PTY 会话锁异常", "PTY session lock poisoned").to_string())?;
            let entry = guard
                .get(id)
                .ok_or_else(|| i18n::tr("终端未运行", "Terminal is not running").to_string())?;
            let SessionEntry::Active(session) = entry else {
                return Err(match entry {
                    SessionEntry::Starting { .. } => {
                        i18n::tr("终端正在初始化", "Terminal is initializing").to_string()
                    }
                    SessionEntry::Launched | SessionEntry::Active(_) => {
                        i18n::tr("终端未运行", "Terminal is not running").to_string()
                    }
                });
            };
            Arc::clone(&session.writer)
        };

        let mut w = writer
            .lock()
            .map_err(|_| i18n::tr("写入锁异常", "PTY writer lock poisoned").to_string())?;
        w.write_all(data.as_bytes()).map_err(|e| {
            if i18n::is_en() {
                format!("Failed to write to PTY: {}", e)
            } else {
                format!("写入终端失败: {}", e)
            }
        })?;
        w.flush().map_err(|e| {
            if i18n::is_en() {
                format!("Failed to flush PTY input: {}", e)
            } else {
                format!("刷新终端输入失败: {}", e)
            }
        })?;
        Ok(())
    }

    pub fn resize_pty(&self, id: &str, cols: u16, rows: u16) -> Result<(), String> {
        let master = {
            let guard = self
                .sessions
                .lock()
                .map_err(|_| i18n::tr("PTY 会话锁异常", "PTY session lock poisoned").to_string())?;
            let Some(SessionEntry::Active(session)) = guard.get(id) else {
                return Ok(());
            };
            Arc::clone(&session.master)
        };

        let m = master
            .lock()
            .map_err(|_| i18n::tr("终端尺寸锁异常", "PTY master lock poisoned").to_string())?;
        m.resize(PtySize {
            rows: rows.max(2),
            cols: cols.max(2),
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| {
            if i18n::is_en() {
                format!("Failed to resize PTY: {}", e)
            } else {
                format!("调整终端尺寸失败: {}", e)
            }
        })
    }

    pub fn stop_project(&self, app: &AppHandle, id: &str) -> Result<(), String> {
        let snapshot = {
            let mut guard = self
                .sessions
                .lock()
                .map_err(|_| i18n::tr("PTY 会话锁异常", "PTY session lock poisoned").to_string())?;
            let Some(entry) = guard.get_mut(id) else {
                drop(guard);
                emit_status(app, id, ProjectStatus::Stopped, None);
                return Ok(());
            };
            let session = match entry {
                SessionEntry::Launched => {
                    guard.remove(id);
                    drop(guard);
                    emit_status(app, id, ProjectStatus::Stopped, None);
                    return Ok(());
                }
                SessionEntry::Starting { .. } => {
                    return Err(i18n::tr(
                        "终端正在初始化，请稍后再试",
                        "Terminal is still initializing, please try again shortly",
                    )
                    .to_string());
                }
                SessionEntry::Active(session) => session,
            };
            session.status = ProjectStatus::Stopping;
            SessionStopHandle {
                id: id.to_string(),
                session_id: session.session_id,
                mode: session.mode,
                writer: Arc::clone(&session.writer),
                pid: session.pid,
                exited: Arc::clone(&session.exited),
                #[cfg(windows)]
                job: session.job.clone(),
            }
        };

        emit_status(app, id, ProjectStatus::Stopping, None);

        // Stage 1: Send Ctrl+C (\x03)
        if let Ok(mut w) = snapshot.writer.lock() {
            let _ = w.write_all(b"\x03");
            let _ = w.flush();
        }

        // Wait up to 2.5s for graceful exit
        let exited_gracefully = wait_for_exit(
            &snapshot.exited,
            Duration::from_millis(GRACEFUL_TIMEOUT_MS),
        );

        // Stage 2: Force kill process tree if still alive
        if !exited_gracefully {
            force_kill_process_tree(&snapshot);
        }

        let removed_entry = if let Ok(mut guard) = self.sessions.lock() {
            let matches = matches!(
                guard.get(id),
                Some(SessionEntry::Active(s)) if s.session_id == snapshot.session_id
            );
            if matches {
                guard.remove(id)
            } else {
                None
            }
        } else {
            None
        };
        let removed = removed_entry.is_some();
        drop(removed_entry);

        if removed {
            let mut bytes = i18n::tr(
                "\r\n\x1b[2m─── [DevPanel] 已停止进程 ───\x1b[0m\r\n",
                "\r\n\x1b[2m─── [DevPanel] Process stopped ───\x1b[0m\r\n",
            )
            .as_bytes()
            .to_vec();
            flush_output_batch(
                app,
                id,
                &self.history,
                &self.subscribed_sessions,
                &self.detected_urls,
                &mut bytes,
            );
            emit_status(app, id, ProjectStatus::Stopped, None);
        }

        Ok(())
    }

    pub fn stop_project_sessions(&self, app: &AppHandle, project_id: &str) {
        let prefix = format!("{}::", project_id);
        self.stop_matching_sessions(app, |key| key == project_id || key.starts_with(&prefix));
    }

    pub fn stop_sessions(&self, app: &AppHandle, session_keys: &[String]) {
        if session_keys.is_empty() {
            return;
        }
        let key_set: HashSet<&str> = session_keys.iter().map(String::as_str).collect();
        self.stop_matching_sessions(app, |key| key_set.contains(key));
    }

    pub fn stop_all_projects(&self, app: &AppHandle) {
        self.stop_matching_sessions(app, |_| true);
    }

    fn stop_matching_sessions<F>(&self, app: &AppHandle, mut predicate: F)
    where
        F: FnMut(&str) -> bool,
    {
        let snapshots: Vec<SessionStopHandle> = {
            let Ok(mut guard) = self.sessions.lock() else {
                return;
            };
            guard
                .iter_mut()
                .filter(|(id, _)| predicate(id))
                .filter_map(|(id, entry)| {
                    let SessionEntry::Active(session) = entry else {
                        return None;
                    };
                    session.status = ProjectStatus::Stopping;
                    Some(SessionStopHandle {
                        id: id.clone(),
                        session_id: session.session_id,
                        mode: session.mode,
                        writer: Arc::clone(&session.writer),
                        pid: session.pid,
                        exited: Arc::clone(&session.exited),
                        #[cfg(windows)]
                        job: session.job.clone(),
                    })
                })
                .collect()
        };

        if snapshots.is_empty() {
            return;
        }

        // Stage 1: Parallel Ctrl+C to all matched running sessions
        for snap in &snapshots {
            emit_status(app, &snap.id, ProjectStatus::Stopping, None);
            if let Ok(mut w) = snap.writer.lock() {
                let _ = w.write_all(b"\x03");
                let _ = w.flush();
            }
        }

        // Shared 2.5s deadline across all exiting sessions
        let deadline = Instant::now() + Duration::from_millis(GRACEFUL_TIMEOUT_MS);
        for snap in &snapshots {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let done = if remaining.is_zero() {
                is_exited(&snap.exited)
            } else {
                wait_for_exit(&snap.exited, remaining)
            };
            if !done {
                force_kill_process_tree(snap);
            }
        }

        let mut stopped_ids = Vec::new();
        let mut removed_entries = Vec::new();
        if let Ok(mut guard) = self.sessions.lock() {
            for snap in &snapshots {
                let matches = matches!(
                    guard.get(&snap.id),
                    Some(SessionEntry::Active(s)) if s.session_id == snap.session_id
                );
                if matches {
                    if let Some(entry) = guard.remove(&snap.id) {
                        removed_entries.push(entry);
                    }
                    stopped_ids.push(snap.id.clone());
                }
            }
        }
        drop(removed_entries);

        for id in stopped_ids {
            let mut bytes = i18n::tr(
                "\r\n\x1b[2m─── [DevPanel] 已停止进程 ───\x1b[0m\r\n",
                "\r\n\x1b[2m─── [DevPanel] Process stopped ───\x1b[0m\r\n",
            )
            .as_bytes()
            .to_vec();
            flush_output_batch(
                app,
                &id,
                &self.history,
                &self.subscribed_sessions,
                &self.detected_urls,
                &mut bytes,
            );
            emit_status(app, &id, ProjectStatus::Stopped, None);
        }
    }
}

struct SessionStopHandle {
    id: String,
    session_id: u64,
    mode: RunMode,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    pid: Option<u32>,
    exited: Arc<(Mutex<bool>, Condvar)>,
    #[cfg(windows)]
    job: Option<Arc<win_job::WindowsJob>>,
}

fn build_shell_command(resolved: &ResolvedCommand, default_shell: Option<&str>) -> CommandBuilder {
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

fn trim_history_buffer(buf: &mut VecDeque<u8>, max_bytes: usize) {
    if buf.len() <= max_bytes {
        return;
    }
    let excess = buf.len() - max_bytes;
    buf.drain(..excess);

    // Advance past UTF-8 continuation bytes (10xxxxxx)
    while let Some(&b) = buf.front() {
        if (b & 0xC0) == 0x80 {
            buf.pop_front();
        } else {
            break;
        }
    }

    // Snap to next newline within 512 bytes so replayed output doesn't start mid-ANSI sequence
    let mut newline_idx = None;
    let scan_limit = buf.len().min(512);
    for (idx, &b) in buf.iter().take(scan_limit).enumerate() {
        if b == b'\n' {
            newline_idx = Some(idx);
            break;
        }
    }
    if let Some(idx) = newline_idx {
        buf.drain(..=idx);
    }
}

fn strip_ansi_sequences(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if c == '\x07' {
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn extract_local_url(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    if !(text.contains("http://") || text.contains("https://")) {
        return None;
    }
    let clean = strip_ansi_sequences(&text);
    for scheme in ["http://", "https://"] {
        let mut search_from = 0;
        while let Some(rel) = clean[search_from..].find(scheme) {
            let start = search_from + rel;
            let after_scheme = &clean[start + scheme.len()..];
            let lower = after_scheme.to_ascii_lowercase();
            let (normalized_host, host_len) = if lower.starts_with("localhost:") {
                ("localhost", "localhost".len())
            } else if lower.starts_with("127.0.0.1:") {
                ("127.0.0.1", "127.0.0.1".len())
            } else if lower.starts_with("0.0.0.0:") {
                ("localhost", "0.0.0.0".len())
            } else if lower.starts_with("[::1]:") {
                ("[::1]", "[::1]".len())
            } else {
                search_from = start + scheme.len();
                continue;
            };

            let after_colon = &after_scheme[host_len + 1..];
            let port_str: String = after_colon
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(port) = port_str.parse::<u16>()
                && port > 0
            {
                let rest = &after_colon[port_str.len()..];
                let suffix: String = rest
                    .chars()
                    .take_while(|c| {
                        !c.is_whitespace()
                            && !matches!(c, '"' | '\'' | '`' | '<' | '>' | ')' | ']' | ',' | ';')
                    })
                    .collect();
                let clean_suffix = if suffix == "/" { String::new() } else { suffix };
                return Some(format!("{}{}:{}{}", scheme, normalized_host, port, clean_suffix));
            }
            search_from = start + scheme.len();
        }
    }
    None
}

fn flush_output_batch(
    app: &AppHandle,
    id: &str,
    history: &Arc<Mutex<HashMap<String, SessionHistory>>>,
    subscribed_sessions: &Arc<Mutex<HashSet<String>>>,
    detected_urls: &Arc<Mutex<HashMap<String, String>>>,
    batch: &mut Vec<u8>,
) {
    if batch.is_empty() {
        return;
    }

    let seq = if let Ok(mut guard) = history.lock() {
        let hist = guard
            .entry(id.to_string())
            .or_insert_with(SessionHistory::new);
        hist.buf.extend(batch.iter().copied());
        trim_history_buffer(&mut hist.buf, MAX_HISTORY_BYTES);
        hist.total_bytes = hist.total_bytes.saturating_add(batch.len() as u64);
        hist.total_bytes
    } else {
        0
    };

    if let Some(found_url) = extract_local_url(batch)
        && let Ok(mut urls) = detected_urls.lock()
        && urls.get(id) != Some(&found_url)
    {
        urls.insert(id.to_string(), found_url.clone());
        drop(urls);
        emit_url(app, id, Some(found_url));
    }

    let is_subscribed = subscribed_sessions
        .lock()
        .map(|g| g.contains(id))
        .unwrap_or(false);

    if is_subscribed {
        let encoded = BASE64.encode(&batch);
        let _ = app.emit(
            "pty-output",
            PtyOutputEvent {
                id: id.to_string(),
                data: encoded,
                seq,
            },
        );
    }

    batch.clear();
}

fn emit_url(app: &AppHandle, id: &str, url: Option<String>) {
    let _ = app.emit(
        "pty-url-detected",
        PtyUrlEvent {
            id: id.to_string(),
            url,
        },
    );
}

pub(crate) fn refresh_tray_tooltip(app: &AppHandle) {
    if let Some(pty) = app.try_state::<PtyManager>()
        && let Some(tray) = app.tray_by_id("main-tray")
    {
        let active_count = pty
            .get_all_statuses()
            .values()
            .filter(|s| matches!(s, ProjectStatus::Running | ProjectStatus::Starting))
            .count();
        let tip = match (i18n::is_en(), active_count) {
            (true, n) if n > 0 => format!("DevPanel · {} running", n),
            (true, _) => "DevPanel · Idle".to_string(),
            (false, n) if n > 0 => format!("DevPanel · {} 个进程运行中", n),
            (false, _) => "DevPanel · 待机".to_string(),
        };
        let _ = tray.set_tooltip(Some(&tip));
    }
}

fn emit_status(app: &AppHandle, id: &str, status: ProjectStatus, exit_code: Option<i32>) {
    let _ = app.emit(
        "pty-status",
        PtyStatusEvent {
            id: id.to_string(),
            status,
            exit_code,
        },
    );
    refresh_tray_tooltip(app);
}

fn is_exited(exited: &Arc<(Mutex<bool>, Condvar)>) -> bool {
    let (lock, _) = &**exited;
    lock.lock().map(|g| *g).unwrap_or(true)
}

fn wait_for_exit(exited: &Arc<(Mutex<bool>, Condvar)>, timeout: Duration) -> bool {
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

fn force_kill_process_tree(snap: &SessionStopHandle) {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_history_on_clean_utf8_and_line_boundary() {
        let mut buf = VecDeque::new();
        buf.extend(b"first line\n\x1b[32m\xe4\xb8\xad\xe6\x96\x87\xe6\x97\xa5\xe5\xbf\x97\x1b[0m\nthird line ok\n");
        trim_history_buffer(&mut buf, 22);
        let kept: Vec<u8> = buf.into_iter().collect();
        let text = String::from_utf8(kept).expect("trimmed buffer should be valid UTF-8");
        assert_eq!(text, "third line ok\n");
    }

    #[test]
    fn extracts_local_urls_with_ansi_and_wildcards() {
        assert_eq!(
            extract_local_url(b"  \x1b[32m->\x1b[0m  Local:   \x1b[36mhttp://localhost:5173/\x1b[0m\n"),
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

    #[cfg(windows)]
    mod windows_process_mode_tests {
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
                let any_new_notepad_alive =
                    new_notepads.iter().any(|&pid| is_process_alive(pid));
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
}
