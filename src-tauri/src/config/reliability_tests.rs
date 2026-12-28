use super::*;

#[test]
fn stage3_preserves_health_and_dependencies() {
    let raw = r#"{"projects":[{"id":"db","name":"db","command":"run","cwd":".","health":{"tcp":5432,"timeoutMs":8000,"intervalMs":200}}],"bindings":[{"id":"b","name":"b","targets":[{"projectId":"db"}],"dependencies":{"db":[]}}]}"#;
    let data = parse_config_json(raw).unwrap();
    let saved = export_projects_json(&data, false).unwrap();
    assert!(saved.contains("5432") && saved.contains("dependencies"));
    assert!(parse_config_json(&raw.replace("5432", "0")).is_err());
}

#[test]
fn stage4_workspace_restore_and_retry_revision() {
    isolated(r#"[{"id":"api","name":"first","cwd":".","command":"fake","retry":{"limit":2,"delayMs":300}}]"#, |first| {
        let dir = first.config_path.parent().unwrap().join("w2");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("projects.json");
        fs::write(&path, r#"[{"id":"api","name":"second","cwd":".","command":"fake2"}]"#).unwrap();
        let mut state = ConfigState::default();
        state.reload(&path);
        let second = ConfigManager { config_path: path, state: Arc::new(Mutex::new(state)), _watcher: Mutex::new(None) };
        let saved = first.export_json(false).unwrap();
        let version = first.get_payload().revision;
        assert_eq!(first.get_project("api", Some(version)).unwrap().unwrap().retry.unwrap().limit, 2);
        first.create_group("dev").unwrap();
        assert!(first.get_project("api", Some(version)).is_err());
        assert!(second.history().unwrap().is_empty());
        let backup = first.history().unwrap()[0].clone();
        assert!(second.recover(Some(backup.clone()), 1).is_err());
        first.recover(Some(backup), first.get_payload().revision).unwrap();
        assert_eq!(first.export_json(false).unwrap(), saved);
        assert!(!second.export_json(false).unwrap().contains("first"));
        assert!(second.export_json(false).unwrap().contains("second"));
        assert!(parse_config_json(&saved.replace("300", "0")).is_err());
    });
}

fn isolated(raw: &str, run: impl FnOnce(&ConfigManager)) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(format!(
            "config-test-{}-{:?}",
            std::process::id(),
            thread::current().id()
        ));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("projects.json");
    fs::write(&path, raw).unwrap();
    let mut state = ConfigState::default();
    state.reload(&path);
    let manager = ConfigManager {
        config_path: path,
        state: Arc::new(Mutex::new(state)),
        _watcher: Mutex::new(None),
    };
    run(&manager);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rejects_invalid_startup_and_stale_disk_or_revision() {
    isolated("{", |m| {
        assert!(m.create_group("x").is_err());
        assert_eq!(fs::read(&m.config_path).unwrap(), b"{");
        fs::write(&m.config_path, "[]").unwrap();
        m.recover(None, 0).unwrap();
        let (data, revision) = m.snapshot().unwrap();
        m.create_group("x").unwrap();
        let stale: ProjectConfig =
            serde_json::from_str(r#"{"id":"x","name":"x","cwd":".","command":"old"}"#).unwrap();
        assert!(m.upsert_project(stale, None, revision).is_err());
        assert!(m.commit_update(data, revision, false).is_err());
        fs::write(&m.config_path, "[]").unwrap();
        assert!(m.delete_group("x").is_err());
        assert_eq!(fs::read(&m.config_path).unwrap(), b"[]");
    });
}

#[test]
fn rotates_and_restores_protected_config() {
    isolated("[]", |m| {
        for i in 0..12 {
            m.create_group(&i.to_string()).unwrap();
        }
        let names = m.history().unwrap();
        assert_eq!(names.len(), 10);
        let newer = r#"{"schemaVersion":999,"projects":[]}"#;
        fs::write(&m.config_path, newer).unwrap();
        let locked = m.recover(None, 0).unwrap();
        assert!(locked.error.is_some());
        assert!(m.delete_group("1").is_err());
        assert!(
            m.recover(Some("../projects.json".into()), locked.revision)
                .is_err()
        );
        let restored = m.recover(Some(names[0].clone()), locked.revision).unwrap();
        assert_eq!(restored.groups.len(), 11);
        assert!(
            fs::read_dir(m.config_path.with_file_name("config-history"))
                .unwrap()
                .any(|e| fs::read(e.unwrap().path()).unwrap() == newer.as_bytes())
        );
    });
}

#[test]
fn backup_failure_keeps_original() {
    isolated("[]", |m| {
        fs::write(m.config_path.with_file_name("config-history"), "blocked").unwrap();
        assert!(m.create_group("x").is_err());
        assert_eq!(fs::read(&m.config_path).unwrap(), b"[]");
    });
}

#[test]
fn conflict_choices_and_effective_auto_keys() {
    let current = parse_config_json(r#"{"projects":[{"id":"a","name":"A","command":"old","cwd":".","env":{"X":"1"}},{"id":"z","name":"Z","command":"ok","cwd":".","autoStart":true}],"bindings":[{"id":"old","name":"mixed","autoStart":true,"targets":[{"projectId":"a"},{"projectId":"z"}]}]}"#).unwrap();
    let raw = r#"{"projects":[{"id":"a","name":"A","command":"new","cwd":".","env":{}}],"bindings":[{"id":"b","name":"B","targets":[{"projectId":"a"}]}]}"#;
    let run = |options: &str| {
        merge::prepare(
            current.clone(),
            raw,
            false,
            true,
            &serde_json::from_str(options).unwrap(),
            1,
        )
        .unwrap()
    };
    let (merged, plan) = run("{}");
    assert_eq!(
        serde_json::to_value(plan).unwrap()["autoKeys"],
        serde_json::json!(["a"])
    );
    assert!(merged.projects[1].auto_start);
    assert!(
        merged
            .bindings
            .iter()
            .any(|b| b.auto_start && b.targets.len() == 1 && b.targets[0].project_id == "z")
    );
    assert_eq!(merged.projects[0].env.len(), 1);
    assert!(run(r#"{"replaceEnv":true}"#).0.projects[0].env.is_empty());
    assert_eq!(run(r#"{"choices":{"a":"skip"}}"#).0, current);
    let (copy, _) = run(r#"{"choices":{"a":"copy"}}"#);
    assert_eq!(copy.bindings[1].targets[0].project_id, "a-1");
    assert!(copy.bindings[0].auto_start);
}

#[cfg(windows)]
#[test]
fn locked_destination_prevents_replace_without_losing_history() {
    use std::os::windows::fs::OpenOptionsExt;
    isolated("[]", |m| {
        let _handle = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&m.config_path)
            .unwrap();
        assert!(m.create_group("blocked").is_err());
        assert_eq!(fs::read(&m.config_path).unwrap(), b"[]");
        assert!(m.history().unwrap().is_empty());
    });
}
