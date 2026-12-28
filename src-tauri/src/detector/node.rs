use super::helpers::{
    default_shell, extract_port_from_command, has_compose_file, push_unique_option, slugify,
};
use super::{CommandOption, DetectedProject};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

fn detect_node_pm(path: &Path, pkg: &Value) -> &'static str {
    if path.join("pnpm-lock.yaml").is_file() {
        return "pnpm";
    }
    if path.join("yarn.lock").is_file() {
        return "yarn";
    }
    if path.join("bun.lock").is_file() || path.join("bun.lockb").is_file() {
        return "bun";
    }
    if let Some(pm) = pkg.get("packageManager").and_then(|v| v.as_str()) {
        let lower = pm.to_ascii_lowercase();
        if lower.starts_with("pnpm") {
            return "pnpm";
        }
        if lower.starts_with("yarn") {
            return "yarn";
        }
        if lower.starts_with("bun") {
            return "bun";
        }
    }
    "npm"
}

fn pm_run(pm: &str, script: &str) -> String {
    if pm == "yarn" {
        format!("yarn {}", script)
    } else {
        format!("{} run {}", pm, script)
    }
}

fn has_dep(pkg: &Value, name: &str) -> bool {
    pkg.get("dependencies")
        .and_then(|d| d.get(name))
        .is_some()
        || pkg
            .get("devDependencies")
            .and_then(|d| d.get(name))
            .is_some()
}

fn read_tauri_dev_url(path: &Path) -> Option<String> {
    let conf_path = path.join("src-tauri").join("tauri.conf.json");
    let raw = fs::read_to_string(conf_path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    val.get("build")
        .and_then(|b| b.get("devUrl"))
        .and_then(|u| u.as_str())
        .map(str::to_string)
}

fn read_vite_server_info(path: &Path) -> (Option<u16>, bool) {
    let candidates = [
        "vite.config.ts",
        "vite.config.js",
        "vite.config.mts",
        "vite.config.mjs",
    ];
    let Some(raw) = candidates
        .iter()
        .map(|name| path.join(name))
        .find(|p| p.is_file())
        .and_then(|p| fs::read_to_string(p).ok())
    else {
        return (None, false);
    };

    // Strip single-line // comments so commented host/port examples are ignored
    let cleaned: String = raw
        .lines()
        .map(|line| line.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");

    let Some(server_pos) = cleaned.find("server:") else {
        return (None, false);
    };
    let after_server = &cleaned[server_pos + "server:".len()..];
    let Some(open_rel) = after_server.find('{') else {
        return (None, false);
    };

    let block_tail = &after_server[open_rel..];
    let mut depth: i32 = 0;
    let mut end_idx = block_tail.len();
    for (idx, ch) in block_tail.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end_idx = idx + 1;
                    break;
                }
            }
            _ => {}
        }
    }
    let server_block = &block_tail[..end_idx];

    let mut port = None;
    if let Some(port_pos) = server_block.find("port:") {
        let rest = server_block[port_pos + "port:".len()..].trim_start();
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(parsed) = digits.parse::<u16>() {
            port = Some(parsed);
        }
    }

    let has_host = server_block
        .lines()
        .any(|line| line.trim_start().starts_with("host:"));

    (port, has_host)
}

pub(super) fn detect_node_project(
    path: &Path,
    cwd: String,
    folder_name: &str,
    en: bool,
) -> Option<DetectedProject> {
    let pkg_path = path.join("package.json");
    if !pkg_path.is_file() {
        return None;
    }

    let raw = fs::read_to_string(&pkg_path).ok()?;
    let pkg: Value = serde_json::from_str(&raw).ok()?;

    let pkg_name = pkg
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let suggested_name = pkg_name
        .map(|n| n.rsplit('/').next().unwrap_or(n).to_string())
        .unwrap_or_else(|| folder_name.to_string());
    let suggested_id = slugify(&suggested_name);

    let pm = detect_node_pm(path, &pkg);
    let scripts = pkg.get("scripts").and_then(|s| s.as_object());
    let has_script = |key: &str| scripts.and_then(|m| m.get(key)).and_then(|v| v.as_str());

    let tauri_conf_exists = path.join("src-tauri").join("tauri.conf.json").is_file();
    let is_tauri =
        tauri_conf_exists || (has_dep(&pkg, "@tauri-apps/cli") && has_script("tauri").is_some());
    let is_vite = !is_tauri && has_dep(&pkg, "vite");
    let (vite_port, _vite_has_host) = if is_vite {
        read_vite_server_info(path)
    } else {
        (None, false)
    };

    let (project_type, group, mut default_url): (String, Option<String>, Option<String>) =
        if is_tauri {
            (
                if en {
                    "Tauri Desktop App"
                } else {
                    "Tauri 桌面应用"
                }
                .to_string(),
                Some("Desktop".to_string()),
                read_tauri_dev_url(path),
            )
        } else if has_dep(&pkg, "next") {
            (
                "Next.js".to_string(),
                Some("Fullstack".to_string()),
                Some("http://localhost:3000".to_string()),
            )
        } else if has_dep(&pkg, "nuxt") {
            (
                "Nuxt".to_string(),
                Some("Fullstack".to_string()),
                Some("http://localhost:3000".to_string()),
            )
        } else if has_dep(&pkg, "@angular/core") {
            (
                "Angular".to_string(),
                Some("Frontend".to_string()),
                Some("http://localhost:4200".to_string()),
            )
        } else if is_vite {
            let label = if has_dep(&pkg, "react") {
                "Vite + React"
            } else if has_dep(&pkg, "vue") {
                "Vite + Vue"
            } else if has_dep(&pkg, "svelte") {
                "Vite + Svelte"
            } else {
                "Vite"
            };
            (
                label.to_string(),
                Some("Frontend".to_string()),
                Some(format!("http://localhost:{}", vite_port.unwrap_or(5173))),
            )
        } else if has_dep(&pkg, "@nestjs/core") {
            (
                "NestJS".to_string(),
                Some("Backend".to_string()),
                Some("http://localhost:3000".to_string()),
            )
        } else if has_dep(&pkg, "express")
            || has_dep(&pkg, "fastify")
            || has_dep(&pkg, "koa")
            || has_dep(&pkg, "hono")
        {
            (
                "Node.js API".to_string(),
                Some("Backend".to_string()),
                Some("http://localhost:3000".to_string()),
            )
        } else if has_dep(&pkg, "electron") {
            (
                if en {
                    "Electron Desktop App"
                } else {
                    "Electron 桌面应用"
                }
                .to_string(),
                Some("Desktop".to_string()),
                None,
            )
        } else {
            (
                "Node.js".to_string(),
                Some("Frontend".to_string()),
                None,
            )
        };

    let mut alternatives = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut multi_commands = Vec::new();
    let mut seen_multi: HashSet<(String, String)> = HashSet::new();

    if is_tauri && has_script("tauri").is_some() {
        let tauri_cmd = if pm == "yarn" {
            "yarn tauri dev".to_string()
        } else {
            format!("{} run tauri dev", pm)
        };
        let opt = CommandOption {
            id: "tauri-dev".to_string(),
            label: "Tauri Dev".to_string(),
            command: tauri_cmd,
            cwd: None,
            url: default_url.clone(),
        };
        push_unique_option(&mut alternatives, &mut seen, opt.clone());
        push_unique_option(&mut multi_commands, &mut seen_multi, opt);
    }

    for &(script_key, label) in &[
        ("dev", "dev"),
        ("start:dev", "start:dev"),
        ("serve", "serve"),
        ("start", "start"),
        ("watch", "watch"),
        ("preview", "preview"),
        ("storybook", "storybook"),
    ] {
        if let Some(script_body) = has_script(script_key) {
            let cmd = pm_run(pm, script_key);
            let script_url = if let Some(port) = extract_port_from_command(script_body) {
                Some(format!("http://localhost:{}", port))
            } else if script_key == "preview" {
                Some("http://localhost:4173".to_string())
            } else if script_key == "storybook" {
                Some("http://localhost:6006".to_string())
            } else {
                default_url.clone()
            };

            let mut preferred_dev_opt: Option<CommandOption> = None;

            #[cfg(windows)]
            if is_vite
                && script_key == "dev"
                && !_vite_has_host
                && script_body.to_ascii_lowercase().contains("vite")
                && !script_body.contains("--host")
            {
                let ipv4_cmd = match pm {
                    "yarn" => "yarn dev --host 127.0.0.1".to_string(),
                    "pnpm" => "pnpm run dev --host 127.0.0.1".to_string(),
                    _ => format!("{} run dev -- --host 127.0.0.1", pm),
                };
                let ipv4_opt = CommandOption {
                    id: "dev-ipv4".to_string(),
                    label: "dev (IPv4)".to_string(),
                    command: ipv4_cmd,
                    cwd: None,
                    url: script_url.clone(),
                };
                push_unique_option(&mut alternatives, &mut seen, ipv4_opt.clone());
                preferred_dev_opt = Some(ipv4_opt);
            }

            let opt = CommandOption {
                id: slugify(label),
                label: label.to_string(),
                command: cmd,
                cwd: None,
                url: script_url,
            };
            push_unique_option(&mut alternatives, &mut seen, opt.clone());
            if matches!(script_key, "dev" | "start:dev" | "serve" | "watch") {
                push_unique_option(
                    &mut multi_commands,
                    &mut seen_multi,
                    preferred_dev_opt.unwrap_or(opt),
                );
            }
        }
    }

    let mut has_prefixed_dev_or_start = false;
    if let Some(script_map) = scripts {
        let mut extra_keys: Vec<&String> = script_map
            .keys()
            .filter(|k| {
                let key = k.as_str();
                (key.starts_with("dev:") || (key.starts_with("start:") && key != "start:dev"))
                    || key == "test:watch"
            })
            .collect();
        extra_keys.sort();

        for key in extra_keys {
            if let Some(script_body) = script_map.get(key).and_then(|v| v.as_str()) {
                let cmd = pm_run(pm, key);
                let script_url = extract_port_from_command(script_body)
                    .map(|port| format!("http://localhost:{}", port))
                    .or_else(|| default_url.clone());
                let opt = CommandOption {
                    id: slugify(key),
                    label: key.clone(),
                    command: cmd,
                    cwd: None,
                    url: if key == "test:watch" {
                        None
                    } else {
                        script_url
                    },
                };
                push_unique_option(&mut alternatives, &mut seen, opt.clone());
                if key != "test:watch" {
                    has_prefixed_dev_or_start = true;
                    push_unique_option(&mut multi_commands, &mut seen_multi, opt);
                }
            }
        }
    }

    let commands = if multi_commands.len() >= 2 && (has_prefixed_dev_or_start || is_tauri) {
        multi_commands
    } else {
        Vec::new()
    };

    if let Some(first) = alternatives.first()
        && let Some(ref inferred) = first.url
    {
        default_url = Some(inferred.clone());
    }

    let primary_command = alternatives
        .first()
        .map(|o| o.command.clone())
        .unwrap_or_else(|| pm_run(pm, "dev"));

    if has_compose_file(path) {
        push_unique_option(
            &mut alternatives,
            &mut seen,
            CommandOption {
                id: "docker-compose".to_string(),
                label: "Docker Compose".to_string(),
                command: "docker compose up".to_string(),
                cwd: None,
                url: None,
            },
        );
    }

    let summary = match (en, commands.len() >= 2) {
        (true, true) => format!(
            "Detected {} project (package manager: {}) with {} launch modes",
            project_type,
            pm,
            commands.len()
        ),
        (true, false) => format!(
            "Detected {} project (package manager: {}), default command \"{}\"",
            project_type, pm, primary_command
        ),
        (false, true) => format!(
            "已识别为 {} 项目（包管理器：{}），共发现 {} 个启动模式",
            project_type,
            pm,
            commands.len()
        ),
        (false, false) => format!(
            "已识别为 {} 项目（包管理器：{}），默认命令「{}」",
            project_type, pm, primary_command
        ),
    };

    Some(DetectedProject {
        cwd,
        suggested_id,
        suggested_name,
        project_type,
        group,
        shell: default_shell(),
        command: primary_command,
        url: default_url,
        package_manager: Some(pm.to_string()),
        alternatives,
        commands,
        summary,
    })
}
