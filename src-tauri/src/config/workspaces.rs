use super::*;
use crate::pty_manager::PtyManager;
use tauri::Manager;

#[derive(Clone, Serialize, Deserialize)]
pub struct Catalog {
    active: String,
    names: BTreeMap<String, String>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            active: "default".into(),
            names: BTreeMap::from([("default".into(), String::new())]),
        }
    }
}

struct Registry {
    catalog: Catalog,
    original: Option<Vec<u8>>,
    configs: BTreeMap<String, Arc<ConfigManager>>,
}

pub struct Workspaces {
    root: PathBuf,
    registry: Mutex<Registry>,
    app: AppHandle,
}

fn directory(root: &Path, id: &str) -> Result<PathBuf, String> {
    if id == "default" {
        return Ok(root.to_owned());
    }
    if id.len() > 30
        || !id.starts_with('w')
        || id.len() < 2
        || !id[1..].bytes().all(|b| b.is_ascii_digit())
    {
        return Err(conflict());
    }
    let dir = root.join("workspaces").join(id);
    if dir.is_symlink() || dir.join("projects.json").is_symlink() {
        return Err(conflict());
    }
    Ok(dir)
}

pub fn prefix(id: &str) -> String {
    if id == "default" {
        String::new()
    } else {
        format!("::w:{id}::")
    }
}

pub fn belongs(key: &str, prefix: &str) -> bool {
    if prefix.is_empty() {
        !key.starts_with("::w:")
    } else {
        key.starts_with(prefix)
    }
}

impl Workspaces {
    pub fn app_handle(&self) -> AppHandle {
        self.app.clone()
    }

    pub fn init(app: AppHandle) -> Result<Self, String> {
        let path = ensure_config_file()?;
        let root = path.parent().ok_or_else(conflict)?.to_owned();
        let registry = Registry::load(&root)?;
        let result = Self {
            root,
            registry: Mutex::new(registry),
            app,
        };
        result.config(None)?;
        Ok(result)
    }
}

impl Registry {
    fn load(root: &Path) -> Result<Self, String> {
        let dir = root.join("workspaces");
        if dir.is_symlink() || dir.join("catalog.json").is_symlink() {
            return Err(conflict());
        }
        if !dir.exists() {
            fs::create_dir(&dir).map_err(|e| e.to_string())?;
        }
        let original = match fs::read(dir.join("catalog.json")) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        let catalog = match &original {
            Some(bytes) => serde_json::from_slice::<Catalog>(bytes).map_err(|e| e.to_string())?,
            None => Catalog::default(),
        };
        if !catalog.names.contains_key("default") || !catalog.names.contains_key(&catalog.active) {
            return Err(conflict());
        }
        for id in catalog.names.keys() {
            directory(root, id)?;
        }
        Ok(Self {
            catalog,
            original,
            configs: BTreeMap::new(),
        })
    }
}

impl Workspaces {
    pub fn config(&self, workspace: Option<&str>) -> Result<Arc<ConfigManager>, String> {
        let id = workspace.unwrap_or("default");
        let mut guard = self.registry.lock().map_err(|_| conflict())?;
        if !guard.catalog.names.contains_key(id) {
            return Err(conflict());
        }
        if let Some(manager) = guard.configs.get(id) {
            return Ok(manager.clone());
        }
        let path = directory(&self.root, id)?.join("projects.json");
        let app = self.app.clone();
        let scope = prefix(id);
        let manager = Arc::new(ConfigManager::open(
            self.app.clone(),
            path,
            id.to_string(),
            Arc::new(move |data| {
                let keys = collect_valid_session_keys(&data.projects);
                app.state::<PtyManager>()
                    .prune_orphan_sessions(&app, &keys, &scope);
            }),
        )?);
        guard.configs.insert(id.to_owned(), manager.clone());
        Ok(manager)
    }
}

#[tauri::command]
pub fn workspace_catalog(spaces: tauri::State<'_, Workspaces>) -> Result<Catalog, String> {
    Ok(spaces
        .registry
        .lock()
        .map_err(|_| conflict())?
        .catalog
        .clone())
}

#[tauri::command]
pub fn update_workspace(
    spaces: tauri::State<'_, Workspaces>,
    id: Option<String>,
    name: Option<String>,
) -> Result<Catalog, String> {
    let mut guard = spaces.registry.lock().map_err(|_| conflict())?;
    update(&spaces.root, &mut guard, id, name)
}

fn update(
    root: &Path,
    guard: &mut Registry,
    id: Option<String>,
    name: Option<String>,
) -> Result<Catalog, String> {
    let mut next = guard.catalog.clone();
    let name = name.map(|s| s.trim().to_string());
    if let Some(n) = &name
        && (n.is_empty()
            || n.len() > 120
            || next
                .names
                .iter()
                .any(|(key, v)| v == n && Some(key) != id.as_ref()))
    {
        return Err(i18n::tr(
            "工作空间名称无效或重复",
            "Invalid or duplicate workspace name",
        )
        .into());
    }
    if let Some(id) = id {
        if !next.names.contains_key(&id) {
            return Err(conflict());
        }
        if let Some(name) = name {
            next.names.insert(id, name);
        } else {
            if !directory(root, &id)?.is_dir() {
                return Err(conflict());
            }
            next.active = id;
        }
    } else {
        let name = name.ok_or_else(conflict)?;
        let id = format!(
            "w{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let dir = directory(root, &id)?;
        fs::create_dir(&dir).map_err(|e| e.to_string())?;
        storage::save(
            &dir.join("projects.json"),
            None,
            br#"{"schemaVersion":1,"projects":[]}"#,
            false,
        )?;
        next.names.insert(id.clone(), name);
        next.active = id;
    }
    let bytes = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
    storage::save(
        &root.join("workspaces/catalog.json"),
        guard.original.as_deref(),
        &bytes,
        true,
    )?;
    guard.original = Some(bytes);
    guard.catalog = next.clone();
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage4_catalog_persists_without_copying_default() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!(
                "workspace-test-{}-{:?}",
                std::process::id(),
                thread::current().id()
            ));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("projects.json"), b"[]").unwrap();
        let mut catalog = Registry::load(&root).unwrap();
        let mut stale = Registry::load(&root).unwrap();
        let id = update(&root, &mut catalog, None, Some("A".into()))
            .unwrap()
            .active;
        let contents =
            fs::read_to_string(directory(&root, &id).unwrap().join("projects.json")).unwrap();
        assert!(parse_config_json(&contents).unwrap().projects.is_empty());
        update(&root, &mut catalog, Some(id.clone()), Some("B".into())).unwrap();
        assert!(update(&root, &mut stale, Some("default".into()), None).is_err());
        let mut reloaded = Registry::load(&root).unwrap();
        assert_eq!(reloaded.catalog.active, id);
        assert_eq!(reloaded.catalog.names[&id], "B");
        update(&root, &mut reloaded, Some("default".into()), None).unwrap();
        assert_eq!(Registry::load(&root).unwrap().catalog.active, "default");
        assert_eq!(fs::read(root.join("projects.json")).unwrap(), b"[]");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stage4_scopes_and_paths() {
        let root = Path::new(".");
        for id in ["../w1", "w1/../../", "w", "W2", "other"] {
            assert!(directory(root, id).is_err());
        }
        assert_eq!(directory(root, "default").unwrap(), root);
        for id in ["default", "w1", "w11"] {
            let key = format!("{}api::dev", prefix(id));
            for space in ["default", "w1", "w11"] {
                assert_eq!(belongs(&key, &prefix(space)), id == space);
            }
        }
    }
}
