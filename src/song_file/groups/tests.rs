use super::*;
use std::os::unix::fs::symlink;

struct Library(PathBuf);

impl Library {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("ksalat-song-groups-{}", session::unique_suffix()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn song(&self, name: &str) -> PathBuf {
        let pkg = Session::song_path(&self.0, name).unwrap();
        let mut s = Session::new(name, crate::control::Graph::default());
        s.setlist.songs.push(crate::setlist::Song::new(name, vec![crate::setlist::Part::new("Intro", vec![])]));
        s.save(&pkg).unwrap();
        pkg
    }

    fn link(&self, group: &str, song: &str) -> PathBuf {
        let path = self.0.join("Groups").join(group);
        fs::create_dir_all(&path).unwrap();
        let file = format!("{song}.ksalat-song");
        symlink(Path::new("../..").join(&file), path.join(&file)).unwrap();
        path.join(file)
    }

    fn edit(&self, edit: Value) -> Result<Catalog> {
        serde_json::from_value::<Edit>(edit)?.save(&self.0)
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn shortcuts_import_once_and_only_reference_real_top_level_packages() {
    let lib = Library::new();
    let outside = Library::new();
    let names = ["A", "B", "C", "D", "E", "F", "G", "H"];
    for (i, title) in names.iter().enumerate() {
        lib.song(title);
        lib.link(["Brass", "Piano", "Duo"][i / 3], title);
    }
    let folder = lib.0.join("Groups/Brass");
    let file = outside.song("Other");
    symlink(&file, folder.join("Other.ksalat-song")).unwrap();
    symlink(&file, lib.0.join("External.ksalat-song")).unwrap();
    lib.link("Brass", "External");
    lib.link("Brass", "Missing");
    symlink("../../A.ksalat-song", folder.join("D.ksalat-song")).unwrap();
    symlink("../../Groups/Brass", folder.join("Loop.ksalat-song")).unwrap();
    symlink("../Piano", folder.join("Nested")).unwrap();
    symlink(&folder, lib.0.join("Groups/Alias")).unwrap();
    symlink(&outside.0, folder.join("Outside")).unwrap();
    symlink("A.ksalat-song", lib.0.join("Duplicate.ksalat-song")).unwrap();
    fs::create_dir(folder.join("Not a shortcut.ksalat-song")).unwrap();
    fs::write(lib.0.join("Not a directory.ksalat-song"), []).unwrap();

    let read = || Catalog::read(&lib.0);
    let catalog = read();
    assert_eq!(catalog.names, names);
    assert_eq!(
        serde_json::to_value(&catalog.groups).unwrap(),
        json!({
            "Brass":["A","B","C"],"Duo":["G","H"],"Piano":["D","E","F"]
        })
    );
    assert!(!lib.0.join(INDEX).exists(), "browsing is read-only");
    lib.edit(json!({"op":"update","name":"Brass","rename_to":"Horns","remove":["B"],"add":["D"]})).unwrap();
    lib.edit(json!({"op":"remove","name":"Duo"})).unwrap();
    assert_eq!(
        serde_json::to_value(read().groups).unwrap(),
        json!({
            "Horns":["A","C","D"],"Piano":["D","E","F"]
        })
    );
    assert!(folder.join("B.ksalat-song").is_symlink());
    assert!(lib.0.join("Groups/Duo/H.ksalat-song").is_symlink());
    assert_eq!(read().names, names);

    let other = Library::new();
    other.song("A");
    symlink(lib.0.join("Groups"), other.0.join("Groups")).unwrap();
    assert!(Catalog::read(&other.0).groups.is_empty());
    assert!(dropped_package(&other.0, &other.0.join("Groups/Brass/A.ksalat-song")).is_err());
    assert!(dropped_package(&lib.0, &lib.0.join("Groups/Alias/A.ksalat-song")).is_err());
    assert!(dropped_package(&lib.0, &folder.join("Other.ksalat-song")).is_err());
    let root_alias = other.0.join("Library");
    symlink(&lib.0, &root_alias).unwrap();
    let deep_drop = root_alias.join("Groups/Brass/Outside/Other.ksalat-song");
    assert!(dropped_package(&lib.0, &deep_drop).is_err());
    assert_eq!(dropped_package(&lib.0, &file).unwrap(), file, "direct external song drops still work");
    assert_eq!(
        dropped_package(&lib.0, &root_alias.join("Groups/Duo/H.ksalat-song")).unwrap(),
        lib.0.join("H.ksalat-song"),
        "removing a group preserves read-only drops"
    );
}

#[test]
fn linked_packages_and_manifests_are_never_used_as_originals() {
    let lib = Library::new();
    let outside = Library::new();
    let real = lib.song("Top");
    let link = lib.link("Set", "Top");
    let manifest = real.join(session::SESSION_FILE);
    let before = fs::read(&manifest).unwrap();
    let mut song = Session::load_song_file(&real).unwrap();
    song.setlist.songs[0].name = "Changed".into();
    assert!(song.save(&link).is_err());
    assert!(link.is_symlink());
    assert_eq!(fs::read(&manifest).unwrap(), before);
    let external = outside.song("Other").join(session::SESSION_FILE);
    fs::remove_file(&manifest).unwrap();
    symlink(&external, &manifest).unwrap();
    assert!(Catalog::read(&lib.0).groups.is_empty());
    assert!(dropped_package(&lib.0, &link).is_err());
    assert!(Session::load_song_file(&real).is_err());
    assert!(song.save(&real).is_err());
    assert_eq!(Session::load_song(&outside.0, "Other").unwrap().setlist.songs[0].name, "Other");
}

#[test]
fn invalid_edits_do_not_overwrite_groups_or_packages_and_missing_songs_can_return() {
    let lib = Library::new();
    let package = lib.song("Aurora");
    let first = json!({"op":"create", "name":"  Openers  ", "songs":["Aurora","Aurora"]});
    lib.edit(first).unwrap();
    lib.edit(json!({"op":"create","name":"Second"})).unwrap();
    let path = lib.0.join(INDEX);
    let data = fs::read(&path).unwrap();
    for invalid in [
        json!({"op":"create","name":"OPENERS"}),
        json!({"op":"create","name":"all songs"}),
        json!({"op":"create","name":"  "}),
        json!({"op":"create","name":"../escape"}),
        json!({"op":"create","name":"a\nb"}),
        json!({"op":"create","name":"X".repeat(MAX_NAME + 1)}),
        json!({"op":"create","name":"Bad","songs":["../Aurora"]}),
        json!({"op":"update","name":"Openers","rename_to":"Second"}),
        json!({"op":"update","name":"Openers","rename_to":"Lost","add":["Missing"]}),
        json!({"op":"update","name":"Openers","add":["Aurora"],"remove":["Aurora"]}),
        json!({"op":"remove","name":"Missing"}),
        json!({"op":"remove","name":"Openers","songs":["Aurora"]}),
    ] {
        assert!(lib.edit(invalid.clone()).is_err(), "{invalid}");
        assert_eq!(fs::read(&path).unwrap(), data);
    }
    let moved = lib.0.join("away");
    fs::rename(&package, &moved).unwrap();
    let catalog = Catalog::read(&lib.0);
    assert!(catalog.visible(Some("Openers"), "").next().is_none());
    lib.edit(json!({"op":"update","name":"Openers","rename_to":"Première"})).unwrap();
    fs::rename(&moved, &package).unwrap();
    assert_eq!(Catalog::read(&lib.0).visible(Some("Première"), "  ORA ").count(), 1);
    assert!(Session::load_song_file(&package).is_ok());
}

#[test]
fn unreadable_or_linked_index_keeps_all_songs_browsable_and_cannot_be_clobbered() {
    let lib = Library::new();
    let other = Library::new();
    lib.song("Clear");
    let index = lib.0.join(INDEX);
    let create = || lib.edit(json!({"op":"create","name":"New"}));
    for broken in ["{", r#"{"version":2,"groups":{}}"#, r#"{"version":1,"groups":{"A":["../unsafe"]}}"#] {
        fs::write(&index, broken).unwrap();
        let catalog = Catalog::read(&lib.0);
        assert!(catalog.warning.is_some());
        assert_eq!(catalog.names, ["Clear"]);
        assert!(create().is_err());
        assert_eq!(fs::read_to_string(&index).unwrap(), broken);
    }
    fs::remove_file(&index).unwrap();
    let target = other.0.join("index");
    fs::write(&target, r#"{"version":1,"groups":{"External":["Clear"]}}"#).unwrap();
    symlink(&target, &index).unwrap();
    assert!(Catalog::read(&lib.0).groups.is_empty());
    assert!(create().is_err());
    assert!(index.is_symlink());
    fs::remove_file(index).unwrap();
    let busy = fs::File::open(&lib.0).unwrap();
    busy.try_lock().unwrap();
    assert!(create().is_err());
    drop(busy);
    assert!(create().is_ok());
}
