use anyhow::{Context, Result, ensure};
use proc_macro2::{Span, TokenStream, TokenTree};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Block, Signature};

#[path = "tiger/architecture.rs"]
mod architecture;
#[path = "tiger/replay.rs"]
mod replay;

const FUNCTION_LINES_MAX: usize = 70;
const LINE_COLUMNS_MAX: usize = 100;
const ASSERTIONS_PER_FUNCTION: usize = 2;
const SOURCE_BYTES_MAX: u64 = 2 * 1024 * 1024;
const FILES_MAX: usize = 4096;

const _: () = {
    assert!(SOURCE_BYTES_MAX <= usize::MAX as u64);
    assert!(SOURCE_BYTES_MAX > LINE_COLUMNS_MAX as u64);
    assert!(FUNCTION_LINES_MAX > 1);
    assert!(FILES_MAX > 0);
    assert!(ASSERTIONS_PER_FUNCTION >= 2);
};

fn main() -> Result<()> {
    replay::check()?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut totals: BTreeMap<String, Metrics> = BTreeMap::new();
    let mut failed = false;
    let mut scripts = Vec::new();
    for file in sources(root)? {
        let path = file.strip_prefix(root)?;
        if path.extension().is_none_or(|ext| ext != "rs") {
            scripts.push(path.to_path_buf());
            continue;
        }
        let name = package(root, path)?;
        let mut text = String::new();
        use std::io::Read;
        fs::File::open(&file)?
            .take(SOURCE_BYTES_MAX + 1)
            .read_to_string(&mut text)?;
        ensure!(text.len() as u64 <= SOURCE_BYTES_MAX, "source file grew");
        let audit = inspect_at(&text, &name, path).with_context(|| file.display().to_string())?;
        let stats = totals.entry(name).or_default();
        stats.functions += audit.metrics.functions;
        stats.assertions += audit.metrics.assertions;
        for problem in audit.issues {
            eprintln!("{}:{problem}", path.display());
            failed = true;
        }
    }
    for (name, stats) in &totals {
        let target = stats.functions * ASSERTIONS_PER_FUNCTION;
        eprintln!(
            "{name}: {} functions, {} release assertions, need {target}",
            stats.functions, stats.assertions
        );
        failed |= !stats.sufficient();
    }
    for name in [
        "core",
        "engine",
        "providers",
        "simulation",
        "cli",
        "tiger_style",
    ] {
        ensure!(totals.contains_key(name), "no {name} sources audited");
    }
    ensure!(
        scripts.iter().any(|p| p.ends_with("runner.py")),
        "missing runner"
    );
    ensure!(
        scripts.iter().any(|p| p.ends_with("install")),
        "missing install"
    );
    check_scripts(root, scripts)?;
    ensure!(!failed, "TigerStyle violations");
    Ok(())
}

fn check_scripts(root: &Path, scripts: Vec<PathBuf>) -> Result<()> {
    assert!(!scripts.is_empty());
    assert!(scripts.len() <= FILES_MAX);
    let status = Command::new("python3")
        .current_dir(root)
        .args(["-I", "-B", "tests/tiger/python.py"])
        .args(scripts)
        .status()?;
    ensure!(status.success(), "TigerStyle script violations");
    Ok(())
}

fn package(root: &Path, path: &Path) -> Result<String> {
    if path.starts_with("tests") {
        return Ok("tiger_style".to_owned());
    }
    let mut directory = path.parent();
    while let Some(dir) = directory {
        if root.join(dir).join("Cargo.toml").is_file() {
            return Ok(dir.file_name().map_or_else(
                || "cli".to_owned(),
                |name| name.to_string_lossy().into_owned(),
            ));
        }
        directory = dir.parent();
    }
    anyhow::bail!("{} outside a crate", path.display())
}

fn sources(root: &Path) -> Result<Vec<PathBuf>> {
    let mut pending = vec![root.to_owned()];
    let mut files = Vec::new();
    let mut count = 0;
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            if dir == root && (path == root.join(".git") || path == root.join("target")) {
                continue;
            }
            count += 1;
            ensure!(count <= FILES_MAX, "too many entries");
            let info = path.symlink_metadata()?;
            ensure!(
                !info.is_symlink(),
                "symlink in source tree: {}",
                path.display()
            );
            if info.is_dir() {
                pending.push(path);
            } else if path
                .extension()
                .is_some_and(|e| e == "rs" || e == "py" || e == "sh")
                || path.ends_with("Cargo.toml")
                || path.ends_with("install")
                || path.ends_with("tiger")
                || path.ends_with("examples/hold")
            {
                ensure!(info.is_file(), "not a regular source file");
                ensure!(
                    info.len() <= SOURCE_BYTES_MAX,
                    "{} too large",
                    path.display()
                );
                if let Some(stem) = path.file_stem()
                    && !path.ends_with("Cargo.toml")
                {
                    let valid = stem
                        .to_string_lossy()
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
                    ensure!(valid, "expected snake_case at {}", path.display());
                }
                files.push(path);
            }
        }
    }
    assert!(files.len() <= count);
    assert!(pending.is_empty());
    files.sort();
    Ok(files)
}

#[derive(Default)]
struct Metrics {
    functions: usize,
    assertions: usize,
}

impl Metrics {
    fn sufficient(&self) -> bool {
        self.functions > 0 && self.assertions >= self.functions * ASSERTIONS_PER_FUNCTION
    }
}

#[derive(Default)]
struct Audit {
    metrics: Metrics,
    issues: Vec<String>,
    function: String,
    method: bool,
    assertions: BTreeSet<String>,
    core: bool,
}

fn inspect_at(text: &str, name: &str, path: &Path) -> Result<Audit> {
    assert!(text.len() as u64 <= SOURCE_BYTES_MAX);
    let tokens = text
        .parse::<TokenStream>()
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let mut audit = Audit {
        core: name == "core",
        ..Audit::default()
    };
    audit.scan(text, tokens.clone(), path);
    audit.visit_file(&syn::parse2(tokens)?);
    assert!(audit.function.is_empty());
    assert!(!audit.method);
    Ok(audit)
}

impl Audit {
    fn scan(&mut self, text: &str, tokens: TokenStream, path: &Path) {
        let rules = architecture::Rules::for_path(path);
        let mut code = text.as_bytes().to_vec();
        let mut streams = vec![tokens];
        while let Some(stream) = streams.pop() {
            let mut declaration = false;
            for token in stream {
                if let Some(message) = rules.violation(&token, declaration) {
                    self.issue(token.span(), message);
                }
                declaration = matches!(&token, TokenTree::Ident(name) if name == "mod");
                match token {
                    TokenTree::Group(group) => {
                        streams.push(group.stream());
                    }
                    TokenTree::Literal(literal) => {
                        for byte in &mut code[literal.span().byte_range()] {
                            if *byte != b'\n' {
                                *byte = b' ';
                            }
                        }
                    }
                    TokenTree::Ident(name) => self.identifier(&name),
                    _ => {}
                }
            }
        }
        assert_eq!(code.len(), text.len());
        for (index, line) in code.split(|byte| *byte == b'\n').enumerate() {
            if line.windows(2).any(|pair| matches!(pair, b"//" | b"/*")) {
                self.issues.push(format!("{}: source comment", index + 1));
            }
        }
        for (index, line) in text.lines().enumerate() {
            let columns = line.chars().count();
            if columns > LINE_COLUMNS_MAX || line.contains('\t') {
                self.issues
                    .push(format!("{}: {columns} columns or tab", index + 1));
            }
        }
    }

    fn attributes(&mut self, attrs: &[syn::Attribute]) {
        for attr in attrs {
            self.visit_attribute(attr);
        }
    }

    fn identifier(&mut self, name: &proc_macro2::Ident) {
        let word = name.to_string();
        let word = word.trim_start_matches("r#");
        let forbidden = matches!(word, "Mutex" | "RwLock" | "Condvar" | "unsafe");
        let effect = matches!(
            word,
            "fs" | "net"
                | "thread"
                | "process"
                | "io"
                | "env"
                | "SystemTime"
                | "Instant"
                | "rand"
                | "getrandom"
                | "ureq"
                | "tokio"
                | "symbiote_engine"
                | "symbiote_providers"
        );
        if forbidden || (self.core && effect) {
            self.issue(name.span(), &format!("forbidden identifier {word}"));
        }
    }

    fn issue(&mut self, span: Span, message: &str) {
        self.issues
            .push(format!("{}: {message}", span.start().line));
    }

    fn function(&mut self, start: Span, signature: &Signature, block: &Block, method: bool) {
        let name = signature.ident.to_string();
        let lines = block.brace_token.span.close().end().line + 1 - start.start().line;
        assert!(lines > 0);
        assert!(block.brace_token.span.open().start().line >= start.start().line);
        if lines > FUNCTION_LINES_MAX {
            self.issue(start, &format!("{name} spans {lines} lines"));
        }
        if name.chars().any(char::is_uppercase) {
            self.issue(start, "function name must use snake_case");
        }
        self.metrics.functions += 1;
        let outer = std::mem::replace(&mut self.function, name);
        let outer_method = std::mem::replace(&mut self.method, method);
        let previous = std::mem::take(&mut self.assertions);
        let before = self.metrics.assertions;
        self.visit_block(block);
        assert!(self.metrics.assertions >= before + self.assertions.len());
        self.method = outer_method;
        self.function = outer;
        self.assertions = previous;
    }

    fn assertion(&mut self, name: &str, mac: &syn::Macro) {
        let parser = Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
        let Ok(expressions) = mac.parse_body_with(parser) else {
            self.issue(mac.span(), "cannot inspect assertion");
            return;
        };
        let operands = if name == "assert" { 1 } else { 2 };
        if expressions.len() < operands {
            self.issue(mac.span(), "missing assertion argument");
            return;
        }
        let mut parts = Vec::with_capacity(operands);
        for expr in expressions.iter().take(operands) {
            self.visit_expr(expr);
            let span = expr.span().byte_range();
            let text = mac
                .tokens
                .clone()
                .into_iter()
                .filter(|t| span.contains(&t.span().byte_range().start))
                .collect::<TokenStream>()
                .to_string();
            assert!(!text.is_empty());
            parts.push(text);
        }
        assert_eq!(parts.len(), operands);
        if operands == 2 {
            parts.sort();
        }
        let constant = if operands == 1 {
            matches!(parts[0].as_str(), "true" | "false")
        } else {
            parts[0] == parts[1]
        };
        if constant {
            self.issue(mac.span(), "constant assertion");
        } else if self.assertions.insert(format!("{name}{parts:?}")) {
            self.metrics.assertions += 1;
        }
    }
}

impl<'ast> Visit<'ast> for Audit {
    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        let path = attr.path();
        if path.is_ident("expect") || path.is_ident("allow") || path.is_ident("doc") {
            self.issue(attr.span(), "suppression or doc attribute");
        }
        if path.is_ident("test") {
            self.issue(attr.span(), "use simulation replays");
        }
        if (path.is_ident("cfg") || path.is_ident("cfg_attr"))
            && let syn::Meta::List(list) = &attr.meta
        {
            for word in list
                .tokens
                .to_string()
                .split(|c: char| !c.is_alphanumeric() && c != '_')
            {
                if matches!(
                    word,
                    "allow" | "expect" | "doc" | "test" | "debug_assertions"
                ) {
                    self.issue(attr.span(), "conditional suppression");
                }
            }
        }
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.attributes(&item.attrs);
        let span = signature_start(&item.vis, &item.sig);
        self.function(span, &item.sig, &item.block, false);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.attributes(&item.attrs);
        let span = signature_start(&item.vis, &item.sig);
        self.function(span, &item.sig, &item.block, true);
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        self.attributes(&item.attrs);
        if let Some(block) = &item.default {
            self.function(item.sig.span(), &item.sig, block, true);
        }
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if call.method == "unwrap" {
            self.issue(call.span(), "unchecked unwrap");
        }
        if call.method == self.function && is_path(&call.receiver, "self") {
            self.issue(call.span(), "recursive method");
        }
        visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let syn::Expr::Path(p) = &*call.func {
            let mut segments = p.path.segments.iter().rev().map(|s| s.ident.to_string());
            let item = segments.next();
            let module = segments.next();
            if matches!(
                (module.as_deref(), item.as_deref()),
                (Some("fs"), Some("read" | "read_to_string")) | (Some("mpsc"), Some("channel"))
            ) {
                self.issue(call.span(), "use bounded input or channel");
            }
        }
        if (!self.method && is_path(&call.func, &self.function))
            || matches!(&*call.func, syn::Expr::Path(p)
                if p.path.segments.len() == 2
                && p.path.segments[0].ident == if self.method { "Self" } else { "self" }
                && p.path.segments[1].ident == self.function)
        {
            self.issue(call.span(), "recursive function");
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let Some(segment) = mac.path.segments.last() else {
            return;
        };
        match segment.ident.to_string().as_str() {
            name @ ("assert" | "assert_eq" | "assert_ne") => self.assertion(name, mac),
            "todo" | "unimplemented" | "include" => self.issue(mac.span(), "unchecked macro"),
            "println" | "eprintln" | "print" | "eprint" | "dbg" | "env" | "option_env"
                if self.core =>
            {
                self.issue(mac.span(), "core side effect")
            }
            _ => {}
        }
    }
}

fn signature_start(visibility: &syn::Visibility, signature: &Signature) -> Span {
    match visibility {
        syn::Visibility::Inherited => signature.span(),
        _ => visibility.span(),
    }
}

fn is_path(expression: &syn::Expr, name: &str) -> bool {
    matches!(expression, syn::Expr::Path(path)
        if path.path.segments.len() == 1 && path.path.segments[0].ident == name)
}
