mod health;
pub use health::Readiness;
mod output;
mod process;
mod pump;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod win_job;

pub use output::extract_local_port;
pub use process::{is_local_port_in_use, wait_for_port_release};

use crate::config::{ResolvedCommand, RunMode};
use crate::i18n;
use crate::logger;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use output::{
    emit_status, emit_status_with_snapshot, emit_url, flush_output_batch, SessionHistory,
};
use portable_pty::{MasterPty, PtySize};
use process::{
    force_kill_process_tree, is_exited, spawn_managed_pty, wait_for_exit, SessionStopHandle,
    SpawnedPty,
};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

const GRACEFUL_TIMEOUT_MS: u64 = 2500;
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
    pub at: u64,
    pub id: String,
    pub data: String,
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PtyHistoryPayload {
    pub marks: Vec<(u64, u64)>,
    pub data: String,
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SessionConfigSnapshot {
    pub run: u64,
    pub health: Option<Box<crate::config::HealthCheck>>,
    pub command: String,
    pub cwd: String,
    pub shell: Option<String>,
    pub env: BTreeMap<String, String>,
    pub mode: RunMode,
}

impl SessionConfigSnapshot {
    fn from_resolved(resolved: &ResolvedCommand, run: u64) -> Self {
        Self {
            run,
            health: resolved.health.clone().map(Box::new),
            command: resolved.command.clone(),
            cwd: resolved.cwd.clone(),
            shell: resolved.shell.clone(),
            env: resolved.env.clone(),
            mode: resolved.mode,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PtyStatusEvent {
    pub id: String,
    pub status: ProjectStatus,
    pub exit_code: Option<i32>,
    pub config_snapshot: Option<SessionConfigSnapshot>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PtyUrlEvent {
    pub id: String,
    pub url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ActiveSessionProcessInfo {
    pub session_key: String,
    pub root_pid: Option<u32>,
    pub job_pids: Vec<u32>,
}

struct PtySession {
    probe: Option<Arc<health::Probe>>,
    process_done: Arc<AtomicBool>,
    session_id: u64,
    mode: RunMode,
    launched_config: SessionConfigSnapshot,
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

fn cancel_starting(
    sessions: &mut HashMap<String, SessionEntry>,
    mut matches: impl FnMut(&str) -> bool,
) -> Vec<String> {
    let mut cancelled = Vec::new();
    sessions.retain(|key, entry| {
        if matches(key) && matches!(entry, SessionEntry::Starting { .. }) {
            cancelled.push(key.clone());
            return false;
        }
        true
    });
    cancelled
}

pub struct PtyManager {
    // 状态变更与对应事件按顺序发布，等待进程退出期间不持锁。
    transitions: Arc<Mutex<()>>,
    restarts: Mutex<HashMap<String, u64>>,
    sessions: Arc<Mutex<HashMap<String, SessionEntry>>>,
    history: Arc<Mutex<HashMap<String, SessionHistory>>>,
    subscribed_sessions: Arc<Mutex<HashSet<String>>>,
    detected_urls: Arc<Mutex<HashMap<String, String>>>,
    next_session_id: AtomicU64,
}

impl PtyManager {
    pub fn new() -> Self {
        Self {
            transitions: Arc::new(Mutex::new(())),
            restarts: Mutex::new(HashMap::new()),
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

    pub fn get_detected_url(&self, session_key: &str) -> Option<String> {
        self.detected_urls
            .lock()
            .ok()
            .and_then(|g| g.get(session_key).cloned())
    }

    pub fn get_session_snapshots(&self) -> HashMap<String, SessionConfigSnapshot> {
        let Ok(guard) = self.sessions.lock() else {
            return HashMap::new();
        };
        guard
            .iter()
            .filter_map(|(id, entry)| match entry {
                SessionEntry::Active(s) if s.status != ProjectStatus::Stopped => {
                    Some((id.clone(), s.launched_config.clone()))
                }
                _ => None,
            })
            .collect()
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

    pub fn get_history(&self, id: &str, since: u64) -> PtyHistoryPayload {
        let Ok(guard) = self.history.lock() else {
            return PtyHistoryPayload {
                marks: Vec::new(),
                data: String::new(),
                seq: 0,
            };
        };
        let Some(hist) = guard.get(id) else {
            return PtyHistoryPayload {
                marks: Vec::new(),
                data: String::new(),
                seq: 0,
            };
        };
        let end = hist.total_bytes;
        let count = end.checked_sub(since).unwrap_or(end).min(hist.buf.len() as u64) as usize;
        let bytes: Vec<u8> = hist.buf.range(hist.buf.len()-count..).copied().collect();
        let marks = hist.marks.iter().filter(|(seq, _)| *seq > end - count as u64).copied().collect();
        drop(guard);
        PtyHistoryPayload { marks, data: BASE64.encode(bytes), seq: end }
    }

    pub fn clear_history(&self, id: &str) -> u64 {
        if let Ok(mut guard) = self.history.lock()
            && let Some(hist) = guard.get_mut(id)
        {
            hist.buf.clear();
            hist.marks.clear();
            return hist.total_bytes;
        }
        0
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

    pub fn prune_orphan_sessions(&self, app: &AppHandle, valid_keys: &HashSet<String>, scope: &str) -> usize {
        let keep = |key: &str| !crate::config::workspaces::belongs(key, scope)
            || valid_keys.contains(&key[scope.len()..]);
        let active_orphan_keys: Vec<String> = if let Ok(guard) = self.sessions.lock() {
            guard
                .iter()
                .filter(|(k, entry)| {
                    !keep(k.as_str())
                        && !matches!(entry, SessionEntry::Launched)
                })
                .map(|(k, _)| k.clone())
                .collect()
        } else {
            Vec::new()
        };

        if !active_orphan_keys.is_empty() {
            let active_set: HashSet<&str> =
                active_orphan_keys.iter().map(String::as_str).collect();
            self.stop_matching_sessions(app, |key| active_set.contains(key));
        }

        let _transition = self.transitions.lock().unwrap();
        self.restarts.lock().unwrap().retain(|id, _| keep(id));
        let mut launched_orphans = Vec::new();
        if let Ok(mut guard) = self.sessions.lock() {
            guard.retain(|k, entry| {
                if !keep(k.as_str()) && matches!(entry, SessionEntry::Launched) {
                    launched_orphans.push(k.clone());
                    false
                } else {
                    true
                }
            });
        }

        for k in &launched_orphans {
            emit_status(app, k, ProjectStatus::Stopped, None);
        }

        if let Ok(mut guard) = self.history.lock() {
            guard.retain(|k, _| keep(k.as_str()));
        }

        let mut removed_urls = Vec::new();
        if let Ok(mut guard) = self.detected_urls.lock() {
            guard.retain(|k, _| {
                if !keep(k.as_str()) {
                    removed_urls.push(k.clone());
                    false
                } else {
                    true
                }
            });
        }
        for k in removed_urls {
            emit_url(app, &k, None);
        }

        if let Ok(mut guard) = self.subscribed_sessions.lock() {
            guard.retain(|k| keep(k.as_str()));
        }

        active_orphan_keys.len() + launched_orphans.len()
    }

    fn cleanup_starting(&self, app: &AppHandle, session_key: &str, session_id: u64) {
        let _transition = self.transitions.lock().unwrap();
        if let Ok(mut guard) = self.sessions.lock()
            && let Some(SessionEntry::Starting { session_id: sid }) = guard.get(session_key)
            && *sid == session_id
        {
            guard.remove(session_key);
            drop(guard);
            emit_status(app, session_key, ProjectStatus::Stopped, None);
        }
    }

    pub fn reserve_start(&self, app: &AppHandle, resolved: &ResolvedCommand, restart: Option<u64>, requires: Option<&HashMap<String, u64>>) -> Result<u64, String> {
        let _transition = self.transitions.lock().unwrap();
        if app.state::<crate::ShutdownStarted>().0.load(Ordering::SeqCst) {
            return Err(i18n::tr("程序正在退出", "Shutting down").into());
        }
        let session_key = &resolved.session_key;
        if let Some(required) = requires {
            let current = self.readiness();
            if required.iter().any(|(key, run)| !current.get(key).is_some_and(|s| s.run == *run && s.phase == "ready")) {
                return Err(i18n::tr("依赖已退出或重启", "Dependency exited or restarted").into());
            }
        }
        if let Some(token) = restart {
            let mut restarts = self.restarts.lock().unwrap();
            if restarts.get(session_key) != Some(&token) {
                return Err(i18n::tr("重启已取消", "Restart cancelled").into());
            }
            restarts.remove(session_key);
        }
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

        emit_status(app, session_key, ProjectStatus::Starting, None);
        Ok(session_id)
    }

    fn owns_start(&self, key: &str, id: u64) -> bool {
        self.sessions.lock().is_ok_and(|guard| matches!(
            guard.get(key), Some(SessionEntry::Starting { session_id }) if *session_id == id
        ))
    }

    pub fn start_command(
        &self,
        app: &AppHandle,
        resolved: &ResolvedCommand,
        session_id: u64,
        default_shell: Option<&str>,
        cols: u16,
        rows: u16,
    ) -> Result<(), String> {
        let session_key = &resolved.session_key;
        let cancelled = || i18n::tr("启动已取消", "Start cancelled").to_string();
        let cwd_path = Path::new(&resolved.cwd);
        if !cwd_path.is_dir() {
            self.cleanup_starting(app, session_key, session_id);
            return Err(if i18n::is_en() {
                format!("Working directory does not exist: {}", resolved.cwd)
            } else {
                format!("工作目录不存在: {}", resolved.cwd)
            });
        }

        if !self.owns_start(session_key, session_id) {
            return Err(cancelled());
        }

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
                let _ = child.kill();
                let _ = child.wait();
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
                let _ = child.kill();
                let _ = child.wait();
                self.cleanup_starting(app, session_key, session_id);
                return Err(if i18n::is_en() {
                    format!("Failed to take PTY writer: {}", e)
                } else {
                    format!("获取 PTY 输入流失败: {}", e)
                });
            }
        };

        let transition = self.transitions.lock().unwrap();
        if !self.owns_start(session_key, session_id) {
            drop(transition);
            let _ = child.kill();
            let _ = child.wait();
            return Err(cancelled());
        }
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

        let snapshot = SessionConfigSnapshot::from_resolved(resolved, session_id);
        let finished = Arc::new(AtomicBool::new(false));
        let check = resolved.health.clone().filter(|_| resolved.mode == RunMode::Service);
        let keyword = check.as_ref().and_then(|c| c.keyword.clone());
        let probe = check.map(|c| health::Probe::start(session_id, c));
        let log_probe = probe.as_ref().map(Arc::downgrade);
        logger::info(
            "pty",
            &format!(
                "Starting session={} mode={:?} pid={:?} cwd={}",
                session_key, resolved.mode, pid, resolved.cwd
            ),
        );

        {
            let mut guard = self
                .sessions
                .lock()
                .map_err(|_| i18n::tr("PTY 会话锁异常", "PTY session lock poisoned").to_string())?;
            guard.insert(
                session_key.clone(),
                SessionEntry::Active(PtySession {
                    probe,
                    process_done: Arc::clone(&finished),
                    session_id,
                    mode: resolved.mode,
                    launched_config: snapshot.clone(),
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

        emit_status_with_snapshot(
            app,
            session_key,
            ProjectStatus::Running,
            None,
            Some(snapshot),
        );

        drop(transition);

        let (chunk_tx, chunk_rx) = mpsc::sync_channel(pump::SLOTS);
        let wake_output = chunk_tx.clone();
        let id_read = session_key.clone();
        thread::spawn(move || {
            pump::read_blocks(reader, chunk_tx, |count| {
                logger::warn("pty", &format!("会话 {id_read} 输出队列已满，累计等待 {count} 次"));
            });
        });

        let app_out = app.clone();
        let id_out = session_key.clone();
        let sessions_out = Arc::clone(&self.sessions);
        let transitions_out = Arc::clone(&self.transitions);
        let history_out = Arc::clone(&self.history);
        let subscribed_out = Arc::clone(&self.subscribed_sessions);
        let urls_out = Arc::clone(&self.detected_urls);
        let output_finished = Arc::clone(&finished);
        let (drained_tx, drained_rx) = mpsc::channel();
        thread::spawn(move || {
            let mut tail = Vec::new();
            pump::flush_blocks(chunk_rx, output_finished, |batch| {
                if let (Some(probe), Some(keyword)) = (log_probe.as_ref().and_then(|p| p.upgrade()), &keyword) {
                    probe.observe(keyword.as_bytes(), &mut tail, batch);
                }
                let _transition = transitions_out.lock().unwrap();
                if !matches!(sessions_out.lock().unwrap().get(&id_out),
                    Some(SessionEntry::Active(s)) if s.session_id == session_id)
                {
                    return false;
                }
                flush_output_batch(
                    &app_out, &id_out, &history_out, &subscribed_out, &urls_out, batch,
                );
                true
            });
            let _ = drained_tx.send(());
        });

        // Process waiter thread
        let app_wait = app.clone();
        let id_wait = session_key.clone();
        let run_mode = resolved.mode;
        let transitions_wait = Arc::clone(&self.transitions);
        let sessions_wait = Arc::clone(&self.sessions);
        let history_wait = Arc::clone(&self.history);
        let subscribed_wait = Arc::clone(&self.subscribed_sessions);
        let urls_wait = Arc::clone(&self.detected_urls);
        thread::spawn(move || {
            let exit_code = match child.wait() {
                Ok(status) => Some(status.exit_code() as i32),
                Err(_) => None,
            };

            // 启动器的独立子进程可能保留输出句柄，退出不无限等待 EOF。
            finished.store(true, Ordering::Release);
            let _ = wake_output.try_send(Vec::new());
            drop(wake_output);
            let _ = drained_rx.recv_timeout(Duration::from_millis(200));
            {
                let (lock, cvar) = &*exited;
                if let Ok(mut done) = lock.lock() {
                    *done = true;
                    cvar.notify_all();
                }
            }

            let _transition = transitions_wait.lock().unwrap();
            let is_launcher_success = run_mode == RunMode::Launcher && exit_code == Some(0);
            let (updated, removed_entry) = if let Ok(mut guard) = sessions_wait.lock() {
                let matches = matches!(
                    guard.get(&id_wait),
                    Some(SessionEntry::Active(s)) if s.session_id == session_id && s.status != ProjectStatus::Stopping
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
        // Windows 的 ConPTY 即便尺寸未变也会触发整屏重绘。
        #[cfg(windows)]
        if m.get_size().is_ok_and(|s| s.rows == rows.max(2) && s.cols == cols.max(2)) {
            return Ok(());
        }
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
        self.stop_one(app, id, None)
    }

    pub fn stop_for_restart(&self, app: &AppHandle, id: &str) -> Result<u64, String> {
        let token = self.next_session_id.fetch_add(1, Ordering::SeqCst);
        self.stop_one(app, id, Some(token))?;
        Ok(token)
    }

    fn stop_one(&self, app: &AppHandle, id: &str, restart: Option<u64>) -> Result<(), String> {
        let transition = self.transitions.lock().unwrap();
        // 停止旧进程和等待端口期间，单项或批量停止也能撤销重启意图。
        if let Some(token) = restart {
            self.restarts.lock().unwrap().insert(id.to_string(), token);
        } else {
            self.restarts.lock().unwrap().remove(id);
        }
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
                SessionEntry::Launched | SessionEntry::Starting { .. } => {
                    guard.remove(id);
                    drop(guard);
                    emit_status(app, id, ProjectStatus::Stopped, None);
                    return Ok(());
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

        drop(transition);
        // Stage 1: Send Ctrl+C (\x03)
        if let Ok(mut w) = snapshot.writer.try_lock() {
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
            logger::warn(
                "pty",
                &format!(
                    "Session {} did not exit gracefully in {}ms; force-killing process tree",
                    id, GRACEFUL_TIMEOUT_MS
                ),
            );
            force_kill_process_tree(&snapshot);
        } else {
            logger::info("pty", &format!("Session {} stopped gracefully", id));
        }

        let _transition = self.transitions.lock().unwrap();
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

    pub fn stop_workspace(&self, app: &AppHandle, scope: &str) {
        self.stop_matching_sessions(app, |key| crate::config::workspaces::belongs(key, scope));
    }

    pub fn stop_all_projects(&self, app: &AppHandle) {
        self.stop_matching_sessions(app, |_| true);
    }

    fn stop_matching_sessions<F>(&self, app: &AppHandle, mut predicate: F)
    where
        F: FnMut(&str) -> bool,
    {
        let transition = self.transitions.lock().unwrap();
        self.restarts.lock().unwrap().retain(|id, _| !predicate(id));
        let cancelled;
        let snapshots: Vec<SessionStopHandle> = {
            let Ok(mut guard) = self.sessions.lock() else {
                return;
            };
            cancelled = cancel_starting(&mut guard, &mut predicate);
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

        for id in cancelled {
            emit_status(app, &id, ProjectStatus::Stopped, None);
        }
        if snapshots.is_empty() {
            return;
        }

        // Stage 1: Parallel Ctrl+C to all matched running sessions
        for snap in &snapshots {
            emit_status(app, &snap.id, ProjectStatus::Stopping, None);
        }
        drop(transition);
        for snap in &snapshots {
            if let Ok(mut w) = snap.writer.try_lock() {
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

        let _transition = self.transitions.lock().unwrap();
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
