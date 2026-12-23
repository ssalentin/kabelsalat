//! Machine-local package roots shared by the GUI, attached and headless MCP.
//! Changing a root never moves a package, or redirects an open session.
use super::{config_path, home_dir, load_config_str, save_config_values_to};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Library {
    Sessions,
    Songs,
    Racks,
    Fx,
}

impl Library {
    pub const ALL: [Self; 4] = [Self::Sessions, Self::Songs, Self::Racks, Self::Fx];

    pub fn field(self) -> &'static str {
        match self {
            Self::Sessions => "sessions_dir",
            Self::Songs => "songs_dir",
            Self::Racks => "rig_presets_dir",
            Self::Fx => "fx_chains_dir",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sessions => "Sessions",
            Self::Songs => "Songs",
            Self::Racks => "Rack presets",
            Self::Fx => "FX chains",
        }
    }

    pub fn default_dir(self) -> PathBuf {
        let root = if cfg!(test) {
            std::env::temp_dir().join(format!("kabelsalat-libraries-{}", std::process::id()))
        } else {
            home_dir()
        };
        root.join(match self {
            Self::Sessions => "kabelsalat-sessions",
            Self::Songs => "kabelsalat-songs",
            Self::Racks => "kabelsalat-rig-presets",
            Self::Fx => "kabelsalat-fx-chains",
        })
    }

    pub fn load(self) -> PathBuf {
        if let Some(dir) = load_config_str(self.field()).and_then(|s| normalize(&s).ok()) {
            return dir;
        }
        let dir = self.default_dir();
        let _ = std::fs::create_dir_all(&dir);
        dir
    }
}

fn normalize(text: &str) -> Result<PathBuf, String> {
    let text = text.trim();
    let dir = match text.strip_prefix("~/") {
        Some(rest) => home_dir().join(rest.trim_start_matches('/')),
        None => PathBuf::from(text),
    };
    if !dir.is_absolute() || text.contains(['\n', '\r', '\0']) {
        return Err("Use an absolute folder path beginning with / or ~/.".into());
    }
    Ok(dir)
}

/// Validate the whole patch first. Custom paths must already exist so a
/// typo or an offline mount cannot silently start a second library.
pub fn apply(obj: &Map<String, Value>) -> Result<Vec<(Library, PathBuf)>, String> {
    let mut changes = Vec::new();
    let mut fields = Vec::new();
    for lib in Library::ALL {
        let Some(value) = obj.get(lib.field()) else {
            continue;
        };
        let dir = match value {
            Value::Null => lib.default_dir(),
            Value::String(s) => normalize(s)?,
            _ => return Err(format!("{} expects a folder path or null", lib.field())),
        };
        if value.is_null() {
            std::fs::create_dir_all(&dir)
                .map_err(|e| format!("Cannot restore {}: {e}", dir.display()))?;
        }
        check_folder(&dir)?;
        fields.push((
            lib.field(),
            if value.is_null() {
                Value::Null
            } else {
                json!(&dir)
            },
        ));
        changes.push((lib, dir));
    }
    if !changes.is_empty() && !cfg!(test) {
        save_config_values_to(&config_path(), &fields)
            .map_err(|e| format!("Saving library folders failed: {e}"))?;
    }
    Ok(changes)
}

pub fn check_folder(dir: &Path) -> Result<(), String> {
    std::fs::read_dir(dir)
        .map(|_| ())
        .map_err(|e| format!("Cannot open {}: {e}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_patch_is_atomic_and_defaults_are_isolated() {
        let root = std::env::temp_dir();
        let change = |v: Value| apply(v.as_object().unwrap());
        assert!(change(json!({"sessions_dir": root, "fx_chains_dir": "relative"})).is_err());
        assert!(change(json!({"rig_presets_dir": root.join("ksalat-does-not-exist")})).is_err());
        assert_eq!(
            change(json!({"sessions_dir": root, "rig_presets_dir": null})).unwrap(),
            vec![
                (Library::Sessions, root.clone()),
                (Library::Racks, Library::Racks.default_dir())
            ]
        );
        assert!(Library::Fx.default_dir().starts_with(root));
    }
}
