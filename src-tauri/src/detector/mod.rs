mod helpers;
mod languages;
mod node;
mod rust_lang;
#[cfg(test)]
mod tests;

use crate::i18n::{self, Locale};
use helpers::{
    default_shell, has_compose_file, join_rel_cwd, primary_options_for_project, push_unique_option,
    short_stack_name, slugify,
};
use languages::{
    detect_deno_project, detect_dotnet_project, detect_go_project, detect_java_project,
    detect_php_project, detect_python_project,
};
use node::detect_node_project;
use rust_lang::detect_rust_project;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CommandOption {
    pub id: String,
    pub label: String,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedProject {
    pub cwd: String,
    pub suggested_id: String,
    pub suggested_name: String,
    pub project_type: String,
    pub group: Option<String>,
    pub shell: Option<String>,
    pub command: String,
    pub url: Option<String>,
    pub package_manager: Option<String>,
    pub alternatives: Vec<CommandOption>,
    pub commands: Vec<CommandOption>,
    pub summary: String,
}

const SKIP_SUBDIRS: &[&str] = &[
    ".git",
    ".github",
    ".vscode",
    ".idea",
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    "coverage",
    ".venv",
    "venv",
    "__pycache__",
    "src-tauri",
    "src",
    "public",
    "assets",
    "docs",
    "doc",
    "examples",
    "example",
    "test",
    "tests",
    "scripts",
    "vendor",
    "contracts",
];

const MONOREPO_CONTAINER_DIRS: &[&str] = &["apps", "packages", "services", "modules"];

fn extract_npm_workspace_dirs(path: &Path) -> HashSet<String> {
    let mut dirs = HashSet::new();
    let Ok(raw) = fs::read_to_string(path.join("package.json")) else {
        return dirs;
    };
    let Ok(pkg) = serde_json::from_str::<Value>(&raw) else {
        return dirs;
    };

    let arr = pkg.get("workspaces").and_then(|w| {
        w.as_array()
            .or_else(|| w.get("packages").and_then(|p| p.as_array()))
    });

    if let Some(items) = arr {
        for item in items {
            if let Some(s) = item.as_str() {
                let top = s
                    .trim()
                    .trim_start_matches("./")
                    .split('/')
                    .next()
                    .unwrap_or("")
                    .trim();
                if !top.is_empty() && !top.contains('*') {
                    dirs.insert(top.to_ascii_lowercase());
                }
            }
        }
    }
    dirs
}

fn extract_pnpm_workspace_dirs(path: &Path) -> HashSet<String> {
    let mut dirs = HashSet::new();
    let Ok(raw) = fs::read_to_string(path.join("pnpm-workspace.yaml")) else {
        return dirs;
    };
    let mut in_packages = false;
    for line in raw.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        if trimmed.is_empty() {
            continue;
        }
        if !line.starts_with(' ') && !line.starts_with('\t') && trimmed.ends_with(':') {
            in_packages = trimmed == "packages:";
            continue;
        }
        if in_packages && let Some(item) = trimmed.strip_prefix('-') {
            let clean = item
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .trim_start_matches("./");
            if let Some(top) = clean.split('/').next().map(str::trim)
                && !top.is_empty()
                && !top.contains('*')
                && !top.starts_with('!')
            {
                dirs.insert(top.to_ascii_lowercase());
            }
        }
    }
    dirs
}

fn detect_single_root(
    path: &Path,
    cwd: String,
    folder_name: &str,
    en: bool,
) -> Option<DetectedProject> {
    if let Some(res) = detect_node_project(path, cwd.clone(), folder_name, en) {
        return Some(res);
    }
    if let Some(res) = detect_rust_project(path, cwd.clone(), folder_name, en) {
        return Some(res);
    }
    if let Some(res) = detect_python_project(path, cwd.clone(), folder_name, en) {
        return Some(res);
    }
    if let Some(res) = detect_go_project(path, cwd.clone(), folder_name, en) {
        return Some(res);
    }
    if let Some(res) = detect_java_project(path, cwd.clone(), folder_name, en) {
        return Some(res);
    }
    if let Some(res) = detect_dotnet_project(path, cwd.clone(), folder_name, en) {
        return Some(res);
    }
    if let Some(res) = detect_deno_project(path, cwd.clone(), folder_name, en) {
        return Some(res);
    }
    if let Some(res) = detect_php_project(path, cwd, folder_name, en) {
        return Some(res);
    }
    None
}

fn is_runnable_child(detected: &DetectedProject) -> bool {
    if detected.command.trim().is_empty() {
        return false;
    }
    // Skip library-only Node subpackages that have no runnable scripts
    if detected
        .package_manager
        .as_deref()
        .is_some_and(|pm| matches!(pm, "npm" | "pnpm" | "yarn" | "bun"))
        && detected.alternatives.is_empty()
    {
        return false;
    }
    true
}

fn list_visible_subdirs(dir: &Path, skip_extra: &HashSet<String>) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut subdirs: Vec<(String, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|entry| {
            let p = entry.path();
            if !p.is_dir() {
                return None;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let lower = name.to_ascii_lowercase();
            if name.starts_with('.')
                || SKIP_SUBDIRS.contains(&lower.as_str())
                || skip_extra.contains(&lower)
            {
                return None;
            }
            Some((name, p))
        })
        .collect();
    subdirs.sort_by(|a, b| a.0.cmp(&b.0));
    subdirs
}

fn scan_child_projects(
    path: &Path,
    skip_extra: &HashSet<String>,
    en: bool,
) -> Vec<(String, DetectedProject)> {
    let subdirs = list_visible_subdirs(path, skip_extra);
    let mut found = Vec::new();

    for (name, subpath) in subdirs {
        let child_cwd = subpath.to_string_lossy().to_string();
        if let Some(detected) = detect_single_root(&subpath, child_cwd, &name, en) {
            if is_runnable_child(&detected) {
                found.push((name, detected));
            }
            continue;
        }

        let lower = name.to_ascii_lowercase();
        if MONOREPO_CONTAINER_DIRS.contains(&lower.as_str()) {
            let nested_dirs = list_visible_subdirs(&subpath, &HashSet::new());
            for (nested_name, nested_path) in nested_dirs {
                let nested_cwd = nested_path.to_string_lossy().to_string();
                if let Some(detected) =
                    detect_single_root(&nested_path, nested_cwd, &nested_name, en)
                    && is_runnable_child(&detected)
                {
                    found.push((format!("{}/{}", name, nested_name), detected));
                }
            }
        }
    }
    found
}

pub fn detect_project(path: &Path) -> Result<DetectedProject, String> {
    detect_project_with_locale(path, i18n::current_locale())
}

pub fn detect_project_with_locale(path: &Path, locale: Locale) -> Result<DetectedProject, String> {
    let en = locale == Locale::En;
    if !path.is_dir() {
        return Err(if en {
            format!(
                "Selected directory does not exist or cannot be accessed: {}",
                path.display()
            )
        } else {
            format!("所选目录不存在或不可访问: {}", path.display())
        });
    }

    let cwd = path.to_string_lossy().to_string();
    let folder_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("project")
        .to_string();

    let root_opt = detect_single_root(path, cwd.clone(), &folder_name, en);
    let root_has_runnable = root_opt
        .as_ref()
        .is_some_and(|r| !r.alternatives.is_empty());
    let mut skip_extra = if root_has_runnable {
        extract_npm_workspace_dirs(path)
    } else {
        HashSet::new()
    };
    if root_has_runnable {
        skip_extra.extend(extract_pnpm_workspace_dirs(path));
    }
    let child_projects = scan_child_projects(path, &skip_extra, en);

    if let Some(root_proj) = root_opt
        && (root_has_runnable || child_projects.is_empty())
    {
        if !child_projects.is_empty() {
            let mut merged_commands = Vec::new();
            let mut seen_cmds: HashSet<(String, String)> = HashSet::new();
            let mut merged_alts = Vec::new();
            let mut seen_alts: HashSet<(String, String)> = HashSet::new();
            let mut stacks = vec![short_stack_name(&root_proj)];

            for opt in primary_options_for_project(&root_proj) {
                push_unique_option(&mut merged_commands, &mut seen_cmds, opt);
            }
            for alt in &root_proj.alternatives {
                push_unique_option(&mut merged_alts, &mut seen_alts, alt.clone());
            }

            for (child_name, child_proj) in &child_projects {
                let stack = short_stack_name(child_proj);
                if !stacks.contains(&stack) {
                    stacks.push(stack);
                }
                for opt in primary_options_for_project(child_proj) {
                    push_unique_option(
                        &mut merged_commands,
                        &mut seen_cmds,
                        CommandOption {
                            id: slugify(&format!("{}-{}", child_name, opt.id)),
                            label: format!("{} / {}", child_name, opt.label),
                            command: opt.command,
                            cwd: Some(join_rel_cwd(child_name, opt.cwd.as_deref())),
                            url: opt.url,
                        },
                    );
                }
                for alt in &child_proj.alternatives {
                    push_unique_option(
                        &mut merged_alts,
                        &mut seen_alts,
                        CommandOption {
                            id: slugify(&format!("{}-{}", child_name, alt.id)),
                            label: format!("{} / {}", child_name, alt.label),
                            command: alt.command.clone(),
                            cwd: Some(join_rel_cwd(child_name, alt.cwd.as_deref())),
                            url: alt.url.clone(),
                        },
                    );
                }
            }

            let project_type = if en {
                format!("Multi-module ({})", stacks.join(" + "))
            } else {
                format!("多模块项目 ({})", stacks.join(" + "))
            };
            let primary_cmd = merged_commands
                .first()
                .map(|o| o.command.clone())
                .unwrap_or(root_proj.command);
            let url = merged_commands
                .iter()
                .find_map(|o| o.url.clone())
                .or(root_proj.url);
            let summary = if en {
                format!(
                    "Detected {} with {} launch modes",
                    project_type,
                    merged_commands.len()
                )
            } else {
                format!(
                    "已识别为{}，共发现 {} 个启动模式",
                    project_type,
                    merged_commands.len()
                )
            };

            return Ok(DetectedProject {
                cwd,
                suggested_id: root_proj.suggested_id,
                suggested_name: root_proj.suggested_name,
                project_type,
                group: root_proj.group.or_else(|| Some("Monorepo".to_string())),
                shell: root_proj.shell,
                command: primary_cmd,
                url,
                package_manager: root_proj.package_manager,
                alternatives: merged_alts,
                commands: if merged_commands.len() >= 2 {
                    merged_commands
                } else {
                    Vec::new()
                },
                summary,
            });
        }
        return Ok(root_proj);
    }

    if !child_projects.is_empty() {
        let mut merged_commands = Vec::new();
        let mut seen_cmds: HashSet<(String, String)> = HashSet::new();
        let mut merged_alts = Vec::new();
        let mut seen_alts: HashSet<(String, String)> = HashSet::new();
        let mut stacks = Vec::new();

        for (child_name, child_proj) in &child_projects {
            let stack = short_stack_name(child_proj);
            if !stacks.contains(&stack) {
                stacks.push(stack);
            }
            for opt in primary_options_for_project(child_proj) {
                push_unique_option(
                    &mut merged_commands,
                    &mut seen_cmds,
                    CommandOption {
                        id: slugify(&format!("{}-{}", child_name, opt.id)),
                        label: format!("{} / {}", child_name, opt.label),
                        command: opt.command,
                        cwd: Some(join_rel_cwd(child_name, opt.cwd.as_deref())),
                        url: opt.url,
                    },
                );
            }
            for alt in &child_proj.alternatives {
                push_unique_option(
                    &mut merged_alts,
                    &mut seen_alts,
                    CommandOption {
                        id: slugify(&format!("{}-{}", child_name, alt.id)),
                        label: format!("{} / {}", child_name, alt.label),
                        command: alt.command.clone(),
                        cwd: Some(join_rel_cwd(child_name, alt.cwd.as_deref())),
                        url: alt.url.clone(),
                    },
                );
            }
        }

        if has_compose_file(path) {
            push_unique_option(
                &mut merged_alts,
                &mut seen_alts,
                CommandOption {
                    id: "docker-compose".to_string(),
                    label: "Docker Compose".to_string(),
                    command: "docker compose up".to_string(),
                    cwd: None,
                    url: None,
                },
            );
        }

        let project_type = if en {
            format!("Multi-module ({})", stacks.join(" + "))
        } else {
            format!("多模块项目 ({})", stacks.join(" + "))
        };
        let primary_cmd = merged_commands
            .first()
            .map(|o| o.command.clone())
            .unwrap_or_default();
        let url = merged_commands.iter().find_map(|o| o.url.clone());
        let commands = if merged_commands.len() >= 2 {
            merged_commands
        } else {
            Vec::new()
        };
        let summary = match (en, !commands.is_empty()) {
            (true, true) => format!("Detected {} with {} launch modes", project_type, commands.len()),
            (true, false) => format!("Detected {}, default command \"{}\"", project_type, primary_cmd),
            (false, true) => format!("已识别为{}，共发现 {} 个启动模式", project_type, commands.len()),
            (false, false) => format!("已识别为{}，默认命令「{}」", project_type, primary_cmd),
        };

        return Ok(DetectedProject {
            cwd,
            suggested_id: slugify(&folder_name),
            suggested_name: folder_name,
            project_type,
            group: Some("Monorepo".to_string()),
            shell: default_shell(),
            command: primary_cmd,
            url,
            package_manager: None,
            alternatives: merged_alts,
            commands,
            summary,
        });
    }

    if has_compose_file(path) {
        return Ok(DetectedProject {
            cwd,
            suggested_id: slugify(&folder_name),
            suggested_name: folder_name,
            project_type: "Docker Compose".to_string(),
            group: Some("Infra".to_string()),
            shell: default_shell(),
            command: "docker compose up".to_string(),
            url: None,
            package_manager: Some("docker".to_string()),
            alternatives: vec![CommandOption {
                id: "docker-compose".to_string(),
                label: "docker compose up".to_string(),
                command: "docker compose up".to_string(),
                cwd: None,
                url: None,
            }],
            commands: Vec::new(),
            summary: if en {
                "Detected Docker Compose project, configured docker compose up".to_string()
            } else {
                "已识别为 Docker Compose 项目，已自动配置 docker compose up".to_string()
            },
        });
    }

    Ok(DetectedProject {
        cwd,
        suggested_id: slugify(&folder_name),
        suggested_name: folder_name,
        project_type: if en {
            "Custom Directory".to_string()
        } else {
            "自定义目录".to_string()
        },
        group: None,
        shell: default_shell(),
        command: String::new(),
        url: None,
        package_manager: None,
        alternatives: Vec::new(),
        commands: Vec::new(),
        summary: if en {
            "No common project manifest found; pre-filled directory and shell — please enter a start command".to_string()
        } else {
            "未检测到常见项目配置文件，已自动填充目录与默认 Shell，请补充启动命令".to_string()
        },
    })
}
