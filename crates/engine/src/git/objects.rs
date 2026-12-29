use super::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::os::unix::fs::MetadataExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const ENTRIES: usize = 64;
const ENTRY_BYTES: usize = 32 * 1024;
const _: () = {
    assert!(ENTRIES > 0);
    assert!(ENTRY_BYTES > 64);
    assert!(ENTRIES * ENTRY_BYTES <= 2 * 1024 * 1024);
};
static NEXT: AtomicU64 = AtomicU64::new(1);

struct Answer {
    repo: u64,
    key: Box<str>,
    bytes: Box<[u8]>,
}

thread_local! {
    static ANSWERS: RefCell<VecDeque<Answer>> = const { RefCell::new(VecDeque::new()) };
}

#[derive(Clone)]
pub(super) struct Objects {
    repo: u64,
    width: usize,
    path: PathBuf,
    directory: Option<Arc<std::fs::File>>,
}

impl Objects {
    pub(super) fn new(format: &str, root: &Path) -> Self {
        let width = match format {
            "sha1" => 40,
            "sha256" => 64,
            _ => 0,
        };
        let repo = NEXT.fetch_add(1, Ordering::Relaxed);
        assert!(repo > 0);
        assert!(root.is_absolute());
        let path = root.join(".git/objects");
        let flags = rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC;
        let directory = rustix::fs::open(&path, flags, rustix::fs::Mode::empty())
            .ok()
            .map(|fd| Arc::new(std::fs::File::from(fd)));
        Self {
            repo,
            width,
            path,
            directory,
        }
    }

    fn fixed(&self, args: &[&str]) -> bool {
        assert!(!args.is_empty());
        assert!(matches!(self.width, 0 | 40 | 64));
        let id = match args {
            ["ls-tree", "-rlz", id] => *id,
            ["--literal-pathspecs", "ls-tree", "-z", id, "--", _] => *id,
            ["cat-file", "blob", blob] => blob.split_once(':').map_or(*blob, |(id, _)| id),
            ["rev-parse", "--verify", tree] => tree.strip_suffix("^{tree}").unwrap_or_default(),
            _ => return false,
        };
        self.width > 0 && id.len() == self.width && id.bytes().all(|b| b.is_ascii_hexdigit())
    }

    pub(super) fn read(
        &self,
        args: &[&str],
        limit: usize,
        load: impl FnOnce() -> Result<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        if !self.fixed(args)
            || args
                .iter()
                .any(|arg| arg.len() > ENTRY_BYTES || arg.contains('\0'))
        {
            return load();
        }
        assert!((3..=6).contains(&args.len()));
        let length = args.iter().map(|arg| arg.len()).sum::<usize>() + args.len() - 1;
        if length > ENTRY_BYTES {
            return load();
        }
        let held = self
            .directory
            .as_ref()
            .and_then(|file| file.metadata().ok());
        let Some((held, now)) = held.zip(self.path.metadata().ok()) else {
            return load();
        };
        if (held.dev(), held.ino()) != (now.dev(), now.ino()) {
            return load();
        }
        assert!(held.is_dir());
        assert!(length >= self.width);
        let key = args.join("\0");
        assert_eq!(key.len(), length);
        let hit = ANSWERS.with_borrow(|answers| -> Result<_> {
            let same = |a: &&Answer| a.repo == self.repo && *a.key == key;
            let Some(answer) = answers.iter().rev().find(same) else {
                return Ok(None);
            };
            assert_eq!(answer.repo, self.repo);
            assert!(answer.key.len() + answer.bytes.len() <= ENTRY_BYTES);
            ensure!(
                answer.bytes.len() <= limit,
                "git output exceeded {limit} bytes"
            );
            Ok(Some(answer.bytes.to_vec()))
        })?;
        if let Some(bytes) = hit {
            return Ok(bytes);
        }
        let bytes = load()?;
        assert!(bytes.len() <= limit);
        let incomplete = args[0] == "ls-tree" && bytes.windows(5).any(|w| w == b" BAD\t");
        if !incomplete && key.len() + bytes.len() <= ENTRY_BYTES {
            let answer = Answer {
                repo: self.repo,
                key: key.into_boxed_str(),
                bytes: bytes.clone().into_boxed_slice(),
            };
            ANSWERS.with_borrow_mut(|answers| {
                if answers.len() == ENTRIES {
                    answers.pop_front();
                }
                answers.push_back(answer);
                assert!(answers.len() <= ENTRIES);
            });
        }
        Ok(bytes)
    }
}
