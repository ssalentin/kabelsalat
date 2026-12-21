//! Collect external audio explicitly and preserve package media on *every*
//! subsequent save. Only references are cloned into the undo history.
use super::{sync_dir, unique_suffix};
use crate::setlist::{Setlist, Song};
use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

impl Song {
    pub fn is_embedded(&self) -> bool {
        self.backing
            .as_deref()
            .is_some_and(|path| !Path::new(path).is_absolute())
    }

    /// Resolves only against the originating package. Never consult cwd or
    /// the current library (the user may have changed it since opening).
    pub fn backing_file(&self) -> Result<Option<PathBuf>> {
        let Some(reference) = self.backing.as_deref() else {
            return Ok(None);
        };
        if Path::new(reference).is_absolute() {
            return Ok(Some(reference.into()));
        }
        let base = self
            .backing_package
            .as_deref()
            .context("missing backing package")?;
        let name = reference
            .strip_prefix("audio/")
            .context("backing must be in the package audio folder")?;
        ensure!(
            Path::new(name).file_name().and_then(|n| n.to_str()) == Some(name)
                && !name.contains(['\\', '\0']),
            "invalid backing path outside the package: {reference}"
        );
        let dir = base.join("audio");
        let file = dir.join(name);
        for path in [&dir, &file] {
            match fs::symlink_metadata(path) {
                Ok(meta) => ensure!(
                    !meta.is_symlink(),
                    "refusing a symlink in backing path {}",
                    path.display()
                ),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break, // keep missing media relinkable
                Err(e) => return Err(e.into()),
            }
        }
        Ok(Some(file))
    }
}

pub(super) fn bind(setlist: &mut Setlist, package: &Path) -> Result<()> {
    for song in &mut setlist.songs {
        if song.is_embedded() {
            song.backing_package = Some(std::path::absolute(package)?);
            song.backing_file()?;
        }
    }
    Ok(())
}

/// Stream the copy and fingerprint together. No full-size extra buffer,
/// and no link back to a mutable source file outside the new package.
fn copy_unique(
    source: &Path,
    audio: &Path,
    known: &mut HashMap<[u8; 32], String>,
) -> Result<String> {
    let mut input = File::open(source)?;
    let meta = input.metadata()?;
    ensure!(
        meta.is_file() && meta.len() > 0,
        "not a non-empty audio file"
    );
    let tmp = audio.join(format!(".copy-{}", unique_suffix()));
    let mut output = File::create_new(&tmp)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; 128 * 1024];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        output.write_all(&buf[..n])?;
        hash.update(&buf[..n]);
    }
    ensure!(
        output.metadata()?.len() == meta.len(),
        "source changed during copy"
    );
    let key = hash.finalize().into();
    if let Some(existing) = known.get(&key) {
        fs::remove_file(tmp)?;
        return Ok(existing.clone());
    }
    output.sync_all()?;
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .context("invalid backing name")?
        .replace('\\', "_");
    let ext = source
        .extension()
        .and_then(|s| s.to_str())
        .context("missing backing extension")?;
    let mut name = format!("{stem}.{ext}");
    for n in 2.. {
        if !audio.join(&name).try_exists()? {
            break;
        }
        name = format!("{stem}-{n}.{ext}");
    }
    fs::rename(tmp, audio.join(&name))?;
    let relative = format!("audio/{name}");
    known.insert(key, relative.clone());
    Ok(relative)
}

pub(super) fn stage(
    list: &mut Setlist,
    staging: &Path,
    target: &Path,
    collect: bool,
) -> Result<()> {
    let target = std::path::absolute(target)?;
    let audio = staging.join("audio");
    let resolved_target = fs::canonicalize(&target).ok();
    let mut by_source = HashMap::<PathBuf, String>::new();
    let mut by_content = HashMap::new();
    for song in &mut list.songs {
        let Some(source) = song.backing_file()? else {
            continue;
        };
        if !collect && !song.is_embedded() {
            let inside = source.starts_with(&target)
                || resolved_target.as_ref().is_some_and(|root| {
                    fs::canonicalize(&source).is_ok_and(|path| path.starts_with(root))
                });
            ensure!(
                !inside,
                "Use Save with audio to preserve {} inside this session.",
                source.display()
            );
            song.backing_package = None;
            continue;
        }
        if by_source.is_empty() {
            fs::create_dir(&audio)?;
        }
        let reference = if let Some(reference) = by_source.get(&source) {
            reference.clone()
        } else {
            ensure!(
                source.is_file(),
                "Missing backing for '{}': {}. Relink it before saving.",
                song.name,
                source.display()
            );
            let reference = if collect {
                ensure!(
                    crate::player::is_backing_file(&source),
                    "Unsupported backing file: {}",
                    source.display()
                );
                copy_unique(&source, &audio, &mut by_content)
                    .with_context(|| format!("Cannot collect backing {}", source.display()))?
            } else {
                let relative = song.backing.clone().unwrap();
                let dest = staging.join(&relative);
                if dest.try_exists()? {
                    bail!("Conflicting backing file {relative}");
                }
                // In-place autosaves only need to move the inode through
                // the atomic swap. Save As must be an independent copy.
                if song.backing_package.as_deref() != Some(&target)
                    || fs::hard_link(&source, &dest).is_err()
                {
                    fs::copy(&source, &dest)?;
                    File::open(&dest)?.sync_all()?;
                }
                relative
            };
            by_source.insert(source, reference.clone());
            reference
        };
        song.backing = Some(reference);
        song.backing_package = Some(target.clone());
    }
    if !by_source.is_empty() {
        sync_dir(&audio);
    }
    Ok(())
}
