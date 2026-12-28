use super::*;
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

fn stamp() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn private_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|e| e.to_string())?;
    if let Err(err) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(err.to_string());
    }
    Ok(())
}

fn directory(path: &Path) -> Result<PathBuf, String> {
    let dir = path.with_file_name("config-history");
    if !dir.exists() {
        let builder = &mut fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&dir).map_err(|e| e.to_string())?;
    }
    if dir.is_symlink() || !dir.is_dir() {
        return Err(i18n::tr("备份目录无效", "Invalid backup directory").into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    Ok(dir)
}

pub(super) fn list(path: &Path) -> Result<Vec<String>, String> {
    let dir = directory(path)?;
    let mut names = Vec::new();
    for item in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let item = item.map_err(|e| e.to_string())?;
        let name = item.file_name().to_string_lossy().into_owned();
        if name
            .strip_suffix(".json")
            .is_some_and(|n| n.len() == 20 && n.bytes().all(|b| b.is_ascii_digit()))
            && item.file_type().is_ok_and(|t| t.is_file())
        {
            names.push(name);
        }
    }
    names.sort_unstable_by(|a, b| b.cmp(a));
    Ok(names)
}

pub(super) fn restore_data(path: &Path, name: &str) -> Result<ProjectsFile, String> {
    if !list(path)?.iter().any(|n| n == name) {
        return Err(i18n::tr("未找到备份", "Backup not found").into());
    }
    parse_config_json(&fs::read_to_string(directory(path)?.join(name)).map_err(|e| e.to_string())?)
}

pub(super) fn save(
    path: &Path,
    expected: Option<&[u8]>,
    bytes: &[u8],
    valid: bool,
) -> Result<(), String> {
    let tmp = path.with_file_name(format!(".projects-{}-{}.tmp", std::process::id(), stamp()));
    private_write(&tmp, bytes)?;
    let mut created = None;
    let mut expired = Vec::new();
    let result = (|| {
        // 同目录原子替换，失败时绝不回退到截断原文件。
        let check = || match (fs::read(path), expected) {
            (Ok(current), Some(old)) if current == old => Ok(()),
            (Err(e), None) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(conflict()),
        };
        check()?;
        if let Some(old) = expected {
            let dir = directory(path)?;
            let names = list(path)?;
            let next = names
                .first()
                .and_then(|n| n[..20].parse::<u128>().ok())
                .unwrap_or(0)
                + 1;
            let extension = if valid { "json" } else { "original" };
            let backup = dir.join(format!("{:020}.{extension}", stamp().max(next)));
            private_write(&backup, old)?;
            created = Some(backup);
            if valid {
                for name in names.iter().skip(9) {
                    expired.push(dir.join(name));
                }
            }
            check()?;
        }
        fs::rename(&tmp, path).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
        if let Some(backup) = created {
            let _ = fs::remove_file(backup);
        }
    } else {
        for backup in expired {
            if fs::remove_file(backup).is_err() {
                logger::warn("config", "无法清理过期配置备份，下次保存时重试");
            }
        }
    }
    result
}
