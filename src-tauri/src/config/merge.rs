use super::*;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ImportOptions {
    choices: BTreeMap<String, Choice>,
    replace_env: bool,
    pub revision: Option<u64>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Choice {
    Overwrite,
    Skip,
    Copy,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPlan {
    revision: u64,
    conflicts: Vec<String>,
    added: Vec<String>,
    overwritten: Vec<String>,
    copies: BTreeMap<String, String>,
    binding_conflicts: Vec<String>,
    pub auto_keys: Vec<String>,
    unresolved: Vec<String>,
}

fn unique(id: &str, used: &mut HashSet<String>) -> String {
    for n in 1.. {
        let candidate = format!("{id}-{n}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}

pub(super) fn prepare(
    mut current: ProjectsFile,
    raw: &str,
    replace: bool,
    strip: bool,
    options: &ImportOptions,
    revision: u64,
) -> Result<(ProjectsFile, ImportPlan), String> {
    let imported = parse_config_json(raw)?;
    let value: serde_json::Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    let rows = value.get("projects").unwrap_or(&value);
    let mut plan = ImportPlan {
        revision,
        ..Default::default()
    };
    let mut ids: HashSet<_> = current
        .projects
        .iter()
        .chain(&imported.projects)
        .map(|p| p.id.clone())
        .collect();
    let mut binding_ids: HashSet<_> = current
        .bindings
        .iter()
        .chain(&imported.bindings)
        .map(|b| b.id.clone())
        .collect();
    let mut touched = HashSet::new();
    let mut skipped = HashSet::new();
    let mut incoming = HashSet::new();
    let mut auto = HashSet::new();
    let original_ids: HashSet<_> = current.projects.iter().map(|p| p.id.clone()).collect();
    if replace {
        current = ProjectsFile::default();
    }
    for group in imported.groups {
        if !current.groups.contains(&group) {
            current.groups.push(group);
        }
    }
    for (i, mut p) in imported.projects.into_iter().enumerate() {
        if original_ids.contains(&p.id) {
            plan.conflicts.push(p.id.clone());
            if !replace {
                match options.choices.get(&p.id) {
                    Some(Choice::Skip) => {
                        skipped.insert(p.id);
                        continue;
                    }
                    Some(Choice::Copy) => {
                        let id = unique(&p.id, &mut ids);
                        plan.copies.insert(p.id.clone(), id.clone());
                        p.id = id;
                    }
                    _ => {}
                }
            }
        }
        if let Some(old) = current.projects.iter().find(|old| old.id == p.id) {
            // 缺省字段始终保留；只有明确选择替换时，空对象才表示清空。
            if !options.replace_env || rows[i].get("env").is_none() {
                p.env.extend(old.env.clone());
            }
            for (j, c) in p.commands.iter_mut().enumerate() {
                if (!options.replace_env || rows[i]["commands"][j].get("env").is_none())
                    && let Some(previous) = old.commands.iter().find(|old| old.id == c.id)
                {
                    c.env.extend(previous.env.clone());
                }
            }
        }
        touched.insert(p.id.clone());
        if p.commands.is_empty() && p.auto_start {
            auto.insert(p.id.clone());
        }
        for c in &mut p.commands {
            if p.auto_start || c.auto_start {
                auto.insert(make_session_key(&p.id, Some(&c.id)));
            }
            if strip {
                c.auto_start = false;
            }
        }
        if strip {
            p.auto_start = false;
        }
        if original_ids.contains(&p.id) {
            plan.overwritten.push(p.id.clone());
        } else {
            plan.added.push(p.id.clone());
        }
        if let Some(old) = current.projects.iter_mut().find(|old| old.id == p.id) {
            *old = p;
        } else {
            current.projects.push(p);
        }
    }
    for mut b in imported.bindings {
        b.targets.retain(|t| !skipped.contains(&t.project_id));
        if b.targets.is_empty() {
            continue;
        }
        b.remap_dependencies(&plan.copies);
        let mut remapped = false;
        for t in &mut b.targets {
            if let Some(id) = plan.copies.get(&t.project_id) {
                t.project_id.clone_from(id);
                remapped = true;
            }
        }
        if current.bindings.iter().any(|old| old.id == b.id) {
            if remapped || !skipped.is_empty() {
                b.id = unique(&b.id, &mut binding_ids);
            } else {
                plan.binding_conflicts.push(b.id.clone());
            }
        }
        incoming.insert(b.id.clone());
        if let Some(old) = current.bindings.iter_mut().find(|old| old.id == b.id) {
            *old = b;
        } else {
            current.bindings.push(b);
        }
    }
    let mut preserved = Vec::new();
    for b in &mut current.bindings {
        let imported_binding = incoming.contains(&b.id);
        let mut affected = imported_binding;
        for target in &b.targets {
            if !imported_binding && !touched.contains(&target.project_id) {
                continue;
            }
            affected = true;
            let key = current
                .projects
                .iter()
                .find(|p| p.id == target.project_id)
                .and_then(|p| p.resolve_command(target.command_id.as_deref()).ok());
            if let Some(resolved) = key {
                if b.auto_start {
                    auto.insert(resolved.session_key);
                }
            } else {
                plan.unresolved.push(format!(
                    "{} → {}",
                    b.id,
                    make_session_key(&target.project_id, target.command_id.as_deref())
                ));
            }
        }
        if strip && b.auto_start && affected {
            // 混合绑定保留手动启动能力，未受影响的旧目标继续自启动。
            if !imported_binding {
                let mut rest = b.clone();
                rest.targets.retain(|t| !touched.contains(&t.project_id));
                if !rest.targets.is_empty() {
                    rest.id = unique(&b.id, &mut binding_ids);
                    rest.name
                        .push_str(i18n::tr("（原自启动）", " (previous auto-start)"));
                    preserved.push(rest);
                }
            }
            b.auto_start = false;
        }
    }
    current.bindings.extend(preserved);
    current.schema_version = Some(CURRENT_SCHEMA_VERSION);
    plan.auto_keys = auto.into_iter().collect();
    plan.auto_keys.sort();
    Ok((current, plan))
}
