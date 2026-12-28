mod storage;
pub mod workspaces;
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RetryPolicy {
    pub limit: u8,
    pub delay_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HealthCheck {
    pub tcp: Option<u16>,
    pub http: Option<u16>,
    pub path: Option<String>,
    pub status: Option<u16>,
    pub contains: Option<String>,
    pub keyword: Option<String>,
    pub timeout_ms: u64,
    pub interval_ms: u64,
}

impl HealthCheck {
    fn validate(&self) -> Result<(), String> {
        if (self.tcp.is_none() && self.http.is_none() && self.keyword.is_none())
            || self.tcp == Some(0) || self.http == Some(0)
            || self.path.as_ref().is_some_and(|s| !s.starts_with('/') || s.len() > 2048 || !s.bytes().all(|b| b.is_ascii_graphic()))
            || self.status.is_some_and(|s| !(100..600).contains(&s))
            || self.contains.as_ref().is_some_and(|s| s.len() > 4096)
            || self.keyword.as_ref().is_some_and(|s| s.trim().is_empty() || s.len() > 512)
            || !(100..=3600000).contains(&self.timeout_ms)
            || !(100..=60000).contains(&self.interval_ms)
        {
            return Err(i18n::tr("请检查就绪条件、端口、路径和时间范围", "Check readiness conditions, ports, path and timing").into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod reliability_tests;
mod merge;
pub use merge::{ImportOptions, ImportPlan};
use crate::i18n;
use crate::logger;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

fn is_false(v: &bool) -> bool {
    !*v
}

fn clean_env_map(env: BTreeMap<String, String>) -> BTreeMap<String, String> {
    env.into_iter()
        .filter_map(|(k, v)| {
            let trimmed = k.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some((trimmed.to_string(), v))
            }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RunMode {
    #[default]
    Service,
    Launcher,
}

impl RunMode {
    pub fn is_default(&self) -> bool {
        matches!(self, Self::Service)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCommand {
    pub id: String,
    pub name: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_start: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<HealthCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<RetryPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<RunMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectConfig {
    pub id: String,
    pub name: String,
    pub cwd: String,
    #[serde(default)]
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<ProjectCommand>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "is_false", rename = "autoStart")]
    pub auto_start: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<HealthCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<RetryPolicy>,
    #[serde(default, skip_serializing_if = "RunMode::is_default")]
    pub mode: RunMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCommand {
    pub health: Option<HealthCheck>,
    pub session_key: String,
    pub project_id: String,
    pub command_id: Option<String>,
    pub display_name: String,
    pub cwd: String,
    pub command: String,
    pub shell: Option<String>,
    pub url: Option<String>,
    pub env: BTreeMap<String, String>,
    pub mode: RunMode,
}

pub fn make_session_key(project_id: &str, command_id: Option<&str>) -> String {
    match command_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(cid) => format!("{}::{}", project_id, cid),
        None => project_id.to_string(),
    }
}

pub fn resolve_command_cwd(project_cwd: &str, cmd_cwd: Option<&str>) -> String {
    let Some(sub) = cmd_cwd.map(str::trim).filter(|s| !s.is_empty()) else {
        return project_cwd.to_string();
    };
    let sub_path = Path::new(sub);
    if sub_path.is_absolute() {
        sub_path.to_string_lossy().to_string()
    } else {
        Path::new(project_cwd)
            .join(sub_path)
            .to_string_lossy()
            .to_string()
    }
}

impl ProjectConfig {
    pub fn resolve_command(&self, command_id: Option<&str>) -> Result<ResolvedCommand, String> {
        let requested_id = command_id.map(str::trim).filter(|s| !s.is_empty());

        if self.commands.is_empty() {
            if let Some(cid) = requested_id {
                return Err(if i18n::is_en() {
                    format!(
                        "Project \"{}\" has no multi-command list configured; cannot launch commandId \"{}\"",
                        self.name, cid
                    )
                } else {
                    format!(
                        "项目「{}」未配置多命令列表，无法按 commandId「{}」启动",
                        self.name, cid
                    )
                });
            }
            if self.command.trim().is_empty() {
                return Err(if i18n::is_en() {
                    format!("Project \"{}\" is missing a start command", self.name)
                } else {
                    format!("项目「{}」缺少启动命令", self.name)
                });
            }
            return Ok(ResolvedCommand {
                session_key: self.id.clone(),
                project_id: self.id.clone(),
                command_id: None,
                display_name: self.name.clone(),
                cwd: self.cwd.clone(),
                command: self.command.clone(),
                shell: self.shell.clone(),
                url: self.url.clone(),
                env: self.env.clone(),
                health: self.health.clone(),
                mode: self.mode,
            });
        }

        let cmd = match requested_id {
            Some(cid) => self.commands.iter().find(|c| c.id == cid).ok_or_else(|| {
                if i18n::is_en() {
                    format!("Launch mode \"{}\" not found in project \"{}\"", cid, self.name)
                } else {
                    format!("项目「{}」中未找到启动模式: {}", self.name, cid)
                }
            })?,
            None => &self.commands[0],
        };

        let mut merged_env = self.env.clone();
        for (k, v) in &cmd.env {
            merged_env.insert(k.clone(), v.clone());
        }

        Ok(ResolvedCommand {
            session_key: make_session_key(&self.id, Some(&cmd.id)),
            project_id: self.id.clone(),
            command_id: Some(cmd.id.clone()),
            display_name: format!("{} · {}", self.name, cmd.name),
            cwd: resolve_command_cwd(&self.cwd, cmd.cwd.as_deref()),
            command: cmd.command.clone(),
            shell: cmd.shell.clone().or_else(|| self.shell.clone()),
            url: cmd.url.clone().or_else(|| self.url.clone()),
            env: merged_env,
            health: cmd.health.clone().or_else(|| self.health.clone()),
            mode: cmd.mode.unwrap_or(self.mode),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BindingTarget {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LaunchBinding {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub targets: Vec<BindingTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependencies: Option<BTreeMap<String, Vec<String>>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub continue_independent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub sequential: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_start: bool,
}

impl LaunchBinding {
    pub fn remap_dependencies(&mut self, ids: &BTreeMap<String, String>) {
        let remap = |key: String| {
            let (id, suffix) = key.split_once("::").map_or((key.as_str(), None), |(p, c)| (p, Some(c)));
            ids.get(id).map(|p| make_session_key(p, suffix)).unwrap_or(key)
        };
        if let Some(edges) = self.dependencies.take() {
            self.dependencies = Some(edges.into_iter().map(|(k, v)|
                (remap(k), v.into_iter().map(remap).collect())).collect());
        }
    }
}

pub const CURRENT_SCHEMA_VERSION: u32 = 1;

pub type ConfigReloadCallback = Arc<dyn Fn(&ProjectsFile) + Send + Sync>;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectsFile {
    #[serde(default, rename = "schemaVersion", skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u32>,
    pub projects: Vec<ProjectConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<LaunchBinding>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPreviewItem {
    pub project_id: String,
    pub project_name: String,
    pub command_id: Option<String>,
    pub command_name: Option<String>,
    pub command: String,
    pub cwd: String,
    pub auto_start: bool,
    pub env_count: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPreview {
    pub file_path: String,
    pub raw_json: String,
    pub project_count: usize,
    pub group_count: usize,
    pub binding_count: usize,
    pub auto_start_count: usize,
    pub env_var_count: usize,
    pub items: Vec<ImportPreviewItem>,
}

pub fn collect_valid_session_keys(projects: &[ProjectConfig]) -> HashSet<String> {
    let mut keys = HashSet::new();
    for p in projects {
        if p.commands.is_empty() {
            keys.insert(p.id.clone());
        } else {
            for cmd in &p.commands {
                keys.insert(make_session_key(&p.id, Some(&cmd.id)));
            }
        }
    }
    keys
}

fn migrate_config_file(mut file: ProjectsFile) -> Result<ProjectsFile, String> {
    match file.schema_version {
        None | Some(0..=CURRENT_SCHEMA_VERSION) => {
            file.schema_version = Some(CURRENT_SCHEMA_VERSION);
            Ok(file)
        }
        Some(v) => Err(if i18n::is_en() {
            format!(
                "Config schemaVersion v{} is newer than supported v{}; please upgrade DevPanel",
                v, CURRENT_SCHEMA_VERSION
            )
        } else {
            format!(
                "配置文件版本 v{} 高于当前支持版本 v{}，请升级 DevPanel",
                v, CURRENT_SCHEMA_VERSION
            )
        }),
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigPayload {
    pub revision: u64,
    pub projects: Vec<ProjectConfig>,
    pub groups: Vec<String>,
    pub bindings: Vec<LaunchBinding>,
    pub config_path: String,
    pub error: Option<String>,
}

pub fn config_dir() -> Result<PathBuf, String> {
    let home = dirs::home_dir()
        .ok_or_else(|| i18n::tr("无法获取用户主目录", "Cannot determine user home directory").to_string())?;
    Ok(home.join(".dev-panel"))
}

pub fn default_projects() -> Vec<ProjectConfig> {
    let home_cwd = dirs::home_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "C:\\".to_string()
            } else {
                "/tmp".to_string()
            }
        });

    #[cfg(windows)]
    let (demo_shell, demo_cmd, sample_cmd) = (
        Some("powershell.exe".to_string()),
        "for ($i=1; $i -le 600; $i++) { Write-Host \"[Demo] tick #$i - $(Get-Date -Format HH:mm:ss)\" -ForegroundColor Cyan; Start-Sleep 1 }".to_string(),
        i18n::tr(
            "Write-Host '请在 ~/.dev-panel/projects.json 或左侧边栏修改为你的真实项目配置' -ForegroundColor Green; Start-Sleep 2",
            "Write-Host 'Edit ~/.dev-panel/projects.json or use the sidebar to add your real projects' -ForegroundColor Green; Start-Sleep 2",
        ).to_string(),
    );

    #[cfg(not(windows))]
    let (demo_shell, demo_cmd, sample_cmd) = (
        None,
        "i=1; while [ $i -le 600 ]; do printf \"\\033[36m[Demo] tick #%d - %s\\033[0m\\n\" \"$i\" \"$(date +%T)\"; i=$((i+1)); sleep 1; done".to_string(),
        i18n::tr(
            "printf \"\\033[32m请在 ~/.dev-panel/projects.json 或左侧边栏修改为你的真实项目配置\\033[0m\\n\"; sleep 2",
            "printf \"\\033[32mEdit ~/.dev-panel/projects.json or use the sidebar to add your real projects\\033[0m\\n\"; sleep 2",
        ).to_string(),
    );

    vec![
        ProjectConfig {
            id: "demo-ticker".to_string(),
            name: "Demo Ticker".to_string(),
            cwd: home_cwd.clone(),
            command: demo_cmd,
            shell: demo_shell.clone(),
            url: None,
            group: None,
            commands: Vec::new(),
            env: BTreeMap::new(),
            auto_start: false,
            health: None,
            retry: None,
            mode: RunMode::Service,
        },
        ProjectConfig {
            id: "sample-web".to_string(),
            name: "Sample Web App".to_string(),
            cwd: home_cwd,
            command: sample_cmd,
            shell: demo_shell,
            url: Some("http://localhost:5173".to_string()),
            group: None,
            commands: Vec::new(),
            env: BTreeMap::new(),
            auto_start: false,
            health: None,
            retry: None,
            mode: RunMode::Service,
        },
    ]
}

fn validate_project(p: &ProjectConfig) -> Result<(), String> {
    for policy in p.retry.iter().chain(p.commands.iter().filter_map(|c| c.retry.as_ref())) {
        if policy.limit > 20 || !(250..=60000).contains(&policy.delay_ms) {
            return Err(i18n::tr("重试次数应为 0–20，初始延迟为 250–60000 ms", "Use 0–20 retries and 250–60000 ms delay").into());
        }
    }
    for health in p.health.iter().chain(p.commands.iter().filter_map(|c| c.health.as_ref())) {
        health.validate()?;
    }
    if p.id.trim().is_empty() {
        return Err(i18n::tr("项目缺少有效的 id", "Project is missing a valid id").to_string());
    }
    if p.id.contains("::") {
        return Err(if i18n::is_en() {
            format!("Project '{}' id cannot contain '::'", p.id)
        } else {
            format!("项目 '{}' 的 id 不能包含 '::'", p.id)
        });
    }
    if p.name.trim().is_empty() {
        return Err(if i18n::is_en() {
            format!("Project '{}' is missing name", p.id)
        } else {
            format!("项目 '{}' 缺少 name", p.id)
        });
    }
    if p.cwd.trim().is_empty() {
        return Err(if i18n::is_en() {
            format!("Project '{}' is missing cwd", p.id)
        } else {
            format!("项目 '{}' 缺少 cwd", p.id)
        });
    }

    if p.commands.is_empty() {
        if p.command.trim().is_empty() {
            return Err(if i18n::is_en() {
                format!("Project '{}' is missing command", p.id)
            } else {
                format!("项目 '{}' 缺少 command", p.id)
            });
        }
    } else {
        let mut seen_cmds = HashSet::new();
        for (c_idx, cmd) in p.commands.iter().enumerate() {
            if cmd.id.trim().is_empty() {
                return Err(if i18n::is_en() {
                    format!("Command #{} in project '{}' is missing id", c_idx + 1, p.id)
                } else {
                    format!("项目 '{}' 的第 {} 个命令缺少 id", p.id, c_idx + 1)
                });
            }
            if cmd.id.contains("::") {
                return Err(if i18n::is_en() {
                    format!(
                        "Command '{}' id in project '{}' cannot contain '::'",
                        cmd.id, p.id
                    )
                } else {
                    format!("项目 '{}' 的命令 '{}' id 不能包含 '::'", p.id, cmd.id)
                });
            }
            if cmd.name.trim().is_empty() {
                return Err(if i18n::is_en() {
                    format!("Command '{}' in project '{}' is missing name", cmd.id, p.id)
                } else {
                    format!("项目 '{}' 的命令 '{}' 缺少 name", p.id, cmd.id)
                });
            }
            if cmd.command.trim().is_empty() {
                return Err(if i18n::is_en() {
                    format!(
                        "Command '{}' in project '{}' is missing command",
                        cmd.id, p.id
                    )
                } else {
                    format!("项目 '{}' 的命令 '{}' 缺少 command", p.id, cmd.id)
                });
            }
            if !seen_cmds.insert(cmd.id.clone()) {
                return Err(if i18n::is_en() {
                    format!("Project '{}' has duplicate command id: '{}'", p.id, cmd.id)
                } else {
                    format!("项目 '{}' 存在重复的命令 id: '{}'", p.id, cmd.id)
                });
            }
        }
    }

    Ok(())
}

fn normalize_groups(groups: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in groups {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn validate_and_normalize_binding(mut binding: LaunchBinding) -> Result<LaunchBinding, String> {
    binding.id = binding.id.trim().to_string();
    binding.name = binding.name.trim().to_string();
    binding.description = binding
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if binding.id.is_empty() {
        return Err(
            i18n::tr("绑定方案缺少有效的 id", "Launch binding is missing a valid id").to_string(),
        );
    }
    if binding.name.is_empty() {
        return Err(if i18n::is_en() {
            format!("Launch binding '{}' is missing name", binding.id)
        } else {
            format!("绑定方案 '{}' 缺少名称", binding.id)
        });
    }

    let mut seen_targets = HashSet::new();
    let mut normalized_targets = Vec::new();
    for t in binding.targets {
        let project_id = t.project_id.trim().to_string();
        if project_id.is_empty() {
            return Err(if i18n::is_en() {
                format!("Launch binding '{}' contains an empty projectId", binding.name)
            } else {
                format!("绑定方案 '{}' 包含空的 projectId", binding.name)
            });
        }
        let command_id = t
            .command_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if seen_targets.insert((project_id.clone(), command_id.clone())) {
            normalized_targets.push(BindingTarget {
                project_id,
                command_id,
            });
        }
    }

    if normalized_targets.is_empty() {
        return Err(if i18n::is_en() {
            format!(
                "Launch binding \"{}\" must include at least one target",
                binding.name
            )
        } else {
            format!("绑定方案「{}」至少需要选择一个启动项", binding.name)
        });
    }

    binding.targets = normalized_targets;
    Ok(binding)
}

pub fn parse_config_json(content: &str) -> Result<ProjectsFile, String> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err(i18n::tr("配置文件内容为空", "Configuration file is empty").to_string());
    }

    let raw_file = match serde_json::from_str::<ProjectsFile>(trimmed) {
        Ok(file) => file,
        Err(obj_err) => match serde_json::from_str::<Vec<ProjectConfig>>(trimmed) {
            Ok(list) => ProjectsFile {
                schema_version: None,
                projects: list,
                groups: Vec::new(),
                bindings: Vec::new(),
            },
            Err(_) => {
                return Err(if i18n::is_en() {
                    format!("JSON parse error: {}", obj_err)
                } else {
                    format!("JSON 解析失败: {}", obj_err)
                });
            }
        },
    };
    let mut file = migrate_config_file(raw_file)?;

    let mut seen_projects = HashSet::new();
    for (idx, p) in file.projects.iter_mut().enumerate() {
        p.id = p.id.trim().to_string();
        p.group = p
            .group
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        p.env = clean_env_map(std::mem::take(&mut p.env));
        for cmd in &mut p.commands {
            cmd.id = cmd.id.trim().to_string();
            cmd.env = clean_env_map(std::mem::take(&mut cmd.env));
        }
        validate_project(p).map_err(|err| {
            if i18n::is_en() {
                format!("Item #{} validation failed: {}", idx + 1, err)
            } else {
                format!("第 {} 项校验失败: {}", idx + 1, err)
            }
        })?;
        if !seen_projects.insert(p.id.clone()) {
            return Err(if i18n::is_en() {
                format!("Duplicate project id: '{}'", p.id)
            } else {
                format!("存在重复的项目 id: '{}'", p.id)
            });
        }
    }

    file.groups = normalize_groups(file.groups);
    for p in &file.projects {
        if let Some(ref g) = p.group
            && !file.groups.iter().any(|existing| existing == g)
        {
            file.groups.push(g.clone());
        }
    }

    let mut seen_bindings = HashSet::new();
    let mut normalized_bindings = Vec::with_capacity(file.bindings.len());
    for (idx, b) in file.bindings.into_iter().enumerate() {
        let normalized = validate_and_normalize_binding(b).map_err(|err| {
            if i18n::is_en() {
                format!("Binding #{} validation failed: {}", idx + 1, err)
            } else {
                format!("第 {} 个绑定方案校验失败: {}", idx + 1, err)
            }
        })?;
        if !seen_bindings.insert(normalized.id.clone()) {
            return Err(if i18n::is_en() {
                format!("Duplicate binding id: '{}'", normalized.id)
            } else {
                format!("存在重复的绑定方案 id: '{}'", normalized.id)
            });
        }
        normalized_bindings.push(normalized);
    }
    file.bindings = normalized_bindings;

    Ok(file)
}

pub fn ensure_config_file() -> Result<PathBuf, String> {
    let dir = config_dir()?;
    if !dir.exists() {
        fs::create_dir_all(&dir).map_err(|e| format!("创建配置目录失败: {}", e))?;
    }

    let path = dir.join("projects.json");
    if !path.exists() {
        let initial = ProjectsFile {
            schema_version: Some(CURRENT_SCHEMA_VERSION),
            projects: default_projects(),
            groups: Vec::new(),
            bindings: Vec::new(),
        };
        let json = serde_json::to_string_pretty(&initial)
            .map_err(|e| format!("序列化默认配置失败: {}", e))?;
        storage::save(&path, None, json.as_bytes(), false)?;
    }

    Ok(path)
}

fn conflict() -> String {
    i18n::tr("配置已变更，请重新加载后再试", "Configuration changed. Reload and retry.").into()
}

#[derive(Default)]
struct ConfigState {
    data: ProjectsFile,
    original: Option<Vec<u8>>,
    error: Option<String>,
    revision: u64,
}

impl ConfigState {
    fn reload(&mut self, path: &Path) -> bool {
        let read = fs::read(path);
        let parsed = match &read {
            Ok(bytes) => std::str::from_utf8(bytes).map_err(|e| e.to_string()).and_then(parse_config_json),
            Err(err) => Err(err.to_string()),
        };
        let bytes = read.ok();
        if self.revision != 0 && self.original == bytes && self.error.as_ref() == parsed.as_ref().err() {
            return false;
        }
        self.revision += 1;
        self.original = bytes;
        match parsed {
            Ok(data) => {
                self.data = data;
                self.error = None;
            }
            Err(err) => self.error = Some(err),
        }
        true
    }

    fn payload(&self, path: &Path) -> ConfigPayload {
        ConfigPayload {
            revision: self.revision,
            projects: self.data.projects.clone(),
            groups: self.data.groups.clone(),
            bindings: self.data.bindings.clone(),
            config_path: path.to_string_lossy().to_string(),
            error: self.error.clone(),
        }
    }
}

pub struct ConfigManager {
    config_path: PathBuf,
    state: Arc<Mutex<ConfigState>>,
    _watcher: Mutex<Option<RecommendedWatcher>>,
}

impl ConfigManager {
    fn open(app_handle: AppHandle, config_path: PathBuf, workspace: String, on_reload: ConfigReloadCallback) -> Result<Self, String> {
        let mut initial = ConfigState::default();
        initial.reload(&config_path);
        if initial.error.is_some() {
            logger::error("config", "配置加载失败，已锁定写入");
        }
        let state = Arc::new(Mutex::new(initial));
        let watcher = Self::start_watcher(app_handle, config_path.clone(), Arc::clone(&state), workspace, on_reload)?;
        Ok(Self { config_path, state, _watcher: Mutex::new(Some(watcher)) })
    }

    fn start_watcher(
        app_handle: AppHandle,
        config_path: PathBuf,
        state: Arc<Mutex<ConfigState>>,
        workspace: String,
        on_reload: ConfigReloadCallback,
    ) -> Result<RecommendedWatcher, String> {
        let watch_dir = config_path
            .parent()
            .ok_or_else(|| "无法解析配置目录".to_string())?
            .to_path_buf();

        let (tx, rx) = mpsc::channel::<()>();

        let mut watcher = notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
            if let Ok(event) = res {
                let is_relevant = !matches!(event.kind, EventKind::Access(_));
                if !is_relevant {
                    return;
                }
                let touches_target = event.paths.iter().any(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n.eq_ignore_ascii_case("projects.json"))
                        .unwrap_or(false)
                });
                if touches_target {
                    let _ = tx.send(());
                }
            }
        })
        .map_err(|e| format!("初始化配置文件监听器失败: {}", e))?;

        watcher
            .watch(&watch_dir, RecursiveMode::NonRecursive)
            .map_err(|e| format!("监听配置目录失败: {}", e))?;

        thread::spawn(move || {
            while rx.recv().is_ok() {
                // Debounce bursts of write/rename events
                while rx.recv_timeout(Duration::from_millis(200)).is_ok() {}

                let Ok(mut guard) = state.lock() else { break };
                if !guard.reload(&config_path) {
                    continue;
                }
                if guard.error.is_some() {
                    drop(guard);
                    thread::sleep(Duration::from_millis(80));
                    let Ok(mut retry) = state.lock() else { break };
                    retry.reload(&config_path);
                    guard = retry;
                }
                let payload = guard.payload(&config_path);
                let valid = guard.error.is_none().then(|| guard.data.clone());
                drop(guard);
                if let Some(data) = valid {
                    on_reload(&data);
                }
                let event = if workspace == "default" { "config-updated".into() } else { format!("config-updated-{workspace}") };
                let _ = app_handle.emit(&event, payload);
            }
        });
        Ok(watcher)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, ConfigState>, String> {
        self.state.lock().map_err(|_| i18n::tr("配置锁异常", "Config lock poisoned").into())
    }

    fn snapshot(&self) -> Result<(ProjectsFile, u64), String> {
        let guard = self.lock()?;
        if guard.error.is_some() {
            return Err(i18n::tr("配置只读，请在设置中重新加载或恢复备份", "Read-only. Reload or restore a backup in Settings.").into());
        }
        Ok((guard.data.clone(), guard.revision))
    }

    fn commit_update(&self, mut updated: ProjectsFile, revision: u64, restore: bool) -> Result<ConfigPayload, String> {
        updated.schema_version = Some(CURRENT_SCHEMA_VERSION);
        let json = serde_json::to_string_pretty(&updated).map_err(|e| e.to_string())?;
        let updated = parse_config_json(&json)?;
        let mut guard = self.lock()?;
        if guard.revision != revision || (!restore && guard.error.is_some()) {
            return Err(conflict());
        }
        storage::save(&self.config_path, guard.original.as_deref(), json.as_bytes(), guard.error.is_none())?;
        guard.data = updated;
        guard.original = Some(json.into_bytes());
        guard.revision += 1;
        guard.error = None;
        Ok(guard.payload(&self.config_path))
    }

    pub fn history(&self) -> Result<Vec<String>, String> {
        let _guard = self.lock()?;
        storage::list(&self.config_path)
    }

    pub fn recover(&self, backup: Option<String>, revision: u64) -> Result<ConfigPayload, String> {
        if let Some(name) = backup {
            let data = storage::restore_data(&self.config_path, &name)?;
            return self.commit_update(data, revision, true);
        }
        let mut guard = self.lock()?;
        guard.reload(&self.config_path);
        Ok(guard.payload(&self.config_path))
    }

    pub fn get_payload(&self) -> ConfigPayload {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).payload(&self.config_path)
    }

    pub fn get_project(&self, id: &str, revision: Option<u64>) -> Result<Option<ProjectConfig>, String> {
        let state = self.lock()?;
        if let Some(revision) = revision && (state.error.is_some() || state.revision != revision || fs::read(&self.config_path).ok() != state.original) {
            return Err(conflict());
        }
        Ok(state.data.projects.iter().find(|p| p.id == id).cloned())
    }

    pub fn upsert_project(
        &self,
        mut project: ProjectConfig,
        previous_id: Option<&str>,
        expected_revision: u64,
    ) -> Result<ConfigPayload, String> {
        project.id = project.id.trim().to_string();
        if !project.commands.is_empty() && project.command.trim().is_empty() {
            project.command = project.commands[0].command.clone();
        }
        project.group = project
            .group
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        project.env = clean_env_map(std::mem::take(&mut project.env));
        for cmd in &mut project.commands {
            cmd.env = clean_env_map(std::mem::take(&mut cmd.env));
        }
        validate_project(&project)?;

        let (mut updated, revision) = self.snapshot()?;

        if revision != expected_revision { return Err(conflict()); }
        if let Some(ref group_name) = project.group
            && !updated.groups.iter().any(|g| g == group_name)
        {
            updated.groups.push(group_name.clone());
        }

        let prev_trimmed = previous_id.map(str::trim).filter(|s| !s.is_empty());
        if let Some(old_id) = prev_trimmed
            && old_id != project.id
        {
            if updated.projects.iter().any(|p| p.id == project.id) {
                return Err(if i18n::is_en() {
                    format!("Project ID '{}' already exists", project.id)
                } else {
                    format!("项目 ID '{}' 已存在，请更换", project.id)
                });
            }
            let new_id = project.id.clone();
            if let Some(existing) = updated.projects.iter_mut().find(|p| p.id == old_id) {
                *existing = project;
            } else {
                updated.projects.push(project);
            }
            for binding in &mut updated.bindings {
                binding.remap_dependencies(&BTreeMap::from([(old_id.to_owned(), new_id.clone())]));
                for target in &mut binding.targets {
                    if target.project_id == old_id {
                        target.project_id = new_id.clone();
                    }
                }
            }
        } else if let Some(existing) = updated.projects.iter_mut().find(|p| p.id == project.id) {
            *existing = project;
        } else {
            updated.projects.push(project);
        }

        self.commit_update(updated, revision, false)
    }

    pub fn delete_project(&self, id: &str) -> Result<ConfigPayload, String> {
        let (mut updated, revision) = self.snapshot()?;

        updated.projects.retain(|p| p.id != id);
        for binding in &mut updated.bindings {
            binding.targets.retain(|t| t.project_id != id);
        }
        updated.bindings.retain(|b| !b.targets.is_empty());

        self.commit_update(updated, revision, false)
    }

    pub fn create_group(&self, name: &str) -> Result<ConfigPayload, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(
                i18n::tr("分组名称不能为空", "Group name cannot be empty").to_string(),
            );
        }

        let (mut updated, revision) = self.snapshot()?;

        if updated.groups.iter().any(|g| g == trimmed) {
            return Err(if i18n::is_en() {
                format!("Group \"{}\" already exists", trimmed)
            } else {
                format!("分组「{}」已存在", trimmed)
            });
        }

        updated.groups.push(trimmed.to_string());
        self.commit_update(updated, revision, false)
    }

    pub fn rename_group(&self, old_name: &str, new_name: &str) -> Result<ConfigPayload, String> {
        let old_trimmed = old_name.trim();
        let new_trimmed = new_name.trim();
        if old_trimmed.is_empty() || new_trimmed.is_empty() {
            return Err(
                i18n::tr("分组名称不能为空", "Group name cannot be empty").to_string(),
            );
        }

        let (mut updated, revision) = self.snapshot()?;

        let Some(pos) = updated.groups.iter().position(|g| g == old_trimmed) else {
            return Err(if i18n::is_en() {
                format!("Group \"{}\" not found", old_trimmed)
            } else {
                format!("未找到分组「{}」", old_trimmed)
            });
        };

        if old_trimmed == new_trimmed {
            return Ok(self.get_payload());
        }

        if updated.groups.iter().any(|g| g == new_trimmed) {
            return Err(if i18n::is_en() {
                format!("Group \"{}\" already exists", new_trimmed)
            } else {
                format!("分组「{}」已存在", new_trimmed)
            });
        }

        updated.groups[pos] = new_trimmed.to_string();
        for p in &mut updated.projects {
            if p.group.as_deref() == Some(old_trimmed) {
                p.group = Some(new_trimmed.to_string());
            }
        }

        self.commit_update(updated, revision, false)
    }

    pub fn delete_group(&self, name: &str) -> Result<ConfigPayload, String> {
        let trimmed = name.trim();
        let (mut updated, revision) = self.snapshot()?;

        updated.groups.retain(|g| g != trimmed);
        for p in &mut updated.projects {
            if p.group.as_deref() == Some(trimmed) {
                p.group = None;
            }
        }

        self.commit_update(updated, revision, false)
    }

    pub fn upsert_binding(&self, binding: LaunchBinding, expected_revision: u64) -> Result<ConfigPayload, String> {
        let normalized = validate_and_normalize_binding(binding)?;

        let (mut updated, revision) = self.snapshot()?;

        if revision != expected_revision { return Err(conflict()); }
        if let Some(existing) = updated.bindings.iter_mut().find(|b| b.id == normalized.id) {
            *existing = normalized;
        } else {
            updated.bindings.push(normalized);
        }

        self.commit_update(updated, revision, false)
    }

    pub fn delete_binding(&self, id: &str) -> Result<ConfigPayload, String> {
        let (mut updated, revision) = self.snapshot()?;

        updated.bindings.retain(|b| b.id != id);
        self.commit_update(updated, revision, false)
    }

    pub fn reorder_projects(&self, ordered_ids: &[String]) -> Result<ConfigPayload, String> {
        let (mut updated, revision) = self.snapshot()?;
        let mut remaining = std::mem::take(&mut updated.projects);
        let mut reordered = Vec::with_capacity(remaining.len());
        for id in ordered_ids {
            if let Some(pos) = remaining.iter().position(|p| &p.id == id) {
                reordered.push(remaining.remove(pos));
            }
        }
        reordered.extend(remaining);
        updated.projects = reordered;
        self.commit_update(updated, revision, false)
    }

    pub fn reorder_groups(&self, ordered_names: &[String]) -> Result<ConfigPayload, String> {
        let (mut updated, revision) = self.snapshot()?;
        let mut remaining = std::mem::take(&mut updated.groups);
        let mut reordered = Vec::with_capacity(remaining.len());
        for name in ordered_names {
            if let Some(pos) = remaining.iter().position(|g| g == name) {
                reordered.push(remaining.remove(pos));
            }
        }
        reordered.extend(remaining);
        updated.groups = reordered;
        self.commit_update(updated, revision, false)
    }

    pub fn reorder_bindings(&self, ordered_ids: &[String]) -> Result<ConfigPayload, String> {
        let (mut updated, revision) = self.snapshot()?;
        let mut remaining = std::mem::take(&mut updated.bindings);
        let mut reordered = Vec::with_capacity(remaining.len());
        for id in ordered_ids {
            if let Some(pos) = remaining.iter().position(|b| &b.id == id) {
                reordered.push(remaining.remove(pos));
            }
        }
        reordered.extend(remaining);
        updated.bindings = reordered;
        self.commit_update(updated, revision, false)
    }

    pub fn export_json(&self, include_env: bool) -> Result<String, String> {
        export_projects_json(&self.snapshot()?.0, include_env)
    }

    pub fn plan(&self, raw: &str, replace: bool, options: &ImportOptions) -> Result<ImportPlan, String> {
        let (current, revision) = self.snapshot()?;
        Ok(merge::prepare(current, raw, replace, false, options, revision)?.1)
    }

    pub fn import_json(
        &self,
        raw: &str,
        replace: bool,
        strip_auto_start: bool,
        options: ImportOptions,
    ) -> Result<ConfigPayload, String> {
        let (current, revision) = self.snapshot()?;
        if options.revision.is_some_and(|v| v != revision) {
            return Err(conflict());
        }
        let (updated, _) = merge::prepare(current, raw, replace, strip_auto_start, &options, revision)?;
        self.commit_update(updated, revision, false)
    }
}

pub fn export_projects_json(data: &ProjectsFile, include_env: bool) -> Result<String, String> {
    let mut exported = data.clone();
    exported.schema_version = Some(CURRENT_SCHEMA_VERSION);
    if !include_env {
        for p in &mut exported.projects {
            p.env.clear();
            for cmd in &mut p.commands {
                cmd.env.clear();
            }
        }
    }
    serde_json::to_string_pretty(&exported).map_err(|e| format!("序列化配置失败: {}", e))
}

pub fn build_import_preview(file_path: String, raw_json: String) -> Result<ImportPreview, String> {
    let parsed = parse_config_json(&raw_json)?;
    let mut items = Vec::new();
    let mut auto_start_count = 0usize;
    let mut env_var_count = 0usize;

    for p in &parsed.projects {
        env_var_count += p.env.len();
        if p.commands.is_empty() {
            if p.auto_start {
                auto_start_count += 1;
            }
            items.push(ImportPreviewItem {
                project_id: p.id.clone(),
                project_name: p.name.clone(),
                command_id: None,
                command_name: None,
                command: p.command.clone(),
                cwd: p.cwd.clone(),
                auto_start: p.auto_start,
                env_count: p.env.len(),
            });
        } else {
            for cmd in &p.commands {
                env_var_count += cmd.env.len();
                let item_auto_start = p.auto_start || cmd.auto_start;
                if item_auto_start {
                    auto_start_count += 1;
                }
                let resolved = p.resolve_command(Some(&cmd.id))?;
                items.push(ImportPreviewItem {
                    project_id: p.id.clone(),
                    project_name: p.name.clone(),
                    command_id: Some(cmd.id.clone()),
                    command_name: Some(cmd.name.clone()),
                    command: resolved.command,
                    cwd: resolved.cwd,
                    auto_start: item_auto_start,
                    env_count: resolved.env.len(),
                });
            }
        }
    }

    for b in &parsed.bindings {
        if b.auto_start {
            auto_start_count += 1;
        }
    }

    Ok(ImportPreview {
        file_path,
        raw_json,
        project_count: parsed.projects.len(),
        group_count: parsed.groups.len(),
        binding_count: parsed.bindings.len(),
        auto_start_count,
        env_var_count,
        items,
    })
}

#[cfg(test)]
fn apply_import_to_file(current: ProjectsFile, raw: &str, replace: bool, strip: bool) -> Result<ProjectsFile, String> {
    Ok(merge::prepare(current, raw, replace, strip, &ImportOptions::default(), 0)?.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_projects_json(content: &str) -> Result<Vec<ProjectConfig>, String> {
        parse_config_json(content).map(|f| f.projects)
    }

    #[test]
    fn parses_object_wrapped_projects() {
        let json = r#"{
            "projects": [
                {
                    "id": "web",
                    "name": "Web",
                    "cwd": "D:/Code/web",
                    "command": "npm run dev",
                    "shell": "powershell.exe",
                    "url": "http://localhost:5173",
                    "group": "Frontend"
                }
            ]
        }"#;
        let parsed = parse_projects_json(json).expect("should parse object wrapper");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "web");
        assert_eq!(parsed[0].group.as_deref(), Some("Frontend"));
    }

    #[test]
    fn parses_plain_array_projects() {
        let json = r#"[
            {
                "id": "api",
                "name": "API",
                "cwd": "D:/Code/api",
                "command": "cargo run"
            }
        ]"#;
        let parsed = parse_projects_json(json).expect("should parse plain array");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "api");
        assert_eq!(parsed[0].shell, None);
    }

    #[test]
    fn rejects_invalid_or_duplicate_projects() {
        assert!(parse_projects_json("{ invalid json").is_err());
        let dup = r#"{
            "projects": [
                { "id": "dup", "name": "A", "cwd": "D:/a", "command": "echo 1" },
                { "id": "dup", "name": "B", "cwd": "D:/b", "command": "echo 2" }
            ]
        }"#;
        assert!(parse_projects_json(dup).is_err());
    }

    #[test]
    fn parses_multi_command_projects_with_or_without_top_command() {
        let json = r#"{
            "projects": [
                {
                    "id": "rpa-edge",
                    "name": "liyin-rpa-edge",
                    "cwd": "D:/Code/liyin-rpa-edge",
                    "commands": [
                        { "id": "studio", "name": "Studio Dev", "command": "npm run dev" },
                        { "id": "tray", "name": "Agent Tray", "command": "cargo run -p liyin-agent-app", "cwd": "agent-host" }
                    ]
                }
            ]
        }"#;
        let parsed = parse_projects_json(json).expect("should parse multi-command project");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].commands.len(), 2);
        assert_eq!(parsed[0].command, "");

        let first = parsed[0].resolve_command(None).unwrap();
        assert_eq!(first.session_key, "rpa-edge::studio");
        assert_eq!(first.cwd, "D:/Code/liyin-rpa-edge");
        assert_eq!(first.command, "npm run dev");

        let second = parsed[0].resolve_command(Some("tray")).unwrap();
        assert_eq!(second.session_key, "rpa-edge::tray");
        assert_eq!(
            PathBuf::from(&second.cwd),
            Path::new("D:/Code/liyin-rpa-edge").join("agent-host")
        );
        assert_eq!(second.command, "cargo run -p liyin-agent-app");
    }

    #[test]
    fn rejects_duplicate_or_invalid_command_ids() {
        let dup_cmd = r#"{
            "projects": [
                {
                    "id": "proj",
                    "name": "Proj",
                    "cwd": "D:/proj",
                    "commands": [
                        { "id": "dev", "name": "A", "command": "npm run dev" },
                        { "id": "dev", "name": "B", "command": "npm run start" }
                    ]
                }
            ]
        }"#;
        assert!(parse_projects_json(dup_cmd).is_err());

        let bad_cmd_id = r#"{
            "projects": [
                {
                    "id": "proj",
                    "name": "Proj",
                    "cwd": "D:/proj",
                    "commands": [
                        { "id": "a::b", "name": "A", "command": "npm run dev" }
                    ]
                }
            ]
        }"#;
        assert!(parse_projects_json(bad_cmd_id).is_err());
    }

    #[test]
    fn resolves_single_and_multi_command_with_fallbacks() {
        let single = ProjectConfig {
            id: "web".to_string(),
            name: "Web".to_string(),
            cwd: "D:/web".to_string(),
            command: "npm run dev".to_string(),
            shell: Some("pwsh.exe".to_string()),
            url: Some("http://localhost:5173".to_string()),
            group: None,
            commands: Vec::new(),
            env: BTreeMap::from([
                ("NODE_ENV".to_string(), "development".to_string()),
                ("PORT".to_string(), "5173".to_string()),
            ]),
            auto_start: false,
            health: None,
            retry: None,
            mode: RunMode::Service,
        };
        let res = single.resolve_command(None).unwrap();
        assert_eq!(res.session_key, "web");
        assert_eq!(res.command_id, None);
        assert_eq!(res.env.get("PORT").map(String::as_str), Some("5173"));
        assert!(single.resolve_command(Some("other")).is_err());

        let multi = ProjectConfig {
            id: "edge".to_string(),
            name: "Edge".to_string(),
            cwd: "D:/edge".to_string(),
            command: "npm run dev".to_string(),
            shell: Some("powershell.exe".to_string()),
            url: Some("http://localhost:3000".to_string()),
            group: None,
            env: BTreeMap::from([
                ("SHARED".to_string(), "base".to_string()),
                ("PORT".to_string(), "3000".to_string()),
            ]),
            auto_start: false,
            health: None,
            retry: None,
            mode: RunMode::Service,
            commands: vec![
                ProjectCommand {
                    id: "api".to_string(),
                    name: "API".to_string(),
                    command: "cargo run".to_string(),
                    cwd: Some("D:/other-dir".to_string()),
                    shell: Some("cmd.exe".to_string()),
                    url: None,
                    env: BTreeMap::from([("PORT".to_string(), "8080".to_string())]),
                    auto_start: true,
                    health: None,
                    retry: None,
                    mode: None,
                },
            ],
        };
        let abs_res = multi.resolve_command(Some("api")).unwrap();
        assert_eq!(abs_res.session_key, "edge::api");
        assert_eq!(abs_res.shell.as_deref(), Some("cmd.exe"));
        assert_eq!(abs_res.url.as_deref(), Some("http://localhost:3000"));
        assert_eq!(abs_res.cwd, "D:/other-dir");
        assert_eq!(abs_res.env.get("SHARED").map(String::as_str), Some("base"));
        assert_eq!(abs_res.env.get("PORT").map(String::as_str), Some("8080"));
    }

    #[test]
    fn parses_config_with_custom_groups_and_bindings() {
        let json = r#"{
            "groups": ["OMS", "RPA"],
            "projects": [
                { "id": "oms-srv", "name": "OMS Server", "cwd": "D:/oms", "command": "mvn spring-boot:run", "group": "OMS" },
                {
                    "id": "rpa-edge",
                    "name": "RPA Edge",
                    "cwd": "D:/rpa",
                    "group": "RPA",
                    "commands": [
                        { "id": "studio", "name": "Studio", "command": "npm run dev" },
                        { "id": "agent", "name": "Agent", "command": "cargo run -p liyin-agent-app", "cwd": "agent-host" }
                    ]
                }
            ],
            "bindings": [
                {
                    "id": "fullstack",
                    "name": "OMS + RPA 联调",
                    "description": "一键启动服务端与托盘",
                    "targets": [
                        { "projectId": "oms-srv" },
                        { "projectId": "rpa-edge", "commandId": "agent" }
                    ]
                }
            ]
        }"#;
        let parsed = parse_config_json(json).expect("should parse groups and bindings");
        assert_eq!(parsed.groups, vec!["OMS", "RPA"]);
        assert_eq!(parsed.bindings.len(), 1);
        assert_eq!(parsed.bindings[0].targets.len(), 2);
        assert_eq!(parsed.bindings[0].targets[0].command_id, None);
        assert_eq!(
            parsed.bindings[0].targets[1].command_id.as_deref(),
            Some("agent")
        );
    }

    #[test]
    fn rejects_invalid_or_duplicate_bindings() {
        let empty_targets = r#"{
            "projects": [],
            "bindings": [{ "id": "b1", "name": "Empty", "targets": [] }]
        }"#;
        assert!(parse_config_json(empty_targets).is_err());

        let dup_binding = r#"{
            "projects": [],
            "bindings": [
                { "id": "b1", "name": "One", "targets": [{ "projectId": "p1" }] },
                { "id": "b1", "name": "Two", "targets": [{ "projectId": "p2" }] }
            ]
        }"#;
        assert!(parse_config_json(dup_binding).is_err());
    }

    #[test]
    fn normalizes_groups_and_handles_missing_optional_fields() {
        let json = r#"{
            "groups": ["  Core  ", "", "Core", "Tools"],
            "projects": [
                { "id": "p1", "name": "P1", "cwd": "D:/p1", "command": "npm run dev" }
            ],
            "bindings": [
                {
                    "id": " b1 ",
                    "name": " 联调 ",
                    "targets": [
                        { "projectId": "p1" },
                        { "projectId": "p1", "commandId": "   " }
                    ]
                }
            ]
        }"#;
        let parsed = parse_config_json(json).expect("should normalize groups and binding targets");
        assert_eq!(parsed.groups, vec!["Core", "Tools"]);
        assert_eq!(parsed.bindings[0].id, "b1");
        assert_eq!(parsed.bindings[0].name, "联调");
        assert_eq!(parsed.bindings[0].targets.len(), 1);
    }

    #[test]
    fn collects_project_groups_into_groups_and_parses_env_and_sequential_bindings() {
        let json = r#"{
            "projects": [
                {
                    "id": "api",
                    "name": "API",
                    "cwd": "D:/api",
                    "command": "cargo run",
                    "group": "  Backend  ",
                    "autoStart": true,
                    "env": { "RUST_LOG": "debug", "  ": "ignored" }
                }
            ],
            "bindings": [
                {
                    "id": "boot",
                    "name": "Boot",
                    "sequential": true,
                    "delayMs": 1500,
                    "autoStart": true,
                    "targets": [{ "projectId": "api" }]
                }
            ]
        }"#;
        let parsed = parse_config_json(json).expect("should collect groups and parse new fields");
        assert_eq!(parsed.groups, vec!["Backend"]);
        assert_eq!(parsed.projects[0].group.as_deref(), Some("Backend"));
        assert!(parsed.projects[0].auto_start);
        assert_eq!(parsed.projects[0].env.len(), 1);
        assert_eq!(
            parsed.projects[0].env.get("RUST_LOG").map(String::as_str),
            Some("debug")
        );
        assert!(parsed.bindings[0].sequential);
        assert_eq!(parsed.bindings[0].delay_ms, Some(1500));
        assert!(parsed.bindings[0].auto_start);
    }

    #[test]
    fn defaults_run_mode_to_service_and_supports_launcher_overrides() {
        let legacy_json = r#"{
            "projects": [
                {
                    "id": "legacy",
                    "name": "Legacy Service",
                    "cwd": "D:/legacy",
                    "command": "npm run dev"
                }
            ]
        }"#;
        let legacy = parse_config_json(legacy_json).expect("should parse legacy project");
        assert_eq!(legacy.projects[0].mode, RunMode::Service);
        let serialized_legacy = serde_json::to_string(&legacy).expect("serialize legacy");
        assert!(!serialized_legacy.contains("\"mode\""));

        let launcher_json = r#"{
            "projects": [
                {
                    "id": "studio",
                    "name": "Studio Launcher",
                    "cwd": "D:/studio",
                    "command": "npm start",
                    "mode": "launcher"
                },
                {
                    "id": "suite",
                    "name": "Suite",
                    "cwd": "D:/suite",
                    "mode": "service",
                    "commands": [
                        { "id": "dev", "name": "Dev", "command": "npm run dev" },
                        { "id": "gui", "name": "Launch GUI", "command": "npm start", "mode": "launcher" }
                    ]
                }
            ]
        }"#;
        let parsed = parse_config_json(launcher_json).expect("should parse launcher modes");
        assert_eq!(parsed.projects[0].mode, RunMode::Launcher);
        assert_eq!(
            parsed.projects[0].resolve_command(None).unwrap().mode,
            RunMode::Launcher
        );
        assert_eq!(parsed.projects[1].mode, RunMode::Service);
        assert_eq!(
            parsed.projects[1].resolve_command(Some("dev")).unwrap().mode,
            RunMode::Service
        );
        assert_eq!(
            parsed.projects[1].resolve_command(Some("gui")).unwrap().mode,
            RunMode::Launcher
        );
    }

    #[test]
    fn migrates_legacy_schema_version_and_rejects_future_version() {
        let legacy = r#"{ "projects": [ { "id": "a", "name": "A", "cwd": "D:/a", "command": "npm dev" } ] }"#;
        let parsed = parse_config_json(legacy).expect("legacy should migrate to v1");
        assert_eq!(parsed.schema_version, Some(CURRENT_SCHEMA_VERSION));

        let future = r#"{ "schemaVersion": 999, "projects": [] }"#;
        assert!(parse_config_json(future).is_err());
    }

    #[test]
    fn export_excludes_env_by_default_and_import_strips_auto_start() {
        let raw = r#"{
            "projects": [
                {
                    "id": "svc",
                    "name": "Service",
                    "cwd": "D:/svc",
                    "command": "npm run dev",
                    "autoStart": true,
                    "env": { "API_SECRET": "top-secret" },
                    "commands": [
                        {
                            "id": "worker",
                            "name": "Worker",
                            "command": "node worker.js",
                            "autoStart": true,
                            "env": { "WORKER_TOKEN": "tok" }
                        }
                    ]
                }
            ],
            "bindings": [
                { "id": "b1", "name": "All", "autoStart": true, "targets": [{ "projectId": "svc", "commandId": "worker" }] }
            ]
        }"#;

        let parsed = parse_config_json(raw).expect("valid config");
        let redacted = export_projects_json(&parsed, false).expect("redacted export");
        assert!(!redacted.contains("top-secret"));
        assert!(!redacted.contains("tok"));
        assert!(redacted.contains("\"schemaVersion\": 1"));

        let with_env = export_projects_json(&parsed, true).expect("full export");
        assert!(with_env.contains("top-secret"));
        assert!(with_env.contains("tok"));

        let preview = build_import_preview("backup.json".to_string(), raw.to_string()).expect("preview");
        assert_eq!(preview.auto_start_count, 2);
        assert_eq!(preview.env_var_count, 2);
        assert_eq!(preview.items.len(), 1);
        assert!(preview.items[0].auto_start);

        let imported = apply_import_to_file(ProjectsFile::default(), raw, true, true).expect("import");
        assert!(!imported.projects[0].auto_start);
        assert!(!imported.projects[0].commands[0].auto_start);
        assert!(!imported.bindings[0].auto_start);
    }

    #[test]
    fn merge_preserves_env_and_blocks_inherited_auto_start() {
        let current = parse_config_json(r#"{"projects":[{"id":"p","name":"p","cwd":".","env":{"A":"1"},"commands":[{"id":"c","name":"c","command":"old","env":{"B":"1"}}]}],"bindings":[{"id":"b","name":"b","autoStart":true,"targets":[{"projectId":"p"}]}]}"#).unwrap();
        let raw = r#"{"projects":[{"id":"p","name":"p","cwd":".","commands":[{"id":"c","name":"c","command":"new"}]}]}"#;
        let merged = apply_import_to_file(current, raw, false, true).unwrap();
        assert_eq!(merged.projects[0].env.len(), 1);
        assert_eq!(merged.projects[0].commands[0].env.len(), 1);
        assert!(!merged.bindings[0].auto_start);
    }

    #[test]
    fn collects_valid_session_keys_for_single_and_multi_command_projects() {
        let json = r#"{
            "projects": [
                { "id": "single", "name": "Single", "cwd": "D:/s", "command": "npm dev" },
                {
                    "id": "multi",
                    "name": "Multi",
                    "cwd": "D:/m",
                    "commands": [
                        { "id": "web", "name": "Web", "command": "npm dev" },
                        { "id": "api", "name": "API", "command": "cargo run" }
                    ]
                }
            ]
        }"#;
        let parsed = parse_config_json(json).expect("valid");
        let keys = collect_valid_session_keys(&parsed.projects);
        assert_eq!(keys.len(), 3);
        assert!(keys.contains("single"));
        assert!(keys.contains("multi::web"));
        assert!(keys.contains("multi::api"));
    }
}
