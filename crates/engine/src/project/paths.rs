use super::{BTreeSet, Config, FILES_MAX, File, Guidance, Path, RUNNER, Runtime, SOURCE_BYTES_MAX};
use std::path::Component;

const IMPORT_LINES_MAX: usize = 240;
const IMPORT_BYTES_MAX: usize = 200;
const SECRET_ENDINGS: [&str; 15] = [
    ".pem",
    ".key",
    ".p12",
    ".pfx",
    ".ppk",
    ".jks",
    ".keystore",
    ".kdbx",
    ".tfstate",
    ".tfstate.backup",
    ".tfvars",
    ".tfvars.json",
    ".env",
    ".p8",
    ".ovpn",
];
const DATA_ENDINGS: [&str; 10] = [
    "json",
    "yaml",
    "yml",
    "toml",
    "ini",
    "txt",
    "xml",
    "conf",
    "cfg",
    "properties",
];

const SOURCE_ENDINGS: [&str; 26] = [
    "bash", "c", "cc", "cpp", "cs", "css", "dart", "ex", "h", "hpp", "html", "java", "kt", "lua",
    "m", "php", "ps1", "rb", "scala", "scss", "sh", "sql", "svelte", "swift", "tmpl", "vue",
];
const GENERATED: [&str; 6] = [".g.", ".gen.", ".pb.", "_generated", "_pb.", "_pb2"];
const TEST_ENDINGS: [&str; 6] = [".setup", "_spec", "_test", "Spec", "Test", "Tests"];

pub(super) fn is_program(path: &str, config: &Config) -> bool {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let (stem, ending) = name.rsplit_once('.').unwrap_or((name, ""));
    let mut folders = folder.split('/');
    let is_test = stem.starts_with("test_") || TEST_ENDINGS.iter().any(|end| stem.ends_with(end));
    let is_known = |runtime: Runtime| config.accepts(runtime, path);
    assert!(!name.is_empty());
    assert!(!ending.contains('.'));
    (SOURCE_ENDINGS.contains(&ending) || Runtime::ALL.into_iter().any(is_known))
        && !is_test
        && !folders.any(|part| matches!(part, "spec" | "testdata"))
        && !GENERATED.iter().any(|part| name.contains(part))
}

pub(super) fn context_paths(
    files: &[File],
    guidance: &Guidance,
    config: &Config,
    (runtime, access): (Runtime, &impl Fn(&str) -> &'static str),
) -> Vec<String> {
    let is_doc_or_manifest = |p: &str| {
        matches!(
            p,
            "AGENTS.md"
                | "TIGER_STYLE.md"
                | "README.md"
                | "CLAUDE.md"
                | "package.json"
                | "Cargo.toml"
                | "go.mod"
                | "pyproject.toml"
        )
    };
    let supported = |path: &str| {
        config.accepts(runtime, path)
            || config.is_test(runtime, path)
            || path.ends_with(".tla")
            || path.ends_with(".cfg")
    };
    let paths: Vec<_> = files
        .iter()
        .filter(|f| {
            let path = &f.path;
            f.bytes <= SOURCE_BYTES_MAX
                && !path.split('/').any(|p| p.starts_with('.'))
                && (access(path) == "eligible"
                    || guidance.is_hardening(path)
                    || guidance.referenced(path)
                    || is_doc_or_manifest(path) && guidance.permits(path)
                    || guidance.selected(path) && supported(path))
        })
        .map(|f| f.path.clone())
        .collect();
    assert!(paths.len() <= files.len());
    assert!(paths.len() <= FILES_MAX);
    paths
}

fn normalize_rel(base_dir: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<_> = base_dir.split('/').filter(|s| !s.is_empty()).collect();
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn match_local_target(stem: &str, candidates: &BTreeSet<&str>) -> Option<String> {
    if candidates.contains(stem) {
        return Some(stem.to_owned());
    }
    let bare = stem
        .strip_suffix(".js")
        .or_else(|| stem.strip_suffix(".mjs"))
        .or_else(|| stem.strip_suffix(".cjs"))
        .unwrap_or(stem);
    for suffix in [
        ".ts",
        ".tsx",
        ".js",
        ".jsx",
        ".mts",
        ".mjs",
        "/index.ts",
        "/index.tsx",
        "/index.js",
        ".py",
        "/__init__.py",
        ".rs",
        "/mod.rs",
        ".zig",
    ] {
        let probe = format!("{bare}{suffix}");
        if candidates.contains(probe.as_str()) {
            return Some(probe);
        }
    }
    None
}

pub(super) fn local_imports(
    target: &str,
    text: &str,
    candidates: &BTreeSet<&str>,
    most: usize,
) -> Vec<String> {
    let base_dir = target.rsplit_once('/').map_or("", |(d, _)| d);
    let mut out = Vec::new();
    let mut push_rel = |rel: &str| {
        if out.len() >= most {
            return;
        }
        if let Some(norm) = normalize_rel(base_dir, rel)
            && let Some(matched) = match_local_target(&norm, candidates)
            && matched != target
            && !out.contains(&matched)
        {
            out.push(matched);
        }
    };
    for line in text.lines().take(IMPORT_LINES_MAX) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        for quote in ['\'', '"'] {
            let mut rest = trimmed;
            while let Some(start) = rest.find(quote) {
                let after = &rest[start + 1..];
                let Some(end) = after.find(quote) else {
                    break;
                };
                let lit = &after[..end];
                if (lit.starts_with("./") || lit.starts_with("../"))
                    && lit.len() <= IMPORT_BYTES_MAX
                    && !lit.contains(char::is_whitespace)
                {
                    push_rel(lit);
                }
                rest = &after[end + 1..];
            }
        }
        if let Some(relative) = python_import(trimmed) {
            push_rel(&relative);
        }
        let mod_tail = trimmed
            .strip_prefix("pub mod ")
            .or_else(|| trimmed.strip_prefix("pub(crate) mod "))
            .or_else(|| trimmed.strip_prefix("mod "));
        if let Some(rest) = mod_tail
            && let Some(name) = rest.strip_suffix(';')
            && !name.is_empty()
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            push_rel(&format!("./{name}"));
        }
    }
    assert!(out.len() <= most);
    assert!(
        out.iter()
            .all(|p| p != target && candidates.contains(p.as_str()))
    );
    out
}

fn python_import(line: &str) -> Option<String> {
    let module = line.strip_prefix("from .")?.split_whitespace().next()?;
    if module.len() > IMPORT_BYTES_MAX {
        return None;
    }
    let depth = module.bytes().take_while(|&b| b == b'.').count();
    let tail = &module[depth..];
    let relative = format!("{}{}", "../".repeat(depth), tail.replace('.', "/"));
    assert_eq!(relative.len(), module.len() + 2 * depth);
    assert!(relative.len() <= IMPORT_BYTES_MAX * 3);
    Some(relative)
}

pub(super) fn matches_source_stem(source_path: &str, stem: &str) -> bool {
    let Some((src_stem, _)) = source_path.rsplit_once('.') else {
        return false;
    };
    src_stem == stem
        || (!stem.contains('/') && src_stem.rsplit('/').next().is_some_and(|name| name == stem))
}

pub(super) fn safe_path(path: &str) -> bool {
    if path.is_empty()
        || path.eq_ignore_ascii_case(RUNNER)
        || path.chars().any(|c| c.is_control() || c == '\\')
    {
        return false;
    }
    Path::new(path).components().all(|part| {
        let Component::Normal(name) = part else {
            return false;
        };
        let name = name.to_string_lossy().to_lowercase();
        !matches!(name.as_str(), ".git" | "node_modules")
    })
}

pub(super) fn secret_paths(tree: &[u8]) -> Vec<String> {
    let lines = tree
        .split(|&b| b == 0)
        .filter_map(|s| std::str::from_utf8(s).ok());
    let paths = lines.filter_map(|line| Some(line.split_once('\t')?.1));
    let kept: Vec<_> = paths
        .filter(|p| secret_path(p))
        .map(str::to_owned)
        .collect();
    assert!(kept.len() <= tree.len());
    assert!(kept.iter().all(|path| !path.is_empty()));
    kept
}

fn secret_data(name: &str, is_file: bool) -> bool {
    let plain = name.trim_start_matches('.');
    let (stem, ending) = plain.rsplit_once('.').unwrap_or((plain, ""));
    let first = stem.split('.').next().unwrap_or(stem);
    assert!(stem.len() <= name.len());
    assert!(first.len() <= stem.len());
    let is_named = matches!(first, "secret" | "secrets" | "credential" | "credentials")
        || [
            "client_secret",
            "service-account",
            "service_account",
            "firebase-adminsdk",
        ]
        .iter()
        .any(|part| stem.contains(part));
    let is_bare = (is_file || plain.len() < name.len()) && ending.is_empty();
    is_named && (is_bare || DATA_ENDINGS.contains(&ending))
}

pub(super) fn secret_path(path: &str) -> bool {
    let file_name = Path::new(path).file_name();
    path.to_lowercase().ends_with(".docker/config.json")
        || Path::new(path).components().any(|part| {
            let Component::Normal(name) = part else {
                return false;
            };
            let is_file = file_name == Some(name);
            let name = name.to_string_lossy().to_lowercase();
            matches!(
                name.as_str(),
                ".ssh"
                    | ".aws"
                    | ".kube"
                    | ".gnupg"
                    | ".netrc"
                    | ".npmrc"
                    | ".pypirc"
                    | ".git-credentials"
                    | "id_rsa"
                    | "id_dsa"
                    | "id_ecdsa"
                    | "id_ed25519"
                    | ".dockercfg"
                    | ".pgpass"
                    | ".htpasswd"
                    | "kubeconfig"
            ) || name.starts_with(".env")
                || secret_data(&name, is_file)
                || SECRET_ENDINGS.iter().any(|end| name.ends_with(end))
        })
}
