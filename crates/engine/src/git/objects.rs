use super::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

const ENTRIES: usize = 64;
const ENTRY_BYTES: usize = 32 * 1024;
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
}

impl Objects {
    pub(super) fn new(format: &str) -> Self {
        let width = match format {
            "sha1" => 40,
            "sha256" => 64,
            _ => 0,
        };
        let repo = NEXT.fetch_add(1, Ordering::Relaxed);
        assert!(repo > 0);
        Self { repo, width }
    }

    fn fixed(&self, args: &[&str]) -> bool {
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
        if !self.fixed(args) || args.iter().any(|arg| arg.contains('\0')) {
            return load();
        }
        let key = args.join("\0");
        let hit = ANSWERS.with_borrow(|answers| {
            let same = |a: &&Answer| a.repo == self.repo && *a.key == key;
            answers.iter().rev().find(same).map(|a| a.bytes.to_vec())
        });
        if let Some(bytes) = hit {
            ensure!(bytes.len() <= limit, "git output exceeded {limit} bytes");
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
