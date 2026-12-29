//! Passive tool discovery. All search directories and probe results are supplied
//! by the caller, so fixtures never depend on the test worker's PATH.
use super::{Catalog, Harness, newer};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Debug, PartialEq, Eq)]
pub struct Located {
    pub path: PathBuf,
    pub managed: bool,
}

pub fn search_path(dirs: &[PathBuf], tools_bin: &Path, owned: bool) -> Vec<PathBuf> {
    let mut ordered: Vec<_> = dirs
        .iter()
        .filter(|p| !p.as_os_str().is_empty() && p.as_path() != tools_bin)
        .cloned()
        .collect();
    ordered.insert(if owned { 0 } else { ordered.len() }, tools_bin.to_owned());
    ordered
}

fn runnable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        false
    }
}

impl Catalog {
    /// Required runtimes win over an opt-out. Optional defaults can be turned off.
    /// Choices are keyed by manifest id, while assignments use runtime names.
    pub fn wanted<'a>(
        &'a self,
        required: &[&str],
        defaults: &[&str],
        choices: &BTreeMap<String, bool>,
    ) -> BTreeSet<&'a str> {
        self.iter()
            .filter(|spec| {
                required.contains(&spec.runtime.as_str())
                    || choices
                        .get(&spec.id)
                        .copied()
                        .unwrap_or_else(|| defaults.contains(&spec.runtime.as_str()))
            })
            .map(|spec| spec.id.as_str())
            .collect()
    }
}

#[derive(Default)]
pub struct ToolStatus<'a> {
    pub location: Option<&'a Located>,
    pub installed_version: &'a str,
    pub latest: &'a str,
    pub wanted: bool,
}

impl Harness {
    pub fn locate(&self, dirs: &[PathBuf], tools_bin: &Path, owned: bool) -> Option<Located> {
        search_path(dirs, tools_bin, owned)
            .into_iter()
            .find_map(|dir| {
                let path = dir.join(&self.executable);
                runnable(&path).then(|| Located {
                    path,
                    managed: dir == tools_bin,
                })
            })
    }

    /// Build an idle report from observations, excluding local paths, command
    /// output and credentials. A rejected login is a failed harness check.
    pub fn report(&self, status: ToolStatus<'_>, runtime: &Value) -> Value {
        let (source, auth, installed) = match status.location {
            Some(loc) => (
                if loc.managed { "tools" } else { "path" },
                match runtime["authenticated"].as_str() {
                    Some("rejected") => "failed",
                    None | Some("") => "unknown",
                    Some(state) => state,
                },
                status.installed_version,
            ),
            None => ("", "missing", ""),
        };
        let pinned = self.update.policy == "pinned";
        let managed = source == "tools";
        let has_update = newer(status.latest, installed);
        let hold = if !pinned && has_update {
            self.held(status.latest, installed)
        } else {
            None
        };
        let available = managed && has_update && hold.is_none();
        let detail = self.problem(installed).or(hold).unwrap_or_default();
        let mut row = json!({
            "name": self.name, "runtime": self.host, "installed": status.location.is_some(),
            "source": source, "managed": managed, "authenticated": auth,
            "version": installed.chars().take(100).collect::<String>(),
            "latest": status.latest.chars().take(100).collect::<String>(),
            "pinned": pinned, "pin": if pinned { self.update.pin.as_str() } else { "" },
            "update_available": available, "wanted": status.wanted, "state":"idle", "detail":detail,
        });
        for key in ["goals", "commands"] {
            if let Some(v) = runtime.get(key) {
                row[key] = v.clone();
            }
        }
        row
    }
}
