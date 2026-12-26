import hashlib
from pathlib import Path
import shutil
import sys


FIXTURE = Path("crates/simulation/src/fixture.rs")
PIN = "a8105e0ff802f4d103b93f2ce2ac8f315487b4c725f59af1a395cd8cd6f2a5e1"
KEEP = """
thread_local! {
    static SCENE: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
}

fn tempdir() -> std::io::Result<tempfile::TempDir> {
    let name = SCENE.get();
    if name.is_empty() {
        return tempfile::tempdir();
    }
    let folder = std::env::var_os("FIXTURE_ARCHIVE").expect("missing fixture archive");
    let group = Path::new(&folder).join(name.replace(' ', "-"));
    let mut dir = tempfile::tempdir_in(group)?;
    dir.disable_cleanup(true);
    Ok(dir)
}
"""

RUN = """
            let folder = std::env::var_os("FIXTURE_ARCHIVE").expect("missing fixture archive");
            let group = Path::new(&folder).join(name.replace(' ', "-"));
            std::fs::create_dir(&group)?;
            SCENE.set(name);
            scene().with_context(|| format!("{name} fixture"))?;
            SCENE.set("");
            std::fs::write(group.join("complete"), name.as_bytes())?;
"""


def copy_reference(source, destination):
    fixture = (source / FIXTURE).read_bytes()
    if hashlib.sha256(fixture).hexdigest() != PIN:
        raise ValueError("use the pinned Rust revision in blood/rust-revision")
    text = fixture.decode()
    original = '            scene().with_context(|| format!("{name} fixture"))?;'
    if text.count(original) != 1 or text.count("use tempfile::tempdir;") != 1:
        raise ValueError("expected the pinned fixture runner")
    destination.mkdir(mode=0o700)
    for name in ("Cargo.toml", "Cargo.lock", "README.md", ".symbiote.json"):
        shutil.copyfile(source / name, destination / name)
    for name in ("src", "crates", "tests", "vm", "tools"):
        shutil.copytree(source / name, destination / name, symlinks=True,
                        ignore=shutil.ignore_patterns("node_modules", "target"))
    text = text.replace("use tempfile::tempdir;", KEEP.strip())
    (destination / FIXTURE).write_text(text.replace(original, RUN.strip("\n")))


if __name__ == "__main__":
    if len(sys.argv) != 3 or sys.platform != "linux":
        raise SystemExit("use offline Linux: python3 capture.py PINNED_SOURCE NEW_COPY")
    copy_reference(Path(sys.argv[1]), Path(sys.argv[2]))
