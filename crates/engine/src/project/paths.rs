use super::{
    BTreeSet, Config, FILES_MAX, File, Guidance, IMPORTS_MAX, Path, RUNNER, Runtime,
    SOURCE_BYTES_MAX,
};
use std::path::Component;

const IMPORT_LINES_MAX: usize = 240;
const IMPORT_BYTES_MAX: usize = 200;

pub(super) fn context_paths(
    files: &[File],
    guidance: &Guidance,
    config: &Config,
    runtime: Runtime,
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
    let is_explicit_ref = |p: &str| {
        guidance.references.iter().any(|r| {
            let name = r.trim_end_matches('/');
            p == name
                || p.strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with('/'))
        })
    };
    let paths: Vec<_> = files
        .iter()
        .filter(|f| {
            f.bytes <= SOURCE_BYTES_MAX
                && !f.path.split('/').any(|p| p.starts_with('.'))
                && ((guidance.readable(&f.path)
                    && (config.accepts(runtime, &f.path)
                        || config.is_test(runtime, &f.path)
                        || guidance.is_hardening(&f.path)
                        || f.path.ends_with(".tla")
                        || f.path.ends_with(".cfg")))
                    || is_explicit_ref(&f.path)
                    || (guidance.permits(&f.path) && is_doc_or_manifest(&f.path)))
        })
        .map(|f| f.path.clone())
        .collect();
    assert!(paths.len() <= files.len());
    assert!(paths.len() <= FILES_MAX);
    paths
}

pub fn neighbor_candidates(path: &str) -> Vec<String> {
    let Some((stem, ext)) = path.rsplit_once('.') else {
        return vec![];
    };
    let (parent, name) = stem
        .rsplit_once('/')
        .map_or((String::new(), stem), |(p, n)| (format!("{p}/"), n));
    let mut out = vec![
        format!("{stem}.test.{ext}"),
        format!("{stem}.spec.{ext}"),
        format!("{stem}_test.{ext}"),
        format!("{parent}test_{name}.{ext}"),
        format!("tests/test_{name}.{ext}"),
        format!("tests/{name}.{ext}"),
    ];
    let alt = match ext {
        "tsx" => Some("ts"),
        "ts" => Some("tsx"),
        "jsx" => Some("js"),
        "js" => Some("jsx"),
        _ => None,
    };
    if let Some(other) = alt {
        out.push(format!("{stem}.test.{other}"));
        out.push(format!("{stem}.spec.{other}"));
    }
    assert_eq!(out.len(), if alt.is_some() { 8 } else { 6 });
    out
}

fn normalize_rel(base_dir: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = if base_dir.is_empty() {
        Vec::new()
    } else {
        base_dir.split('/').filter(|s| !s.is_empty()).collect()
    };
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

pub(super) fn local_imports(target: &str, text: &str, candidates: &BTreeSet<&str>) -> Vec<String> {
    let base_dir = target.rsplit_once('/').map_or("", |(d, _)| d);
    let mut out = Vec::new();
    let mut push_rel = |rel: &str| {
        if out.len() >= IMPORTS_MAX {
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
    assert!(out.len() <= IMPORTS_MAX);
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

pub fn probe_isolates_suite(runtime: Runtime, probe: &str) -> bool {
    !(runtime == Runtime::Bun && probe.contains("mock.module("))
}

pub(super) fn regression_name(
    runtime: Runtime,
    target: &str,
    probe: &str,
    package: Option<&str>,
) -> Option<String> {
    regression_path(
        runtime,
        target,
        &crate::journal::fingerprint(target, probe),
        package,
    )
}

pub(crate) fn regression_path(
    runtime: Runtime,
    target: &str,
    hash: &str,
    package: Option<&str>,
) -> Option<String> {
    if hash.len() < 12 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let short = &hash[..12];
    let (stem, ext) = target.rsplit_once('.').unwrap_or((target, ""));
    let (parent, name) = stem
        .rsplit_once('/')
        .map_or((String::new(), stem), |(p, n)| (format!("{p}/"), n));
    let path = match runtime {
        Runtime::Bun => format!("{stem}_regression_{short}.test.ts"),
        Runtime::Node => {
            let suffix = if matches!(ext, "ts" | "mts" | "cts") {
                "mts"
            } else {
                "mjs"
            };
            format!("{stem}_regression_{short}.test.{suffix}")
        }
        Runtime::Python => format!("{parent}test_{name}_regression_{short}.py"),
        Runtime::Go => format!("{stem}_regression_{short}_test.go"),
        Runtime::Rust => {
            let crate_dir = package
                .and_then(|p| Path::new(p).parent())
                .and_then(|p| p.to_str())
                .unwrap_or("");
            if crate_dir.is_empty() {
                format!("tests/symbiote_regression_{short}.rs")
            } else {
                format!("{crate_dir}/tests/symbiote_regression_{short}.rs")
            }
        }
        Runtime::Zig => format!("{stem}_regression_{short}_test.zig"),
        Runtime::Custom => return None,
    };
    assert!(path.contains(short));
    assert!(path.contains("_regression_"));
    Some(path)
}

pub(crate) fn regression_contents(runtime: Runtime, hash: &str, probe: &str) -> String {
    if runtime == Runtime::Go && hash.len() >= 12 && hash.is_ascii() {
        return probe.replace("TestSymbiote", &format!("TestSymbiote_{}", &hash[..12]));
    }
    probe.to_owned()
}

pub(super) fn test_stem(runtime: Runtime, path: &str) -> Option<String> {
    let (base, _) = path.rsplit_once('.')?;
    match runtime {
        Runtime::Bun | Runtime::Node => base
            .strip_suffix(".test")
            .or_else(|| base.strip_suffix(".spec"))
            .map(str::to_owned),
        Runtime::Python => {
            if let Some(s) = base.strip_suffix("_test") {
                return Some(s.to_owned());
            }
            let (dir, name) = base.rsplit_once('/').map_or(("", base), |(d, n)| (d, n));
            let clean = name.strip_prefix("test_")?;
            if dir.is_empty() || dir == "tests" {
                Some(clean.to_owned())
            } else {
                Some(format!("{dir}/{clean}"))
            }
        }
        Runtime::Go | Runtime::Zig => base.strip_suffix("_test").map(str::to_owned),
        Runtime::Rust => Some(base.rsplit('/').next().unwrap_or(base).to_owned()),
        Runtime::Custom => None,
    }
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

pub(super) fn secret_path(path: &str) -> bool {
    Path::new(path).components().any(|part| {
        let Component::Normal(name) = part else {
            return false;
        };
        let name = name.to_string_lossy().to_lowercase();
        matches!(
            name.as_str(),
            ".ssh" | ".netrc" | ".npmrc" | "id_rsa" | "id_ed25519" | "credentials.json"
        ) || name.starts_with(".env")
            || [".pem", ".key", ".p12", ".pfx"]
                .iter()
                .any(|s| name.ends_with(s))
    })
}
