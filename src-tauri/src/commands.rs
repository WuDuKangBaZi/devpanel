use crate::config::{
    self, make_session_key, workspaces::{prefix, Workspaces}, ConfigPayload, ImportPreview, LaunchBinding,
    ProjectConfig, RunMode,
};
use crate::detector::{self, DetectedProject};
use crate::i18n::{self, TrayMenuState};
use crate::logger;
use crate::memory_monitor::{self, MemorySnapshot};
use crate::pty_manager::{
    self, ProjectStatus, PtyHistoryPayload, PtyManager, SessionConfigSnapshot,
};
use crate::CloseToTray;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

#[tauri::command]
pub fn get_config(spaces: State<'_, Workspaces>, workspace: Option<String>) -> Result<ConfigPayload, String> {
    let config = spaces.config(workspace.as_deref())?;
    Ok(config.get_payload())
}

#[tauri::command]
pub async fn save_project(
    app: AppHandle,
    spaces: State<'_, Workspaces>, workspace: Option<String>,
    project: ProjectConfig,
    previous_id: Option<String>,
    revision: u64,
) -> Result<ConfigPayload, String> {
    let config = spaces.config(workspace.as_deref())?;
    let scope = prefix(workspace.as_deref().unwrap_or("default"));
    let trimmed_prev = previous_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let new_id = project.id.trim().to_string();

    let payload = config.upsert_project(project, trimmed_prev.as_deref(), revision)?;
    if let Some(old_id) = trimmed_prev.as_ref()
        && old_id != &new_id
    {
        let app_clone = app.clone();
        let old_clone = format!("{scope}{old_id}");
        let _ = tauri::async_runtime::spawn_blocking(move || {
            let state = app_clone.state::<PtyManager>();
            state.stop_project_sessions(&app_clone, &old_clone);
            state.remove_project_history(&old_clone);
        })
        .await;
    }

    let valid_keys = config::collect_valid_session_keys(&payload.projects);
    let app_prune = app.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || {
        let state = app_prune.state::<PtyManager>();
        state.prune_orphan_sessions(&app_prune, &valid_keys, &scope);
    })
    .await;

    Ok(payload)
}

#[tauri::command]
pub async fn delete_project(
    app: AppHandle,
    spaces: State<'_, Workspaces>, workspace: Option<String>,
    id: String,
) -> Result<ConfigPayload, String> {
    let config = spaces.config(workspace.as_deref())?;
    let scope = prefix(workspace.as_deref().unwrap_or("default"));
    let app_clone = app.clone();
    let id_clone = format!("{scope}{id}");

    let payload = config.delete_project(&id)?;
    let _ = tauri::async_runtime::spawn_blocking(move || {
        let state = app_clone.state::<PtyManager>();
        state.stop_project_sessions(&app_clone, &id_clone);
        state.remove_project_history(&id_clone);
    })
    .await;

    Ok(payload)
}

#[tauri::command]
pub fn create_group(spaces: State<'_, Workspaces>, workspace: Option<String>, name: String) -> Result<ConfigPayload, String> {
    let config = spaces.config(workspace.as_deref())?;
    config.create_group(&name)
}

#[tauri::command]
pub fn rename_group(
    spaces: State<'_, Workspaces>, workspace: Option<String>,
    old_name: String,
    new_name: String,
) -> Result<ConfigPayload, String> {
    let config = spaces.config(workspace.as_deref())?;
    config.rename_group(&old_name, &new_name)
}

#[tauri::command]
pub fn delete_group(spaces: State<'_, Workspaces>, workspace: Option<String>, name: String) -> Result<ConfigPayload, String> {
    let config = spaces.config(workspace.as_deref())?;
    config.delete_group(&name)
}

#[tauri::command]
pub fn save_binding(
    spaces: State<'_, Workspaces>, workspace: Option<String>,
    binding: LaunchBinding,
    revision: u64,
) -> Result<ConfigPayload, String> {
    let config = spaces.config(workspace.as_deref())?;
    config.upsert_binding(binding, revision)
}

#[tauri::command]
pub fn delete_binding(spaces: State<'_, Workspaces>, workspace: Option<String>, id: String) -> Result<ConfigPayload, String> {
    let config = spaces.config(workspace.as_deref())?;
    config.delete_binding(&id)
}

#[tauri::command]
pub fn reorder_projects(
    spaces: State<'_, Workspaces>, workspace: Option<String>,
    ordered_ids: Vec<String>,
) -> Result<ConfigPayload, String> {
    let config = spaces.config(workspace.as_deref())?;
    config.reorder_projects(&ordered_ids)
}

#[tauri::command]
pub fn reorder_groups(
    spaces: State<'_, Workspaces>, workspace: Option<String>,
    ordered_names: Vec<String>,
) -> Result<ConfigPayload, String> {
    let config = spaces.config(workspace.as_deref())?;
    config.reorder_groups(&ordered_names)
}

#[tauri::command]
pub fn reorder_bindings(
    spaces: State<'_, Workspaces>, workspace: Option<String>,
    ordered_ids: Vec<String>,
) -> Result<ConfigPayload, String> {
    let config = spaces.config(workspace.as_deref())?;
    config.reorder_bindings(&ordered_ids)
}

fn check_export_path(path: &Path) -> Result<(), String> {
    let dir = config::config_dir()?.canonicalize().map_err(|e| e.to_string())?;
    let parent = path.parent().ok_or("Invalid path")?.canonicalize().map_err(|e| e.to_string())?;
    if path.is_symlink() || parent.starts_with(dir.join("config-history")) || parent.starts_with(dir.join("workspaces"))
        || (parent == dir && path.file_name().is_some_and(|n| n.eq_ignore_ascii_case("projects.json")))
    {
        return Err(i18n::tr("不能覆盖配置或本地历史", "Cannot overwrite configuration or local history").into());
    }
    Ok(())
}

#[tauri::command]
pub async fn export_config_file(
    app: AppHandle,
    spaces: State<'_, Workspaces>, workspace: Option<String>,
    include_env: Option<bool>,
) -> Result<Option<String>, String> {
    let config = spaces.config(workspace.as_deref())?;
    let json = config.export_json(include_env.unwrap_or(false))?;
    tauri::async_runtime::spawn_blocking(move || {
        let picked = app
            .dialog()
            .file()
            .set_title(i18n::tr("导出 DevPanel 配置", "Export DevPanel Config"))
            .set_file_name("devpanel-projects.json")
            .add_filter("JSON", &["json"])
            .blocking_save_file();
        let Some(file_path) = picked else {
            return Ok(None);
        };
        let path = file_path.into_path().map_err(|e| {
            if i18n::is_en() {
                format!("Failed to resolve save path: {}", e)
            } else {
                format!("无法解析保存路径: {}", e)
            }
        })?;
        check_export_path(&path)?;
        fs::write(&path, json).map_err(|e| {
            if i18n::is_en() {
                format!("Failed to write exported config: {}", e)
            } else {
                format!("写入导出文件失败: {}", e)
            }
        })?;
        Ok(Some(path.to_string_lossy().to_string()))
    })
    .await
    .map_err(|e| {
        if i18n::is_en() {
            format!("Export task failed: {}", e)
        } else {
            format!("导出任务异常: {}", e)
        }
    })?
}

#[tauri::command]
pub async fn preview_import_config_file(app: AppHandle, spaces: State<'_, Workspaces>, workspace: Option<String>, replace: Option<bool>) -> Result<Option<ImportPreview>, String> {
    let config = spaces.config(workspace.as_deref())?;
    let picked_file = tauri::async_runtime::spawn_blocking(move || {
        let picked = app
            .dialog()
            .file()
            .set_title(i18n::tr("导入 DevPanel 配置", "Import DevPanel Config"))
            .add_filter("JSON", &["json"])
            .blocking_pick_file();
        let Some(file_path) = picked else {
            return Ok::<Option<(String, String)>, String>(None);
        };
        let path = file_path.into_path().map_err(|e| {
            if i18n::is_en() {
                format!("Failed to resolve import path: {}", e)
            } else {
                format!("无法解析导入路径: {}", e)
            }
        })?;
        let raw = fs::read_to_string(&path).map_err(|e| {
            if i18n::is_en() {
                format!("Failed to read import file: {}", e)
            } else {
                format!("读取导入文件失败: {}", e)
            }
        })?;
        Ok(Some((path.to_string_lossy().to_string(), raw)))
    })
    .await
    .map_err(|e| {
        if i18n::is_en() {
            format!("Import task failed: {}", e)
        } else {
            format!("导入任务异常: {}", e)
        }
    })??;

    let Some((file_path, raw)) = picked_file else {
        return Ok(None);
    };

    let plan = config.plan(&raw, replace.unwrap_or(false), &Default::default())?;
    let mut preview = config::build_import_preview(file_path, raw)?;
    preview.auto_start_count = plan.auto_keys.len();
    for item in &mut preview.items {
        let key = make_session_key(&item.project_id, item.command_id.as_deref());
        item.auto_start = plan.auto_keys.contains(&key);
    }
    Ok(Some(preview))
}

#[tauri::command]
pub fn list_config_history(spaces: State<'_, Workspaces>, workspace: Option<String>) -> Result<Vec<String>, String> {
    let config = spaces.config(workspace.as_deref())?;
    config.history()
}

#[tauri::command]
pub async fn recover_config(app: AppHandle, spaces: State<'_, Workspaces>, workspace: Option<String>, backup: Option<String>, revision: u64) -> Result<ConfigPayload, String> {
    let config = spaces.config(workspace.as_deref())?;
    let scope = prefix(workspace.as_deref().unwrap_or("default"));
    let payload = config.recover(backup, revision)?;
    if payload.error.is_none() {
        let keys = config::collect_valid_session_keys(&payload.projects);
        let _ = tauri::async_runtime::spawn_blocking(move || {
            app.state::<PtyManager>().prune_orphan_sessions(&app, &keys, &scope);
        }).await;
    }
    Ok(payload)
}

#[tauri::command]
pub fn plan_import_config(spaces: State<'_, Workspaces>, workspace: Option<String>, raw_json: String, replace: bool, options: config::ImportOptions) -> Result<config::ImportPlan, String> {
    let config = spaces.config(workspace.as_deref())?;
    config.plan(&raw_json, replace, &options)
}

#[tauri::command]
pub async fn apply_import_config(
    app: AppHandle,
    spaces: State<'_, Workspaces>, workspace: Option<String>,
    raw_json: String,
    options: config::ImportOptions,
    replace: bool,
    strip_auto_start: Option<bool>,
) -> Result<ConfigPayload, String> {
    let config = spaces.config(workspace.as_deref())?;
    let scope = prefix(workspace.as_deref().unwrap_or("default"));
    let payload = config.import_json(&raw_json, replace, strip_auto_start.unwrap_or(true), options)?;
    let valid_keys = config::collect_valid_session_keys(&payload.projects);
    let app_prune = app.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || {
        let state = app_prune.state::<PtyManager>();
        state.prune_orphan_sessions(&app_prune, &valid_keys, &scope);
    })
    .await;
    Ok(payload)
}

#[tauri::command]
pub async fn import_config_file(
    app: AppHandle,
    spaces: State<'_, Workspaces>, workspace: Option<String>,
    replace: bool,
    strip_auto_start: Option<bool>,
) -> Result<Option<ConfigPayload>, String> {
    let config = spaces.config(workspace.as_deref())?;
    let scope = prefix(workspace.as_deref().unwrap_or("default"));
    let picked_content = tauri::async_runtime::spawn_blocking(move || {
        let picked = app
            .dialog()
            .file()
            .set_title(i18n::tr("导入 DevPanel 配置", "Import DevPanel Config"))
            .add_filter("JSON", &["json"])
            .blocking_pick_file();
        let Some(file_path) = picked else {
            return Ok::<Option<String>, String>(None);
        };
        let path = file_path.into_path().map_err(|e| {
            if i18n::is_en() {
                format!("Failed to resolve import path: {}", e)
            } else {
                format!("无法解析导入路径: {}", e)
            }
        })?;
        let raw = fs::read_to_string(&path).map_err(|e| {
            if i18n::is_en() {
                format!("Failed to read import file: {}", e)
            } else {
                format!("读取导入文件失败: {}", e)
            }
        })?;
        Ok(Some(raw))
    })
    .await
    .map_err(|e| {
        if i18n::is_en() {
            format!("Import task failed: {}", e)
        } else {
            format!("导入任务异常: {}", e)
        }
    })??;

    let Some(raw) = picked_content else {
        return Ok(None);
    };

    let payload = config.import_json(&raw, replace, strip_auto_start.unwrap_or(true), Default::default())?;
    let keys = config::collect_valid_session_keys(&payload.projects);
    let app = spaces.app_handle();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<PtyManager>().prune_orphan_sessions(&app, &keys, &scope);
    }).await.map_err(|e| e.to_string())?;
    Ok(Some(payload))
}

#[tauri::command]
pub async fn export_log_file(
    app: AppHandle,
    default_name: String,
    content: String,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let picked = app
            .dialog()
            .file()
            .set_title(i18n::tr("导出终端日志", "Export Terminal Log"))
            .set_file_name(&default_name)
            .add_filter(i18n::tr("日志文件", "Log Files"), &["log", "txt"])
            .blocking_save_file();
        let Some(file_path) = picked else {
            return Ok(None);
        };
        let path = file_path.into_path().map_err(|e| {
            if i18n::is_en() {
                format!("Failed to resolve save path: {}", e)
            } else {
                format!("无法解析保存路径: {}", e)
            }
        })?;
        check_export_path(&path)?;
        fs::write(&path, content).map_err(|e| {
            if i18n::is_en() {
                format!("Failed to write log file: {}", e)
            } else {
                format!("写入日志文件失败: {}", e)
            }
        })?;
        Ok(Some(path.to_string_lossy().to_string()))
    })
    .await
    .map_err(|e| {
        if i18n::is_en() {
            format!("Log export task failed: {}", e)
        } else {
            format!("导出日志任务异常: {}", e)
        }
    })?
}

#[tauri::command]
pub fn get_readiness(pty: State<'_, PtyManager>) -> HashMap<String, pty_manager::Readiness> {
    pty.readiness()
}

#[tauri::command]
pub fn get_all_statuses(pty: State<'_, PtyManager>) -> HashMap<String, ProjectStatus> {
    pty.get_all_statuses()
}

#[tauri::command]
pub fn get_detected_urls(pty: State<'_, PtyManager>) -> HashMap<String, String> {
    pty.get_detected_urls()
}

#[tauri::command]
pub fn get_session_snapshots(pty: State<'_, PtyManager>, workspace: Option<String>) -> HashMap<String, SessionConfigSnapshot> {
    let scope = prefix(workspace.as_deref().unwrap_or("default"));
    pty.get_session_snapshots().into_iter()
        .filter(|(key, _)| config::workspaces::belongs(key, &scope)).collect()
}

#[tauri::command]
pub fn set_pty_subscription(pty: State<'_, PtyManager>, id: String, subscribed: bool) {
    pty.set_subscription(&id, subscribed);
}

#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartContext {
    workspace: Option<String>,
    requires: Option<HashMap<String, u64>>,
    retry_revision: Option<u64>,
}

#[tauri::command]
pub async fn start_project(
    app: AppHandle,
    context: Option<StartContext>,
    id: String,
    command_id: Option<String>,
    default_shell: Option<String>,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let StartContext { workspace, requires, retry_revision } = context.unwrap_or_default();
    let config = app.state::<Workspaces>().config(workspace.as_deref())?;
    let scope = prefix(workspace.as_deref().unwrap_or("default"));
    let project = config.get_project(&id, retry_revision)?.ok_or_else(|| {
        if i18n::is_en() {
            format!("Project not found: {}", id)
        } else {
            format!("未找到项目: {}", id)
        }
    })?;
    let mut resolved = project.resolve_command(command_id.as_deref())?;
    resolved.session_key.insert_str(0, &scope);
    let session_id = app.state::<PtyManager>().reserve_start(&app, &resolved, None, requires.as_ref())?;
    tauri::async_runtime::spawn_blocking(move || {
        let pty = app.state::<PtyManager>();
        pty.start_command(&app, &resolved, session_id, default_shell.as_deref(), cols, rows)
    })
    .await
    .map_err(|e| {
        if i18n::is_en() {
            format!("Background task failed: {}", e)
        } else {
            format!("后台任务执行失败: {}", e)
        }
    })?
}

#[tauri::command]
pub async fn stop_project(
    app: AppHandle,
    id: String,
    command_id: Option<String>,
) -> Result<(), String> {
    let session_key = make_session_key(&id, command_id.as_deref());
    tauri::async_runtime::spawn_blocking(move || {
        let pty = app.state::<PtyManager>();
        pty.stop_project(&app, &session_key)
    })
    .await
    .map_err(|e| {
        if i18n::is_en() {
            format!("Background task failed: {}", e)
        } else {
            format!("后台任务执行失败: {}", e)
        }
    })?
}

#[tauri::command]
pub async fn stop_all_project_commands(app: AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let pty = app.state::<PtyManager>();
        pty.stop_project_sessions(&app, &id);
    })
    .await
    .map_err(|e| {
        if i18n::is_en() {
            format!("Background task failed: {}", e)
        } else {
            format!("后台任务执行失败: {}", e)
        }
    })
}

#[tauri::command]
pub async fn stop_sessions(app: AppHandle, session_keys: Vec<String>) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let pty = app.state::<PtyManager>();
        pty.stop_sessions(&app, &session_keys);
    })
    .await
    .map_err(|e| {
        if i18n::is_en() {
            format!("Background task failed: {}", e)
        } else {
            format!("后台任务执行失败: {}", e)
        }
    })
}

#[tauri::command]
pub async fn stop_all_projects(app: AppHandle, workspace: Option<String>) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let pty = app.state::<PtyManager>();
        pty.stop_workspace(&app, &prefix(workspace.as_deref().unwrap_or("default")));
    })
    .await
    .map_err(|e| {
        if i18n::is_en() {
            format!("Background task failed: {}", e)
        } else {
            format!("后台任务执行失败: {}", e)
        }
    })
}

#[tauri::command]
pub async fn restart_project(
    app: AppHandle,
    workspace: Option<String>,
    id: String,
    command_id: Option<String>,
    default_shell: Option<String>,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let config = app.state::<Workspaces>().config(workspace.as_deref())?;
    let scope = prefix(workspace.as_deref().unwrap_or("default"));
    let project = config.get_project(&id, None)?.ok_or_else(|| {
        if i18n::is_en() {
            format!("Project not found: {}", id)
        } else {
            format!("未找到项目: {}", id)
        }
    })?;
    let mut resolved = project.resolve_command(command_id.as_deref())?;
    resolved.session_key.insert_str(0, &scope);

    tauri::async_runtime::spawn_blocking(move || {
        let pty = app.state::<PtyManager>();
        let candidate_port = if resolved.mode == RunMode::Service {
            pty.get_detected_url(&resolved.session_key)
                .as_deref()
                .and_then(pty_manager::extract_local_port)
                .or_else(|| {
                    resolved
                        .url
                        .as_deref()
                        .and_then(pty_manager::extract_local_port)
                })
        } else {
            None
        };

        let token = pty.stop_for_restart(&app, &resolved.session_key)?;
        let session_id = pty.reserve_start(&app, &resolved, Some(token), None)?;

        if resolved.mode == RunMode::Service {
            if let Some(port) = candidate_port {
                if pty_manager::wait_for_port_release(port, Duration::from_millis(3000)) {
                    logger::info(
                        "restart",
                        &format!("session={} port={} released", resolved.session_key, port),
                    );
                } else {
                    logger::warn(
                        "restart",
                        &format!(
                            "session={} port={} still in use after 3000ms wait",
                            resolved.session_key, port
                        ),
                    );
                }
            } else {
                thread::sleep(Duration::from_millis(150));
            }
        }

        pty.start_command(&app, &resolved, session_id, default_shell.as_deref(), cols, rows)
    })
    .await
    .map_err(|e| {
        if i18n::is_en() {
            format!("Background task failed: {}", e)
        } else {
            format!("后台任务执行失败: {}", e)
        }
    })?
}

#[tauri::command]
pub fn write_pty(pty: State<'_, PtyManager>, id: String, data: String) -> Result<(), String> {
    pty.write_pty(&id, &data)
}

#[tauri::command]
pub fn resize_pty(
    pty: State<'_, PtyManager>,
    id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    pty.resize_pty(&id, cols, rows)
}

#[tauri::command]
pub fn get_pty_history(pty: State<'_, PtyManager>, id: String, since: Option<u64>) -> PtyHistoryPayload {
    pty.get_history(&id, since.unwrap_or(0))
}

#[tauri::command]
pub fn clear_pty_history(pty: State<'_, PtyManager>, id: String) -> u64 {
    pty.clear_history(&id)
}

#[tauri::command]
pub fn open_directory(app: AppHandle, path: String) -> Result<(), String> {
    app.opener().open_path(path, None::<&str>).map_err(|e| {
        if i18n::is_en() {
            format!("Failed to open directory: {}", e)
        } else {
            format!("打开目录失败: {}", e)
        }
    })
}

#[tauri::command]
pub fn open_in_editor(path: String, editor: Option<String>) -> Result<(), String> {
    let dir = Path::new(&path);
    if !dir.exists() {
        return Err(if i18n::is_en() {
            format!("Path does not exist: {}", path)
        } else {
            format!("路径不存在: {}", path)
        });
    }
    let bin = editor
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("code");

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let resolved_bin = if matches!(
            bin.to_ascii_lowercase().as_str(),
            "code" | "cursor" | "windsurf"
        ) {
            format!("{}.cmd", bin)
        } else {
            bin.to_string()
        };
        Command::new(&resolved_bin)
            .arg(&path)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .or_else(|_| {
                Command::new(bin)
                    .arg(&path)
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn()
            })
            .map_err(|e| {
                if i18n::is_en() {
                    format!("Failed to launch editor ({}): {}", bin, e)
                } else {
                    format!("无法启动编辑器 ({}): {}", bin, e)
                }
            })?;
    }

    #[cfg(not(windows))]
    {
        Command::new(bin).arg(&path).spawn().map_err(|e| {
            if i18n::is_en() {
                format!("Failed to launch editor ({}): {}", bin, e)
            } else {
                format!("无法启动编辑器 ({}): {}", bin, e)
            }
        })?;
    }

    Ok(())
}

#[tauri::command]
pub fn open_in_external_terminal(path: String, shell: Option<String>) -> Result<(), String> {
    let dir = Path::new(&path);
    if !dir.is_dir() {
        return Err(if i18n::is_en() {
            format!("Working directory does not exist: {}", path)
        } else {
            format!("工作目录不存在: {}", path)
        });
    }

    #[cfg(windows)]
    {
        let shell_bin = shell
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("powershell.exe");
        let lower = shell_bin.to_ascii_lowercase();
        if lower.contains("cmd") {
            Command::new("cmd.exe")
                .args(["/C", "start", "cmd.exe", "/K"])
                .current_dir(dir)
                .spawn()
                .map_err(|e| {
                    if i18n::is_en() {
                        format!("Failed to open external terminal: {}", e)
                    } else {
                        format!("打开外部终端失败: {}", e)
                    }
                })?;
        } else {
            let ps_bin = if lower.contains("pwsh") {
                "pwsh.exe"
            } else {
                "powershell.exe"
            };
            Command::new("cmd.exe")
                .args(["/C", "start", ps_bin, "-NoExit"])
                .current_dir(dir)
                .spawn()
                .map_err(|e| {
                    if i18n::is_en() {
                        format!("Failed to open external terminal: {}", e)
                    } else {
                        format!("打开外部终端失败: {}", e)
                    }
                })?;
        }
    }

    #[cfg(target_os = "macos")]
    {
        let _ = shell;
        Command::new("open")
            .args(["-a", "Terminal", &path])
            .spawn()
            .map_err(|e| {
                if i18n::is_en() {
                    format!("Failed to open external terminal: {}", e)
                } else {
                    format!("打开外部终端失败: {}", e)
                }
            })?;
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = shell;
        let mut launched = false;
        for term in [
            "x-terminal-emulator",
            "gnome-terminal",
            "konsole",
            "xfce4-terminal",
            "alacritty",
            "kitty",
        ] {
            if Command::new(term).current_dir(dir).spawn().is_ok() {
                launched = true;
                break;
            }
        }
        if !launched {
            return Err(
                i18n::tr(
                    "未找到可用的系统终端模拟器",
                    "No compatible system terminal emulator found",
                )
                .to_string(),
            );
        }
    }

    Ok(())
}

#[tauri::command]
pub fn open_url(app: AppHandle, url: String) -> Result<(), String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(
            i18n::tr(
                "仅支持打开 http:// 或 https:// 开头的地址",
                "Only http:// and https:// URLs are supported",
            )
            .to_string(),
        );
    }
    app.opener().open_url(trimmed, None::<&str>).map_err(|e| {
        if i18n::is_en() {
            format!("Failed to open browser: {}", e)
        } else {
            format!("打开浏览器失败: {}", e)
        }
    })
}

#[tauri::command]
pub async fn pick_project_directory(app: AppHandle) -> Result<Option<DetectedProject>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let picked = app
            .dialog()
            .file()
            .set_title(i18n::tr("选择项目目录", "Select Project Directory"))
            .blocking_pick_folder();
        let Some(file_path) = picked else {
            return Ok(None);
        };
        let path = file_path.into_path().map_err(|e| {
            if i18n::is_en() {
                format!("Failed to resolve selected folder: {}", e)
            } else {
                format!("无法解析所选目录路径: {}", e)
            }
        })?;
        let detected = detector::detect_project(&path)?;
        Ok(Some(detected))
    })
    .await
    .map_err(|e| {
        if i18n::is_en() {
            format!("Directory picker task failed: {}", e)
        } else {
            format!("目录选择任务异常: {}", e)
        }
    })?
}

#[tauri::command]
pub async fn detect_project_dir(cwd: String) -> Result<DetectedProject, String> {
    let trimmed = cwd.trim().to_string();
    if trimmed.is_empty() {
        return Err(
            i18n::tr("请先输入项目目录路径", "Please enter a project folder path").to_string(),
        );
    }
    tauri::async_runtime::spawn_blocking(move || detector::detect_project(Path::new(&trimmed)))
        .await
        .map_err(|e| {
            if i18n::is_en() {
                format!("Project detection task failed: {}", e)
            } else {
                format!("目录识别任务异常: {}", e)
            }
        })?
}

#[tauri::command]
pub fn set_close_to_tray(state: State<'_, CloseToTray>, enabled: bool) {
    state.0.store(enabled, Ordering::SeqCst);
}

#[tauri::command]
pub fn set_locale(app: AppHandle, locale: String) {
    let parsed = i18n::parse_locale(&locale);
    i18n::set_current_locale(parsed);
    if let Some(menu_state) = app.try_state::<TrayMenuState>() {
        let _ = menu_state
            .show_item
            .set_text(i18n::tr("显示窗口", "Show Window"));
        let _ = menu_state
            .quit_item
            .set_text(i18n::tr("彻底退出", "Quit DevPanel"));
    }
    pty_manager::refresh_tray_tooltip(&app);
}

#[tauri::command]
pub fn get_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

#[tauri::command]
pub async fn diagnose_port(pty: State<'_, PtyManager>, port: u16) -> Result<crate::ports::PortReport, String> {
    let sessions = pty.get_active_session_processes();
    tauri::async_runtime::spawn_blocking(move || crate::ports::diagnose(port, &sessions)).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn check_port_in_use(port: u16) -> bool {
    tauri::async_runtime::spawn_blocking(move || pty_manager::is_local_port_in_use(port))
        .await
        .unwrap_or(false)
}

#[tauri::command]
pub fn log_frontend_event(level: String, target: String, message: String) {
    match level.to_ascii_uppercase().as_str() {
        "ERROR" => logger::error(&target, &message),
        "WARN" => logger::warn(&target, &message),
        _ => logger::info(&target, &message),
    }
}

#[tauri::command]
pub fn open_logs_folder(app: AppHandle) -> Result<(), String> {
    let dir = logger::logs_dir()?;
    app.opener()
        .open_path(dir.to_string_lossy().to_string(), None::<&str>)
        .map_err(|e| {
            if i18n::is_en() {
                format!("Failed to open logs folder: {}", e)
            } else {
                format!("打开日志目录失败: {}", e)
            }
        })
}

#[tauri::command]
pub async fn get_memory_snapshot(
    workspace: Option<String>,
    pty: State<'_, PtyManager>,
    include_top_processes: Option<bool>,
    top_limit: Option<usize>,
) -> Result<MemorySnapshot, String> {
    let scope = prefix(workspace.as_deref().unwrap_or("default"));
    let mut active_sessions = pty.get_active_session_processes();
    active_sessions.retain(|s| config::workspaces::belongs(&s.session_key, &scope));
    for s in &mut active_sessions { s.session_key.drain(..scope.len()); }
    let include_top = include_top_processes.unwrap_or(false);
    let limit = top_limit.unwrap_or(30);

    tauri::async_runtime::spawn_blocking(move || {
        Ok(memory_monitor::collect_memory_snapshot(
            &active_sessions,
            include_top,
            limit,
        ))
    })
    .await
    .map_err(|e| format!("Memory monitor task failed: {}", e))?
}
