use super::helpers::{
    default_shell, extract_port_from_command, has_compose_file, push_unique_option, slugify,
};
use super::{CommandOption, DetectedProject};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

fn parse_spring_port_value(raw: &str) -> Option<u16> {
    let before_comment = raw.split('#').next().unwrap_or("").trim();
    let unquoted = before_comment.trim_matches('"').trim_matches('\'').trim();
    if let Some(inner) = unquoted.strip_prefix("${").and_then(|s| s.strip_suffix('}')) {
        let (_, default_val) = inner.split_once(':')?;
        return default_val.trim().parse::<u16>().ok();
    }
    unquoted.parse::<u16>().ok()
}

fn read_spring_boot_port(path: &Path) -> Option<u16> {
    let res_dir = path.join("src").join("main").join("resources");
    for yaml_name in ["application.yaml", "application.yml"] {
        let yaml_path = res_dir.join(yaml_name);
        if let Ok(content) = fs::read_to_string(&yaml_path) {
            let mut in_server = false;
            for line in content.lines() {
                let no_comment = line.split('#').next().unwrap_or("");
                let trimmed = no_comment.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let indent = no_comment.chars().take_while(|c| *c == ' ').count();
                if indent == 0 {
                    in_server = trimmed.starts_with("server:");
                } else if in_server
                    && trimmed.starts_with("port:")
                    && let Some(port) = parse_spring_port_value(&trimmed["port:".len()..])
                {
                    return Some(port);
                }
            }
        }
    }

    let props_path = res_dir.join("application.properties");
    if let Ok(content) = fs::read_to_string(&props_path) {
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
                continue;
            }
            if let Some(val) = trimmed
                .strip_prefix("server.port")
                .map(str::trim_start)
                .and_then(|s| s.strip_prefix('=').or_else(|| s.strip_prefix(':')))
                && let Some(port) = parse_spring_port_value(val)
            {
                return Some(port);
            }
        }
    }

    None
}

fn python_runner(path: &Path) -> (&'static str, String) {
    if path.join("uv.lock").is_file() {
        return ("uv", "uv run".to_string());
    }
    if path.join("poetry.lock").is_file() {
        return ("poetry", "poetry run".to_string());
    }

    #[cfg(windows)]
    let venv_py = path.join(".venv").join("Scripts").join("python.exe");
    #[cfg(not(windows))]
    let venv_py = path.join(".venv").join("bin").join("python");

    if venv_py.is_file() {
        #[cfg(windows)]
        return ("venv", ".\\.venv\\Scripts\\python.exe".to_string());
        #[cfg(not(windows))]
        return ("venv", "./.venv/bin/python".to_string());
    }

    ("pip", "python".to_string())
}

pub(super) fn detect_python_project(
    path: &Path,
    cwd: String,
    folder_name: &str,
    en: bool,
) -> Option<DetectedProject> {
    let has_pyproject = path.join("pyproject.toml").is_file();
    let has_reqs = path.join("requirements.txt").is_file();
    let has_manage = path.join("manage.py").is_file();
    let has_main = path.join("main.py").is_file();
    let has_app = path.join("app.py").is_file();

    if !(has_pyproject || has_reqs || has_manage || has_main || has_app) {
        return None;
    }

    let (pm_name, runner) = python_runner(path);
    let combined_text = format!(
        "{}\n{}",
        fs::read_to_string(path.join("pyproject.toml")).unwrap_or_default(),
        fs::read_to_string(path.join("requirements.txt")).unwrap_or_default()
    )
    .to_ascii_lowercase();

    let run_module = |module_args: &str| -> String {
        if pm_name == "uv" || pm_name == "poetry" {
            format!("{} {}", runner, module_args)
        } else {
            format!("{} -m {}", runner, module_args)
        }
    };

    let (project_type, command, url) = if has_manage {
        (
            "Python (Django)".to_string(),
            if pm_name == "uv" || pm_name == "poetry" {
                format!("{} python manage.py runserver", runner)
            } else {
                format!("{} manage.py runserver", runner)
            },
            Some("http://localhost:8000".to_string()),
        )
    } else if combined_text.contains("fastapi") || combined_text.contains("uvicorn") {
        let entry = if path.join("app").join("main.py").is_file() {
            "app.main:app"
        } else if path.join("src").join("main.py").is_file() {
            "src.main:app"
        } else {
            "main:app"
        };
        (
            "Python (FastAPI)".to_string(),
            run_module(&format!("uvicorn {} --reload", entry)),
            Some("http://localhost:8000".to_string()),
        )
    } else if combined_text.contains("streamlit") {
        let entry = if has_app { "app.py" } else { "main.py" };
        (
            "Python (Streamlit)".to_string(),
            run_module(&format!("streamlit run {}", entry)),
            Some("http://localhost:8501".to_string()),
        )
    } else if combined_text.contains("flask") {
        (
            "Python (Flask)".to_string(),
            run_module("flask run --debug"),
            Some("http://localhost:5000".to_string()),
        )
    } else {
        let entry = if has_main { "main.py" } else { "app.py" };
        let cmd = if pm_name == "uv" || pm_name == "poetry" {
            format!("{} python {}", runner, entry)
        } else {
            format!("{} {}", runner, entry)
        };
        ("Python".to_string(), cmd, None)
    };

    let mut alternatives = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    push_unique_option(
        &mut alternatives,
        &mut seen,
        CommandOption {
            id: "default".to_string(),
            label: if en { "Default" } else { "默认启动" }.to_string(),
            command: command.clone(),
            cwd: None,
            url: url.clone(),
        },
    );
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

    let summary = if en {
        format!(
            "Detected {} project (env: {}), default command \"{}\"",
            project_type, pm_name, command
        )
    } else {
        format!(
            "已识别为 {} 项目（环境：{}），默认命令「{}」",
            project_type, pm_name, command
        )
    };

    Some(DetectedProject {
        cwd,
        suggested_id: slugify(folder_name),
        suggested_name: folder_name.to_string(),
        project_type,
        group: Some("Backend".to_string()),
        shell: default_shell(),
        command,
        url,
        package_manager: Some(pm_name.to_string()),
        alternatives,
        commands: Vec::new(),
        summary,
    })
}

pub(super) fn detect_go_project(
    path: &Path,
    cwd: String,
    folder_name: &str,
    en: bool,
) -> Option<DetectedProject> {
    let go_mod = path.join("go.mod");
    if !go_mod.is_file() {
        return None;
    }

    let raw = fs::read_to_string(&go_mod)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let is_web = ["gin-gonic", "gofiber", "labstack/echo", "go-chi"]
        .iter()
        .any(|k| raw.contains(k));
    let url = if is_web {
        Some("http://localhost:8080".to_string())
    } else {
        None
    };

    let has_air = path.join(".air.toml").is_file();
    let primary = if has_air { "air" } else { "go run ." }.to_string();

    let mut alternatives = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    if has_air {
        push_unique_option(
            &mut alternatives,
            &mut seen,
            CommandOption {
                id: "air".to_string(),
                label: if en {
                    "air (Hot Reload)"
                } else {
                    "air (热重载)"
                }
                .to_string(),
                command: "air".to_string(),
                cwd: None,
                url: url.clone(),
            },
        );
    }
    push_unique_option(
        &mut alternatives,
        &mut seen,
        CommandOption {
            id: "go-run".to_string(),
            label: "go run .".to_string(),
            command: "go run .".to_string(),
            cwd: None,
            url: url.clone(),
        },
    );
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

    Some(DetectedProject {
        cwd,
        suggested_id: slugify(folder_name),
        suggested_name: folder_name.to_string(),
        project_type: "Go".to_string(),
        group: Some("Backend".to_string()),
        shell: default_shell(),
        command: primary.clone(),
        url,
        package_manager: Some("go".to_string()),
        alternatives,
        commands: Vec::new(),
        summary: if en {
            format!("Detected Go project, configured {}", primary)
        } else {
            format!("已识别为 Go 项目，已自动配置 {}", primary)
        },
    })
}

pub(super) fn detect_java_project(
    path: &Path,
    cwd: String,
    folder_name: &str,
    en: bool,
) -> Option<DetectedProject> {
    if path.join("pom.xml").is_file() {
        let pom = fs::read_to_string(path.join("pom.xml"))
            .unwrap_or_default()
            .to_ascii_lowercase();
        let is_spring = pom.contains("spring-boot");
        #[cfg(windows)]
        let mvn = if path.join("mvnw.cmd").is_file() {
            ".\\mvnw.cmd"
        } else {
            "mvn"
        };
        #[cfg(not(windows))]
        let mvn = if path.join("mvnw").is_file() {
            "./mvnw"
        } else {
            "mvn"
        };

        let cmd = if is_spring {
            format!("{} spring-boot:run", mvn)
        } else {
            format!("{} exec:java", mvn)
        };
        let url = if is_spring {
            let port = read_spring_boot_port(path).unwrap_or(8080);
            Some(format!("http://localhost:{}", port))
        } else {
            None
        };
        let mut alternatives = vec![CommandOption {
            id: if is_spring { "spring-boot" } else { "maven" }.to_string(),
            label: if is_spring { "Spring Boot" } else { "Maven" }.to_string(),
            command: cmd.clone(),
            cwd: None,
            url: url.clone(),
        }];
        if has_compose_file(path) {
            alternatives.push(CommandOption {
                id: "docker-compose".to_string(),
                label: "Docker Compose".to_string(),
                command: "docker compose up".to_string(),
                cwd: None,
                url: None,
            });
        }

        return Some(DetectedProject {
            cwd,
            suggested_id: slugify(folder_name),
            suggested_name: folder_name.to_string(),
            project_type: if is_spring {
                "Java (Spring Boot / Maven)"
            } else {
                "Java (Maven)"
            }
            .to_string(),
            group: Some("Backend".to_string()),
            shell: default_shell(),
            command: cmd.clone(),
            url,
            package_manager: Some("maven".to_string()),
            alternatives,
            commands: Vec::new(),
            summary: if en {
                format!("Detected Maven project, default command \"{}\"", cmd)
            } else {
                format!("已识别为 Maven 项目，默认命令「{}」", cmd)
            },
        });
    }

    if path.join("build.gradle").is_file() || path.join("build.gradle.kts").is_file() {
        #[cfg(windows)]
        let gradle = if path.join("gradlew.bat").is_file() {
            ".\\gradlew.bat"
        } else {
            "gradle"
        };
        #[cfg(not(windows))]
        let gradle = if path.join("gradlew").is_file() {
            "./gradlew"
        } else {
            "gradle"
        };
        let cmd = format!("{} bootRun", gradle);
        let port = read_spring_boot_port(path).unwrap_or(8080);
        let url = Some(format!("http://localhost:{}", port));
        let mut alternatives = vec![
            CommandOption {
                id: "boot-run".to_string(),
                label: "bootRun".to_string(),
                command: cmd.clone(),
                cwd: None,
                url: url.clone(),
            },
            CommandOption {
                id: "gradle-run".to_string(),
                label: "gradle run".to_string(),
                command: format!("{} run", gradle),
                cwd: None,
                url: None,
            },
        ];
        if has_compose_file(path) {
            alternatives.push(CommandOption {
                id: "docker-compose".to_string(),
                label: "Docker Compose".to_string(),
                command: "docker compose up".to_string(),
                cwd: None,
                url: None,
            });
        }
        return Some(DetectedProject {
            cwd,
            suggested_id: slugify(folder_name),
            suggested_name: folder_name.to_string(),
            project_type: "Java (Gradle)".to_string(),
            group: Some("Backend".to_string()),
            shell: default_shell(),
            command: cmd.clone(),
            url,
            package_manager: Some("gradle".to_string()),
            alternatives,
            commands: Vec::new(),
            summary: if en {
                format!("Detected Gradle project, default command \"{}\"", cmd)
            } else {
                format!("已识别为 Gradle 项目，默认命令「{}」", cmd)
            },
        });
    }

    None
}

pub(super) fn detect_dotnet_project(
    path: &Path,
    cwd: String,
    folder_name: &str,
    en: bool,
) -> Option<DetectedProject> {
    let entries = fs::read_dir(path).ok()?;
    let mut has_csproj = false;
    let mut has_sln = false;
    let mut proj_name: Option<String> = None;

    for entry in entries.filter_map(|e| e.ok()) {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
            if ext.eq_ignore_ascii_case("csproj") || ext.eq_ignore_ascii_case("fsproj") {
                has_csproj = true;
                if proj_name.is_none() {
                    proj_name = p.file_stem().and_then(|s| s.to_str()).map(str::to_string);
                }
            } else if ext.eq_ignore_ascii_case("sln") {
                has_sln = true;
            }
        }
    }

    if !(has_csproj || has_sln) {
        return None;
    }

    let suggested_name = proj_name.unwrap_or_else(|| folder_name.to_string());
    let mut alternatives = vec![
        CommandOption {
            id: "dotnet-watch".to_string(),
            label: "dotnet watch run".to_string(),
            command: "dotnet watch run".to_string(),
            cwd: None,
            url: Some("http://localhost:5000".to_string()),
        },
        CommandOption {
            id: "dotnet-run".to_string(),
            label: "dotnet run".to_string(),
            command: "dotnet run".to_string(),
            cwd: None,
            url: Some("http://localhost:5000".to_string()),
        },
    ];
    if has_compose_file(path) {
        alternatives.push(CommandOption {
            id: "docker-compose".to_string(),
            label: "Docker Compose".to_string(),
            command: "docker compose up".to_string(),
            cwd: None,
            url: None,
        });
    }

    Some(DetectedProject {
        cwd,
        suggested_id: slugify(&suggested_name),
        suggested_name,
        project_type: ".NET".to_string(),
        group: Some("Backend".to_string()),
        shell: default_shell(),
        command: "dotnet watch run".to_string(),
        url: Some("http://localhost:5000".to_string()),
        package_manager: Some("dotnet".to_string()),
        alternatives,
        commands: Vec::new(),
        summary: if en {
            "Detected .NET project, default command \"dotnet watch run\"".to_string()
        } else {
            "已识别为 .NET 项目，默认命令「dotnet watch run」".to_string()
        },
    })
}

pub(super) fn detect_deno_project(
    path: &Path,
    cwd: String,
    folder_name: &str,
    en: bool,
) -> Option<DetectedProject> {
    let deno_path = if path.join("deno.json").is_file() {
        path.join("deno.json")
    } else if path.join("deno.jsonc").is_file() {
        path.join("deno.jsonc")
    } else {
        return None;
    };

    let raw = fs::read_to_string(&deno_path).unwrap_or_default();
    let parsed: Option<Value> = serde_json::from_str(&raw).ok();
    let tasks = parsed
        .as_ref()
        .and_then(|v| v.get("tasks"))
        .and_then(|t| t.as_object());

    let mut alternatives = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    if let Some(task_map) = tasks {
        for key in ["dev", "start", "serve"] {
            if let Some(body) = task_map.get(key).and_then(|v| v.as_str()) {
                let port_url =
                    extract_port_from_command(body).map(|p| format!("http://localhost:{}", p));
                push_unique_option(
                    &mut alternatives,
                    &mut seen,
                    CommandOption {
                        id: slugify(key),
                        label: format!("deno task {}", key),
                        command: format!("deno task {}", key),
                        cwd: None,
                        url: port_url,
                    },
                );
            }
        }
    }

    if alternatives.is_empty() {
        push_unique_option(
            &mut alternatives,
            &mut seen,
            CommandOption {
                id: "deno-dev".to_string(),
                label: "deno task dev".to_string(),
                command: "deno task dev".to_string(),
                cwd: None,
                url: None,
            },
        );
    }

    let primary = alternatives[0].command.clone();
    let url = alternatives[0].url.clone();

    Some(DetectedProject {
        cwd,
        suggested_id: slugify(folder_name),
        suggested_name: folder_name.to_string(),
        project_type: "Deno".to_string(),
        group: Some("Backend".to_string()),
        shell: default_shell(),
        command: primary.clone(),
        url,
        package_manager: Some("deno".to_string()),
        alternatives,
        commands: Vec::new(),
        summary: if en {
            format!("Detected Deno project, default command \"{}\"", primary)
        } else {
            format!("已识别为 Deno 项目，默认命令「{}」", primary)
        },
    })
}

pub(super) fn detect_php_project(
    path: &Path,
    cwd: String,
    folder_name: &str,
    en: bool,
) -> Option<DetectedProject> {
    let has_composer = path.join("composer.json").is_file();
    let has_artisan = path.join("artisan").is_file();
    if !has_composer && !has_artisan {
        return None;
    }

    let mut alternatives = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let (project_type, default_url) = if has_artisan {
        push_unique_option(
            &mut alternatives,
            &mut seen,
            CommandOption {
                id: "artisan-serve".to_string(),
                label: "php artisan serve".to_string(),
                command: "php artisan serve".to_string(),
                cwd: None,
                url: Some("http://localhost:8000".to_string()),
            },
        );
        ("PHP (Laravel)", Some("http://localhost:8000".to_string()))
    } else {
        ("PHP (Composer)", None)
    };

    if has_composer
        && let Ok(raw) = fs::read_to_string(path.join("composer.json"))
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
        && let Some(scripts) = val.get("scripts").and_then(|s| s.as_object())
    {
        for key in ["dev", "serve", "start"] {
            if scripts.contains_key(key) {
                push_unique_option(
                    &mut alternatives,
                    &mut seen,
                    CommandOption {
                        id: slugify(key),
                        label: format!("composer {}", key),
                        command: format!("composer {}", key),
                        cwd: None,
                        url: default_url.clone(),
                    },
                );
            }
        }
    }

    if alternatives.is_empty() {
        push_unique_option(
            &mut alternatives,
            &mut seen,
            CommandOption {
                id: "php-server".to_string(),
                label: if en {
                    "PHP Built-in Server"
                } else {
                    "PHP 内置服务器"
                }
                .to_string(),
                command: "php -S localhost:8000 -t public".to_string(),
                cwd: None,
                url: Some("http://localhost:8000".to_string()),
            },
        );
    }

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

    let primary = alternatives[0].command.clone();
    let url = alternatives[0].url.clone().or(default_url);

    Some(DetectedProject {
        cwd,
        suggested_id: slugify(folder_name),
        suggested_name: folder_name.to_string(),
        project_type: project_type.to_string(),
        group: Some("Backend".to_string()),
        shell: default_shell(),
        command: primary.clone(),
        url,
        package_manager: Some("composer".to_string()),
        alternatives,
        commands: Vec::new(),
        summary: if en {
            format!(
                "Detected {} project, default command \"{}\"",
                project_type, primary
            )
        } else {
            format!("已识别为 {} 项目，默认命令「{}」", project_type, primary)
        },
    })
}
