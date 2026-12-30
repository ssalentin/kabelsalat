#!/usr/bin/env python3
"""Regenerate the compatibility corpus with each release's actual writer.

Run from the repository root with the desired release tags available. Historical
sources and build output stay under target. The injected entry point exercises
the tagged graph, MIDI binding, mixer, setlist and package serializer without
starting a desktop, scanning plugins or reading the player's library.
"""
from pathlib import Path
import os
import re
import subprocess
import sys
import tempfile

ROOT = Path.cwd()
WORK = ROOT / "target/compat"
OUT = ROOT / "tests/sessions"
TAGS = tuple("v" + v for v in re.findall(
    r"^## \[(0\.\d+\.\d+)\]", (ROOT / "CHANGELOG.md").read_text(), re.M
))
WRITER = """
pub(crate) fn write_compat_fixture(package: &std::path::Path) -> anyhow::Result<()> {
    let mut session = crate::session::Session::new("Soundcheck", crate::control::Graph::demo_patch());
    session.set_param(2, crate::engine::P_MIX, 0.375);
    let route = SavedRule {
        source: SourceId::Hardware(2),
        dest: 2,
        edit: RuleEdit {
            channel: Some(5), transpose: 0, key_lo: 0, key_hi: 127,
            vel_lo: 1, vel_hi: 127, enabled: true, cc_only: true,
            cc_map: vec![crate::matrix::CcMapping {
                cc: 74, param: crate::engine::P_MIX, target: Default::default(), SCALE
            }],
        },
    };
    session.set_matrix(Some(serde_json::to_value([route])?));
    LATER
    session.save(package)
}
"""
LATER = """
    use crate::setlist::{Part, PartRig, Song};
    session.rig_names.push("Stage left".into());
    session.set_strip(crate::session::StripSaved { node: 1, pan: -0.25, ..Default::default() });
    session.setlist.songs.push(Song::new("First song", vec![
        Part::new("Opening", vec![PartRig::new(0)]),
        Part::new("Ending", vec![PartRig::new(0)]),
    ]));
"""
MAIN = "fn main() -> anyhow::Result<()> {"
DISPATCH = """
    if let Some(path) = std::env::var_os("KS_COMPAT_WRITE") {
        return ui::write_compat_fixture(std::path::Path::new(&path));
    }
"""


def generate(tag):
    if tag not in TAGS:
        raise ValueError(tag)
    dest = OUT / (tag + ".ksalat")
    if dest.exists():
        raise FileExistsError(f"Move {dest} aside to regenerate it")
    with tempfile.TemporaryDirectory(dir=WORK, prefix=tag + "-") as tmp:
        src = Path(tmp)
        print(f"Saving with {tag}", flush=True)
        archive = src / "source.tar"
        subprocess.run(["git", "archive", "-o", archive, tag], check=True)
        subprocess.run(["tar", "-xf", archive, "-C", src], check=True)
        main = src / "src/main.rs"
        assert MAIN in main.read_text()
        main.write_text(main.read_text().replace(MAIN, MAIN + DISPATCH, 1))
        first = tag == "v0.1.0"
        later = "" if first else LATER
        # The old UI always stored the master target, even when off. Constructing
        # Session directly leaves it absent and misses the real player format.
        if "pub master_target:" in (src / "src/session.rs").read_text():
            later += "    session.master_target = Some(crate::meter::MasterTarget::OFF);\n"
        with (src / "src/ui.rs").open("a") as ui:
            ui.write(WRITER.replace("SCALE", "" if first else "scale: Default::default(),")
                     .replace("LATER", later))
        env = dict(os.environ, CARGO_TARGET_DIR=str(WORK / "build"),
                   CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_DEV_OPT_LEVEL="0",
                   CARGO_PROFILE_DEV_INCREMENTAL="false")
        subprocess.run(["cargo", "build", "--locked", "--bin", "kabelsalat"],
                       cwd=src, env=env, check=True)
        output = src / dest.name
        subprocess.run([WORK / "build/debug/kabelsalat"], cwd=src,
                       env=dict(env, KS_COMPAT_WRITE=str(output)), check=True)
        output.rename(dest)


if __name__ == "__main__":
    if sys.argv[1:] == ["--check"]:
        missing = [tag for tag in TAGS if not (OUT / f"{tag}.ksalat/session.json").is_file()]
        if not TAGS or missing:
            raise SystemExit(f"Missing compatibility fixtures for {missing or 'all 0.x releases'}")
        print(f"Session corpus includes all {len(TAGS)} published 0.x releases")
        sys.exit(0)
    WORK.mkdir(parents=True, exist_ok=True)
    OUT.mkdir(parents=True, exist_ok=True)
    for release in sys.argv[1:] or TAGS:
        generate(release)
