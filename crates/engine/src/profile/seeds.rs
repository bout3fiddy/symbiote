use super::{Path, Result, Runtime, argv, ensure};
use crate::bounded;

const MANIFEST_BYTES_MAX: usize = 1024 * 1024;

impl Runtime {
    pub const DEFAULT_SIMULATOR: Self = Self::Bun;

    pub fn seed_command(self, root: &Path, command: Option<&[String]>) -> Result<Vec<String>> {
        if let Some(args) = command {
            ensure!(super::valid_arglist(args), "invalid simulator command");
            return Ok(args.to_vec());
        }
        if self == Self::Bun {
            let bytes = bounded(&root.join("package.json"), MANIFEST_BYTES_MAX)?;
            assert!(bytes.len() <= MANIFEST_BYTES_MAX);
            let package: serde_json::Value = serde_json::from_slice(&bytes)?;
            ensure!(
                package["scripts"]["simulate"].is_string(),
                "missing simulation"
            );
        }
        let args = argv("bun run simulate {start} {count}");
        assert_eq!(args[0], Self::DEFAULT_SIMULATOR.name());
        assert_eq!(&args[3..], ["{start}", "{count}"]);
        Ok(args)
    }
}
