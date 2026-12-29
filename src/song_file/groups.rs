//! Per-library song groups. The only paths used for playback or package I/O
//! are the original top-level songs. A group holds their exact library names.
use crate::session::{self, Session, SONG_EXT};
use anyhow::{ensure, Context, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const INDEX: &str = ".kabelsalat-song-groups.json";
pub(crate) const ALL: &str = "All songs";
pub(crate) const MAX_NAME: usize = 64;
type Groups = BTreeMap<String, BTreeSet<String>>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    version: u32,
    groups: Groups,
}

/// A single edit can assign several songs and rename the group together.
/// Updating the difference keeps unrelated assignments from another editor.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Edit {
    Create {
        name: String,
        #[serde(default)]
        songs: BTreeSet<String>,
    },
    Update {
        name: String,
        rename_to: Option<String>,
        #[serde(default)]
        add: BTreeSet<String>,
        #[serde(default)]
        remove: BTreeSet<String>,
    },
    /// Forget the group, keeping all songs and their media.
    Remove { name: String },
}

fn checked_name(name: &str) -> Result<&str> {
    let name = name.trim();
    ensure!(!name.is_empty(), "Enter a group name.");
    ensure!(!name.eq_ignore_ascii_case(ALL), "Choose a name other than “{ALL}”.");
    ensure!(name.chars().count() <= MAX_NAME, "Use at most {MAX_NAME} characters.");
    ensure!(
        !matches!(name, "." | "..") && !name.contains(['/', '\\']) && !name.contains(char::is_control),
        "Choose a group name without slashes or control characters."
    );
    Ok(name)
}

/// The library root itself can have a file-manager alias. Compare that root
/// alone, never canonicalize an untrusted drop through a group or song link.
fn same_root(dir: &Path, dropped: &Path) -> bool {
    dir == dropped
        || fs::metadata(dir)
            .is_ok_and(|a| fs::metadata(dropped).is_ok_and(|b| (a.dev(), a.ino()) == (b.dev(), b.ino())))
}

pub(crate) fn dropped_package(dir: &Path, path: &Path) -> Result<PathBuf> {
    let parent = path.parent().context("Choose a song package.")?;
    let file = path.file_name().context("Choose a song package.")?;
    // Walk from the outside so a link or extra level below Groups cannot
    // turn an invalid shortcut into an ordinary external package drop.
    let mut root = PathBuf::new();
    for component in parent {
        if component == "Groups" && same_root(dir, &root) {
            return shortcut(dir, &dir.join(path.strip_prefix(&root)?))
                .context("Choose a shortcut to an original library song.");
        }
        root.push(component);
    }
    Ok(if same_root(dir, parent) { dir.join(file) } else { path.to_owned() })
}

/// A file-manager shortcut is a *reference*, never a directory to traverse.
/// Check every component below the configured root without following links.
fn shortcut(dir: &Path, path: &Path) -> Option<PathBuf> {
    let folder = path.parent()?;
    let root = dir.join("Groups");
    if folder.parent()? != root || path.extension()? != SONG_EXT {
        return None;
    }
    let group = folder.file_name()?.to_str()?;
    if checked_name(group).ok()? != group
        || !root.symlink_metadata().ok()?.is_dir()
        || !folder.symlink_metadata().ok()?.is_dir()
    {
        return None;
    }
    let original = Session::song_path(dir, path.file_stem()?.to_str()?).ok()?;
    if original.file_name() != path.file_name()
        || fs::read_link(path).ok()?.as_os_str() != Path::new("../..").join(path.file_name()?).as_os_str()
        || !original.symlink_metadata().ok()?.is_dir()
        || !original.join(session::SESSION_FILE).symlink_metadata().ok()?.is_file()
    {
        return None;
    }
    Some(original)
}

/// Before the first edit, show the existing folders of shortcuts. The first
/// save snapshots them all, including untouched groups. From then on the index
/// is authoritative so removing a membership or a group survives a refresh.
fn from_shortcuts(dir: &Path) -> Result<Groups> {
    let root = dir.join("Groups");
    let mut groups = Groups::new();
    match root.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Ok(groups),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(groups),
        Err(e) => return Err(e.into()),
    }
    for entry in fs::read_dir(root)? {
        let folder = entry?;
        if !folder.file_type()?.is_dir() {
            continue;
        }
        let Ok(group) = folder.file_name().into_string() else { continue };
        if checked_name(&group).ok() != Some(&group) {
            continue;
        }
        for item in fs::read_dir(folder.path())? {
            let item = item?;
            if !item.file_type()?.is_symlink() {
                continue;
            }
            if let Some(original) = shortcut(dir, &item.path()) {
                let Some(name) = original.file_stem().and_then(|s| s.to_str()) else { continue };
                groups.entry(group.clone()).or_default().insert(name.to_owned());
            }
        }
    }
    Ok(groups)
}

fn load(dir: &Path) -> Result<Groups> {
    let file =
        match fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(dir.join(INDEX))
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return from_shortcuts(dir),
            Err(e) => return Err(e.into()),
        };
    ensure!(file.metadata()?.is_file(), "{INDEX} must be a regular file.");
    let index: Index = serde_json::from_reader(std::io::BufReader::new(file))?;
    ensure!(index.version == 1, "Unsupported song group version {}.", index.version);
    for (group, songs) in &index.groups {
        ensure!(checked_name(group)? == group, "Invalid group name in {INDEX}.");
        for name in songs {
            Session::song_path(dir, name)?;
            ensure!(name.trim() == name, "Invalid song name in {INDEX}.");
        }
    }
    Ok(index.groups)
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub names: Vec<String>,
    pub groups: Groups,
    pub warning: Option<String>,
}

impl Catalog {
    // Hide unavailable titles in counts and editors. The on-disk index
    // retains them if their original packages return to the library.
    fn new(names: Vec<String>, mut groups: Groups) -> Self {
        for songs in groups.values_mut() {
            songs.retain(|name| names.binary_search(name).is_ok());
        }
        Self { names, groups, warning: None }
    }

    /// A broken index must not hide songs or get overwritten by an edit.
    pub fn read(dir: &Path) -> Self {
        let names = session::list_songs(dir);
        match load(dir) {
            Ok(groups) => Self::new(names, groups),
            Err(e) => Self { names, warning: Some(format!("Cannot read song groups · {e:#}")), ..Self::default() },
        }
    }

    pub fn visible<'a>(&'a self, group: Option<&str>, query: &str) -> impl Iterator<Item = &'a String> {
        let query = query.trim().to_lowercase();
        let all = group.is_none();
        let members = group.and_then(|g| self.groups.get(g));
        self.names.iter().filter(move |name| {
            (all || members.is_some_and(|s| s.contains(*name)))
                && (query.is_empty() || name.to_lowercase().contains(&query))
        })
    }

    pub fn listing(&self, dir: &Path, group: Option<&str>, filter: Option<&str>) -> Value {
        let mut info = json!({
            "dir":dir, "groups":self.groups.keys().collect::<Vec<_>>(),
            "group":group, "songs":self.visible(group, filter.unwrap_or_default()).collect::<Vec<_>>(),
        });
        if let Some(warning) = &self.warning {
            info["warning"] = json!(warning);
        }
        info
    }
}

impl Edit {
    /// Re-read under a nonblocking lock shared by headless and attached
    /// editors. No lock or metadata write is needed for browsing.
    pub fn save(&self, dir: &Path) -> Result<Catalog> {
        let folder = fs::File::open(dir).context("Cannot open the song library")?;
        folder.try_lock().context("Cannot lock the song library. Try again.")?;
        let mut index = Index { version: 1, groups: load(dir).context("Cannot read song groups")? };
        let names = session::list_songs(dir);
        let check_songs = |songs: &BTreeSet<String>| -> Result<()> {
            for name in songs {
                ensure!(names.binary_search(name).is_ok(), "Unknown library song '{name}'.");
            }
            Ok(())
        };
        let existing = |name: &str| anyhow::anyhow!("Unknown song group '{name}'. Refresh the library.");
        let new_name = |name: &str, old: Option<&str>| -> Result<String> {
            let name = checked_name(name)?;
            let folded = name.to_lowercase();
            ensure!(
                !index.groups.keys().any(|g| Some(g.as_str()) != old && g.to_lowercase() == folded),
                "A group named “{name}” already exists."
            );
            Ok(name.to_owned())
        };
        match self {
            Self::Create { name, songs } => {
                let name = new_name(name, None)?;
                check_songs(songs)?;
                index.groups.insert(name, songs.clone());
            }
            Self::Update { name, rename_to, add, remove } => {
                ensure!(add.is_disjoint(remove), "Cannot add and remove the same song.");
                let next = match rename_to {
                    Some(next) => new_name(next, Some(name))?,
                    None => name.clone(),
                };
                check_songs(add)?;
                let mut songs = index.groups.remove(name).ok_or_else(|| existing(name))?;
                for song in remove {
                    ensure!(songs.remove(song), "'{song}' is not in this group.");
                }
                songs.extend(add.iter().cloned());
                index.groups.insert(next, songs);
            }
            Self::Remove { name } => {
                index.groups.remove(name).ok_or_else(|| existing(name))?;
            }
        }
        session::write_atomic(&dir.join(INDEX), &serde_json::to_vec_pretty(&index)?)
            .context("Cannot save song groups")?;
        let _ = folder.sync_all();
        Ok(Catalog::new(names, index.groups))
    }

    pub fn target(&self) -> Option<&str> {
        match self {
            Self::Create { name, .. } => Some(name.trim()),
            Self::Update { name, rename_to, .. } => Some(rename_to.as_deref().unwrap_or(name).trim()),
            Self::Remove { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests;
