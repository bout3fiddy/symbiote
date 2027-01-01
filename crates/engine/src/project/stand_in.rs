use super::File;
use anyhow::{Context, Result};
use std::fs;
use std::path::Path;

const VIDEO_BYTES_MAX: usize = 256 * 1024;
const VIDEOS: [&str; 4] = [".mp4", ".mov", ".webm", ".mkv"];

#[derive(Clone, Debug, Default)]
pub(super) struct StandIns(Vec<String>);

impl StandIns {
    pub(super) fn split(files: Vec<File>) -> (Vec<File>, Self) {
        let count = files.len();
        let (large, kept): (Vec<_>, Vec<_>) = files.into_iter().partition(is_large_video);
        let paths: Vec<_> = large.into_iter().map(|file| file.path).collect();
        assert_eq!(kept.len() + paths.len(), count);
        assert!(!kept.iter().any(is_large_video));
        (kept, Self(paths))
    }

    pub(super) fn paths(&self) -> &[String] {
        assert!(self.0.iter().all(|path| !path.is_empty()));
        &self.0
    }

    pub(super) fn write(&self, root: &Path) -> Result<()> {
        assert!(root.is_dir());
        for path in &self.0 {
            let file = root.join(path);
            assert!(file.starts_with(root));
            fs::create_dir_all(file.parent().context("missing parent")?)?;
            fs::File::create_new(&file).context("stand-in path collision")?;
        }
        Ok(())
    }
}

fn is_large_video(file: &File) -> bool {
    assert!(!file.path.is_empty());
    assert!(!file.oid.is_empty());
    file.bytes > VIDEO_BYTES_MAX && VIDEOS.iter().any(|end| file.path.ends_with(end))
}
