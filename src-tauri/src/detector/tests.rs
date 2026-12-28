use super::*;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

fn make_temp_dir(label: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("devpanel_detect_{}_{}", label, nanos));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn detects_vite_pnpm_project() {
    let dir = make_temp_dir("vite_pnpm");
    fs::write(dir.join("pnpm-lock.yaml"), "").unwrap();
    fs::write(
        dir.join("package.json"),
        r#"{
          "name": "@acme/web-console",
          "scripts": {
            "dev": "vite --port 5178",
            "preview": "vite preview"
          },
          "dependencies": { "react": "^19.0.0" },
          "devDependencies": { "vite": "^6.0.0" }
        }"#,
    )
    .unwrap();

    let res = detect_project(&dir).unwrap();
    assert_eq!(res.project_type, "Vite + React");
    assert_eq!(res.package_manager.as_deref(), Some("pnpm"));
    if cfg!(windows) {
        assert_eq!(res.command, "pnpm run dev --host 127.0.0.1");
        assert_eq!(res.alternatives.len(), 3);
    } else {
        assert_eq!(res.command, "pnpm run dev");
        assert_eq!(res.alternatives.len(), 2);
    }
    assert_eq!(res.url.as_deref(), Some("http://localhost:5178"));
    assert_eq!(res.suggested_id, "web-console");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn detects_vite_config_port_and_host() {
    let dir_no_host = make_temp_dir("vite_port_only");
    fs::write(
        dir_no_host.join("package.json"),
        r#"{
          "name": "web-no-host",
          "scripts": { "dev": "vite" },
          "dependencies": { "vue": "^3.5.0" },
          "devDependencies": { "vite": "^8.0.0" }
        }"#,
    )
    .unwrap();
    fs::write(
        dir_no_host.join("vite.config.ts"),
        "export default defineConfig({\n  server: {\n    // host: '0.0.0.0',\n    port: 5175,\n    strictPort: true\n  }\n})\n",
    )
    .unwrap();
    let res1 = detect_project(&dir_no_host).unwrap();
    assert_eq!(res1.project_type, "Vite + Vue");
    assert_eq!(res1.url.as_deref(), Some("http://localhost:5175"));
    if cfg!(windows) {
        assert_eq!(res1.command, "npm run dev -- --host 127.0.0.1");
        assert!(res1.alternatives.iter().any(|o| o.command == "npm run dev"));
    }
    let _ = fs::remove_dir_all(&dir_no_host);

    let dir_with_host = make_temp_dir("vite_with_host");
    fs::write(
        dir_with_host.join("package.json"),
        r#"{
          "name": "web-with-host",
          "scripts": { "dev": "vite" },
          "dependencies": { "vue": "^3.5.0" },
          "devDependencies": { "vite": "^8.0.0" }
        }"#,
    )
    .unwrap();
    fs::write(
        dir_with_host.join("vite.config.ts"),
        "export default defineConfig({\n  server: {\n    host: '127.0.0.1',\n    port: 5179\n  }\n})\n",
    )
    .unwrap();
    let res2 = detect_project(&dir_with_host).unwrap();
    assert_eq!(res2.command, "npm run dev");
    assert_eq!(res2.url.as_deref(), Some("http://localhost:5179"));
    assert_eq!(res2.alternatives.len(), 1);
    let _ = fs::remove_dir_all(&dir_with_host);
}

#[test]
fn detects_spring_boot_ports_from_yaml_and_properties() {
    let yaml_dir = make_temp_dir("spring_yaml");
    fs::create_dir_all(yaml_dir.join("src/main/resources")).unwrap();
    fs::write(
        yaml_dir.join("pom.xml"),
        "<project><dependencies><dependency>spring-boot-starter-web</dependency></dependencies></project>",
    )
    .unwrap();
    fs::write(
        yaml_dir.join("src/main/resources/application.yaml"),
        "server:\n  port: ${SERVER_PORT:9100} # dev port\nspring:\n  application:\n    name: demo\n",
    )
    .unwrap();
    let res_yaml = detect_project(&yaml_dir).unwrap();
    assert_eq!(res_yaml.project_type, "Java (Spring Boot / Maven)");
    assert_eq!(res_yaml.url.as_deref(), Some("http://localhost:9100"));
    let _ = fs::remove_dir_all(&yaml_dir);

    let props_dir = make_temp_dir("spring_props");
    fs::create_dir_all(props_dir.join("src/main/resources")).unwrap();
    fs::write(
        props_dir.join("pom.xml"),
        "<project><dependencies><dependency>spring-boot-starter-web</dependency></dependencies></project>",
    )
    .unwrap();
    fs::write(
        props_dir.join("src/main/resources/application.properties"),
        "# comment\nserver.port=8090\n",
    )
    .unwrap();
    let res_props = detect_project(&props_dir).unwrap();
    assert_eq!(res_props.url.as_deref(), Some("http://localhost:8090"));
    let _ = fs::remove_dir_all(&props_dir);
}

#[test]
fn detects_tauri_project() {
    let dir = make_temp_dir("tauri");
    fs::create_dir_all(dir.join("src-tauri")).unwrap();
    fs::write(
        dir.join("src-tauri").join("tauri.conf.json"),
        r#"{"build":{"devUrl":"http://127.0.0.1:1420"}}"#,
    )
    .unwrap();
    fs::write(
        dir.join("package.json"),
        r#"{
          "name": "dev-panel",
          "scripts": { "dev": "vite", "tauri": "tauri" },
          "devDependencies": { "@tauri-apps/cli": "^2", "vite": "^6" }
        }"#,
    )
    .unwrap();

    let res = detect_project(&dir).unwrap();
    assert_eq!(res.project_type, "Tauri 桌面应用");
    assert_eq!(res.command, "npm run tauri dev");
    assert_eq!(res.url.as_deref(), Some("http://127.0.0.1:1420"));
    assert_eq!(res.group.as_deref(), Some("Desktop"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn detects_rust_python_go_and_unknown() {
    let rust_dir = make_temp_dir("rust");
    fs::write(
        rust_dir.join("Cargo.toml"),
        "[package]\nname = \"my-api\"\n[dependencies]\naxum = \"0.8\"\n",
    )
    .unwrap();
    let rust_res = detect_project(&rust_dir).unwrap();
    assert_eq!(rust_res.project_type, "Rust (Cargo)");
    assert_eq!(rust_res.command, "cargo run");
    assert_eq!(rust_res.url.as_deref(), Some("http://localhost:8080"));
    let _ = fs::remove_dir_all(&rust_dir);

    let py_dir = make_temp_dir("fastapi");
    fs::write(
        py_dir.join("pyproject.toml"),
        "[project]\ndependencies = [\"fastapi\", \"uvicorn\"]\n",
    )
    .unwrap();
    fs::write(py_dir.join("main.py"), "").unwrap();
    let py_res = detect_project(&py_dir).unwrap();
    assert_eq!(py_res.project_type, "Python (FastAPI)");
    assert!(py_res.command.contains("uvicorn main:app --reload"));
    let _ = fs::remove_dir_all(&py_dir);

    let go_dir = make_temp_dir("go");
    fs::write(
        go_dir.join("go.mod"),
        "module example.com/svc\nrequire github.com/gin-gonic/gin v1.10.0\n",
    )
    .unwrap();
    let go_res = detect_project(&go_dir).unwrap();
    assert_eq!(go_res.project_type, "Go");
    assert_eq!(go_res.command, "go run .");
    assert_eq!(go_res.url.as_deref(), Some("http://localhost:8080"));
    let _ = fs::remove_dir_all(&go_dir);

    let empty_dir = make_temp_dir("empty");
    let empty_res = detect_project(&empty_dir).unwrap();
    assert_eq!(empty_res.project_type, "自定义目录");
    assert_eq!(empty_res.command, "");
    let _ = fs::remove_dir_all(&empty_dir);
}

#[test]
fn detects_cargo_workspace_multiple_binaries() {
    let dir = make_temp_dir("cargo_ws");
    fs::write(
        dir.join("Cargo.toml"),
        "[workspace]\nresolver = \"3\"\nmembers = [\"crates/agent-core\", \"crates/agent-app\", \"crates/agent-update\"]\n",
    )
    .unwrap();

    let app_dir = dir.join("crates/agent-app");
    fs::create_dir_all(app_dir.join("src")).unwrap();
    fs::write(
        app_dir.join("Cargo.toml"),
        "[package]\nname = \"liyin-agent-app\"\nversion = \"0.1.0\"\n[[bin]]\nname = \"liyin-rpa-agent\"\npath = \"src/main.rs\"\n[dependencies]\ntauri = \"2\"\n",
    )
    .unwrap();
    fs::write(app_dir.join("src/main.rs"), "fn main() {}").unwrap();

    let core_dir = dir.join("crates/agent-core");
    fs::create_dir_all(core_dir.join("src/bin")).unwrap();
    fs::write(
        core_dir.join("Cargo.toml"),
        "[package]\nname = \"liyin-agent-core\"\nversion = \"0.1.0\"\n[lib]\nname = \"liyin_agent_core\"\n[[bin]]\nname = \"liyin-rpa-agentd\"\npath = \"src/bin/liyin-rpa-agentd.rs\"\n",
    )
    .unwrap();
    fs::write(core_dir.join("src/lib.rs"), "").unwrap();
    fs::write(core_dir.join("src/bin/liyin-rpa-agentd.rs"), "fn main() {}").unwrap();

    let upd_dir = dir.join("crates/agent-update");
    fs::create_dir_all(upd_dir.join("src")).unwrap();
    fs::write(
        upd_dir.join("Cargo.toml"),
        "[package]\nname = \"liyin-agent-update\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(upd_dir.join("src/lib.rs"), "").unwrap();

    let res = detect_project(&dir).unwrap();
    assert_eq!(res.project_type, "Rust (Cargo Workspace)");
    assert_eq!(res.commands.len(), 2);
    assert_eq!(res.commands[0].command, "cargo run -p liyin-agent-app");
    assert_eq!(
        res.commands[1].command,
        "cargo run -p liyin-agent-core --bin liyin-rpa-agentd"
    );
    assert!(!res
        .commands
        .iter()
        .any(|c| c.command.contains("liyin-agent-update")));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn detects_hybrid_node_and_rust_monorepo() {
    let dir = make_temp_dir("hybrid_edge");
    fs::write(
        dir.join("package.json"),
        r#"{
          "name": "liyin-rpa-edge",
          "workspaces": ["contracts", "node-runtime", "packages/*", "examples/*"],
          "scripts": {
            "dev": "npm run dev -w liyin-rpa-devtools --",
            "test:watch": "vitest"
          }
        }"#,
    )
    .unwrap();

    // Library workspace package without runnable scripts should be skipped
    let nr_dir = dir.join("node-runtime");
    fs::create_dir_all(&nr_dir).unwrap();
    fs::write(nr_dir.join("package.json"), r#"{"name": "@liyin/rpa-runtime"}"#).unwrap();

    // Rust Cargo workspace subdir with 2 binaries
    let host_dir = dir.join("agent-host");
    fs::create_dir_all(host_dir.join("crates/agent-app/src")).unwrap();
    fs::create_dir_all(host_dir.join("crates/agent-core/src/bin")).unwrap();
    fs::write(
        host_dir.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\n",
    )
    .unwrap();
    fs::write(
        host_dir.join("crates/agent-app/Cargo.toml"),
        "[package]\nname = \"liyin-agent-app\"\n[[bin]]\nname = \"liyin-rpa-agent\"\npath = \"src/main.rs\"\n[dependencies]\ntauri = \"2\"\n",
    )
    .unwrap();
    fs::write(host_dir.join("crates/agent-app/src/main.rs"), "fn main() {}").unwrap();
    fs::write(
        host_dir.join("crates/agent-core/Cargo.toml"),
        "[package]\nname = \"liyin-agent-core\"\n[lib]\n[[bin]]\nname = \"liyin-rpa-agentd\"\npath = \"src/bin/liyin-rpa-agentd.rs\"\n",
    )
    .unwrap();
    fs::write(host_dir.join("crates/agent-core/src/lib.rs"), "").unwrap();
    fs::write(
        host_dir.join("crates/agent-core/src/bin/liyin-rpa-agentd.rs"),
        "fn main() {}",
    )
    .unwrap();

    let res = detect_project(&dir).unwrap();
    assert_eq!(res.project_type, "多模块项目 (Node.js + Rust)");
    assert_eq!(res.commands.len(), 3);
    assert_eq!(res.commands[0].cwd, None);
    assert_eq!(res.commands[0].command, "npm run dev");
    assert_eq!(res.commands[1].cwd.as_deref(), Some("agent-host"));
    assert_eq!(res.commands[1].command, "cargo run -p liyin-agent-app");
    assert_eq!(res.commands[2].cwd.as_deref(), Some("agent-host"));
    assert_eq!(
        res.commands[2].command,
        "cargo run -p liyin-agent-core --bin liyin-rpa-agentd"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn detects_two_level_pnpm_monorepo_and_more_languages() {
    let mono_dir = make_temp_dir("pnpm_mono");
    fs::write(
        mono_dir.join("package.json"),
        r#"{"name": "acme-workspace", "private": true}"#,
    )
    .unwrap();
    fs::write(
        mono_dir.join("pnpm-workspace.yaml"),
        "packages:\n  - 'apps/*'\n  - 'services/*'\n",
    )
    .unwrap();
    let web_dir = mono_dir.join("apps/web");
    fs::create_dir_all(&web_dir).unwrap();
    fs::write(
        web_dir.join("package.json"),
        r#"{"name":"web","scripts":{"dev":"vite"},"devDependencies":{"vite":"^6.0.0"}}"#,
    )
    .unwrap();
    let api_dir = mono_dir.join("services/api");
    fs::create_dir_all(&api_dir).unwrap();
    fs::write(api_dir.join("go.mod"), "module acme/api\n").unwrap();

    let mono_res = detect_project(&mono_dir).unwrap();
    assert_eq!(mono_res.project_type, "多模块项目 (Vite + Go)");
    assert_eq!(mono_res.commands.len(), 2);
    assert_eq!(mono_res.commands[0].cwd.as_deref(), Some("apps/web"));
    assert_eq!(mono_res.commands[1].cwd.as_deref(), Some("services/api"));
    let _ = fs::remove_dir_all(&mono_dir);

    let dotnet_dir = make_temp_dir("dotnet");
    fs::write(dotnet_dir.join("MyApi.csproj"), "<Project />").unwrap();
    let dotnet_res = detect_project(&dotnet_dir).unwrap();
    assert_eq!(dotnet_res.project_type, ".NET");
    assert_eq!(dotnet_res.command, "dotnet watch run");
    let _ = fs::remove_dir_all(&dotnet_dir);

    let deno_dir = make_temp_dir("deno");
    fs::write(
        deno_dir.join("deno.json"),
        r#"{"tasks":{"dev":"deno run --watch main.ts --port 3456"}}"#,
    )
    .unwrap();
    let deno_res = detect_project(&deno_dir).unwrap();
    assert_eq!(deno_res.project_type, "Deno");
    assert_eq!(deno_res.command, "deno task dev");
    assert_eq!(deno_res.url.as_deref(), Some("http://localhost:3456"));
    let _ = fs::remove_dir_all(&deno_dir);

    let php_dir = make_temp_dir("laravel");
    fs::write(php_dir.join("composer.json"), r#"{"name":"acme/app"}"#).unwrap();
    fs::write(php_dir.join("artisan"), "#!/usr/bin/env php").unwrap();
    let php_res = detect_project(&php_dir).unwrap();
    assert_eq!(php_res.project_type, "PHP (Laravel)");
    assert_eq!(php_res.command, "php artisan serve");
    assert_eq!(php_res.url.as_deref(), Some("http://localhost:8000"));
    let _ = fs::remove_dir_all(&php_dir);
}

#[test]
fn detects_projects_in_english_locale() {
    let empty_dir = make_temp_dir("empty_en");
    let empty_res = detect_project_with_locale(&empty_dir, Locale::En).unwrap();
    assert_eq!(empty_res.project_type, "Custom Directory");
    assert!(empty_res.summary.contains("No common project manifest"));
    let _ = fs::remove_dir_all(&empty_dir);

    let tauri_dir = make_temp_dir("tauri_en");
    let tauri_sub = tauri_dir.join("src-tauri");
    fs::create_dir_all(&tauri_sub).unwrap();
    fs::write(tauri_sub.join("tauri.conf.json"), r#"{"build":{}}"#).unwrap();
    fs::write(
        tauri_dir.join("package.json"),
        r#"{"name":"demo","scripts":{"dev":"vite","tauri":"tauri"},"devDependencies":{"@tauri-apps/cli":"^2"}}"#,
    )
    .unwrap();
    let tauri_res = detect_project_with_locale(&tauri_dir, Locale::En).unwrap();
    assert_eq!(tauri_res.project_type, "Tauri Desktop App");
    assert!(tauri_res.summary.contains("Detected Tauri Desktop App"));
    let _ = fs::remove_dir_all(&tauri_dir);
}
