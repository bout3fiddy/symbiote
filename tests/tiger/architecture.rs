use super::{Result, TokenTree, inspect_at};
use std::path::Path;

const LIB: &str = "crates/providers/src/lib.rs";
const ADVISORY: &str = "crates/providers/src/advisory.rs";
const FACTORY: &str = "crates/providers/src/factory.rs";
const CATALOG: &str = "crates/providers/src/catalog.rs";
const PROCESS: &str = "crates/engine/src/process.rs";
const LEDGER: &str = "crates/providers/src/budget/ledger.rs";

pub(super) struct Rules<'a> {
    path: &'a str,
    production: bool,
    model: bool,
    sandbox: bool,
    advisory: bool,
    profile: bool,
    github: bool,
}

impl<'a> Rules<'a> {
    pub fn for_path(path: &'a Path) -> Self {
        assert!(path.is_relative());
        let path = path.to_str().expect("UTF-8 source path");
        let inside = |root: &str| {
            path.strip_prefix(root)
                .is_some_and(|suffix| suffix == ".rs" || suffix.starts_with('/'))
        };
        let rules = Self {
            path,
            production: !path.starts_with("tests/") && !path.starts_with("crates/simulation/"),
            model: inside("crates/providers/src/boundless"),
            sandbox: inside("crates/providers/src/boat") || inside("crates/providers/src/e2b"),
            advisory: inside("crates/providers/src/advisory/osv"),
            profile: inside("crates/engine/src/profile"),
            github: inside("crates/providers/src/github"),
        };
        assert!(!(rules.model && rules.sandbox));
        assert!(!(rules.advisory && rules.model));
        assert!(!rules.profile || rules.production);
        rules
    }

    pub fn violation(&self, token: &TokenTree, declaration: bool) -> Option<&'static str> {
        if !self.production {
            return None;
        }
        let literal = match token {
            TokenTree::Ident(id) => {
                let name = id.to_string();
                let word = name.trim_start_matches("r#");
                if declaration
                    && matches!(
                        (self.path, word),
                        (LIB, "boundless" | "boat" | "e2b" | "factory") | (ADVISORY, "osv")
                    )
                {
                    return None;
                }
                return self.identifier(word);
            }
            TokenTree::Literal(literal) => literal,
            _ => return None,
        };
        let raw = literal.to_string();
        if !raw.contains('"') {
            return None;
        }
        let value = syn::parse_str::<syn::LitStr>(&raw).map_or(raw, |s| s.value());
        if matches!(
            (self.path, value.as_str()),
            (
                PROCESS,
                "BOUNDLESS_API_KEY"
                    | "BOAT_API_KEY"
                    | "BOAT_PRIVATE_KEY"
                    | "E2B_API_KEY"
                    | "E2B_ACCESS_TOKEN"
            ) | (LEDGER, "boat_resume_ms")
        ) {
            return None;
        }
        let lower = value.to_ascii_lowercase();
        if self.path != CATALOG
            && matches!(
                lower.as_str(),
                "ergo" | "glm" | "deepseek" | "kimi" | "inkling" | "qwen" | "mimo"
            )
        {
            return Some("resolve model families through the catalog");
        }
        if self.path != CATALOG
            && [
                "amazon/ergo",
                "glm-",
                "deepseek/",
                "moonshotai/",
                "thinkingmachines/",
                "qwen/",
                "mimo-",
            ]
            .iter()
            .any(|id| lower.contains(id))
        {
            return Some("resolve model identifiers through the catalog");
        }
        self.provider(&lower)
    }

    fn identifier(&self, word: &str) -> Option<&'static str> {
        if word == "ureq" && !(self.model || self.sandbox || self.github || self.advisory) {
            return Some("HTTP belongs in an adapter");
        }
        if matches!(word, "Team" | "TriagedTeam") && self.path.starts_with("src/") {
            return Some("construct workers through the factory");
        }
        if word == "factory" && self.path.starts_with("crates/providers/") {
            return Some("provider implementations cannot call the composition factory");
        }
        if matches!(word, "serde_json" | "Value") && self.path == "crates/providers/src/model.rs" {
            return Some("the model interface requires typed messages");
        }
        if matches!(
            word,
            "Bun" | "Node" | "Rust" | "Python" | "Zig" | "Go" | "Custom"
        ) && !self.profile
        {
            return Some("runtime dispatch belongs in an engine profile");
        }
        let lower = word.to_ascii_lowercase();
        for name in ["Boat", "E2b", "Boundless", "Osv", "Laya"] {
            if word.contains(name) {
                return self.provider(&name.to_ascii_lowercase());
            }
        }
        self.provider(&lower)
    }

    fn provider(&self, lower: &str) -> Option<&'static str> {
        if self.path == FACTORY {
            return None;
        }
        for word in lower.split(|c: char| !c.is_ascii_alphanumeric()) {
            match word {
                "boundless" | "laya" if !self.model => return Some("model adapter leaked"),
                "boat" | "e2b" if !self.sandbox => return Some("sandbox adapter leaked"),
                "osv" if !self.advisory => return Some("advisory adapter leaked"),
                _ => {}
            }
        }
        None
    }
}

pub(super) fn replay() -> Result<()> {
    let inference = "crates/providers/src/inference/exchange.rs";
    let engine = "crates/engine/src/round.rs";
    let verify = "crates/providers/src/verification/verify.rs";
    let cli = "src/attach.rs";
    for (path, code) in [
        (inference, "use crate::boundless as transport;"),
        (
            inference,
            "fn run(){let _ = Boundless::from_env(pace, stop);}",
        ),
        (inference, "fn run(){call!(crate::r#boundless::encode(x));}"),
        (inference, "use ureq as http;"),
        (inference, "struct BoundlessTransport;"),
        (inference, r#"const FAMILY: &str = "ergo";"#),
        (cli, "struct BoatClient;"),
        (cli, "struct E2bClient;"),
        (verify, "use crate::e2b::E2b;"),
        (cli, "fn run(){let _ = Runtime::Rust;}"),
        (inference, "use crate::factory::workers;"),
        (inference, r#"const ID: &str = "amazon/ergo";"#),
        (engine, r#"const URL: &str = "https://api.osv.dev/v1";"#),
        (engine, r#"fn run(){let _ = env!("BOUNDLESS_API_KEY");}"#),
        (engine, r#"fn run(){let _ = "b\x6fat";}"#),
        (cli, "use symbiote_providers::{Boat as Local, Sandbox};"),
        (cli, "fn run(){let _ = Team {model, sandbox};}"),
        (LIB, "pub use boat::Boat as DefaultSandbox;"),
        (ADVISORY, "fn run(){let _ = osv::Osv;}"),
        (verify, "fn run(){ let _ = Runtime::Bun; }"),
        (verify, "use crate::boat::Boat;"),
        (
            "crates/providers/src/model.rs",
            "type Request = serde_json::Value;",
        ),
        ("crates/providers/src/boat_new.rs", "use crate::boat;"),
    ] {
        let audit = inspect_at(code, "engine", Path::new(path))?;
        assert!(!audit.issues.is_empty(), "missed {path} {code}");
        assert!(audit.issues.iter().all(|issue| issue.starts_with("1: ")));
    }
    valid_wiring(cli, verify)
}

fn valid_wiring(cli: &str, verify: &str) -> Result<()> {
    for (path, code) in [
        (
            LIB,
            "mod boat; mod e2b; pub mod boundless; pub mod factory;",
        ),
        (ADVISORY, "mod osv;"),
        (
            FACTORY,
            "use crate::{boat::Boat, boundless::Boundless, e2b::E2b};",
        ),
        (CATALOG, r#"const ID: &str = "amazon/ergo";"#),
        (
            PROCESS,
            r#"fn setup(){cmd.env_remove("BOAT_PRIVATE_KEY").env_remove("E2B_API_KEY");}"#,
        ),
        (LEDGER, r#"const OLD: &str = "boat_resume_ms";"#),
        (cli, "use symbiote_providers::factory;"),
        (cli, "fn replayable(){}"),
        (verify, "fn run(vm: &mut impl Sandbox) {vm.run(root);}"),
        (
            "crates/engine/src/profile/go.rs",
            "fn pick(){let _ = Runtime::Go;}",
        ),
        ("crates/providers/src/boat.rs", "struct Boat;"),
        ("crates/providers/src/e2b.rs", "use ureq; struct E2b;"),
        ("crates/providers/src/boundless/wire.rs", "use ureq;"),
        ("crates/providers/src/advisory/osv.rs", "struct Osv;"),
    ] {
        let audit = inspect_at(code, "engine", Path::new(path))?;
        assert!(audit.issues.is_empty(), "rejected {path} {code}");
        assert!(audit.metrics.functions <= 1);
    }
    Ok(())
}
