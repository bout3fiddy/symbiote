use super::{Audit, Metrics, inspect_at};
use anyhow::Result;
use std::path::Path;

pub fn check() -> Result<()> {
    super::architecture::replay()?;
    scope()?;
    for invalid in [
        "fn a(){ a::<u32>(); }",
        "fn a(){ assert!(value.unwrap()); }",
        "fn a(){ fs::read_to_string(path); }",
        "fn a(){ std::fs::read(path); }",
        "fn a(){ std::sync::mpsc::channel(); }",
        "#[cfg(debug_assertions)] fn a(){assert!(ok);}",
        "#[cfg(test)] fn a(){assert!(ok);}",
        "#[test] fn a(){}",
        "impl S {fn run(){Self::run()}}",
        "fn a(){ self::a(); }",
        "fn a(){ a(); }",
        "impl A { fn f(&self){ self.f() } }",
        "fn a(){ unsafe {} }",
        "use std::sync::{Mutex as Lock, RwLock, Condvar};",
        "fn a(){ let _ = 1; /* x */ }",
        "/// explanation\nfn a() {}",
        "#[allow(unused)] fn a() {}",
        "#[cfg_attr(unix, expect(unused))] fn a() {}",
        "fn a(){ let x = y.unwrap(); }",
        "fn a(){ assert!(true); }",
        "fn a(){ assert_eq!(value, value); }",
        "fn a(){ todo!() }",
        "fn notSnakeCase() {}",
        "fn a(){\t}",
    ] {
        let result = inspect(invalid, "engine")?;
        assert!(
            !result.issues.is_empty(),
            "accepted invalid source {invalid}"
        );
    }
    for effect in [
        "use std::{fs as files};",
        "fn now(){ std::time::Instant::now(); }",
        "fn log(){ eprintln!(\"message\"); }",
    ] {
        assert!(!inspect(effect, "core")?.issues.is_empty());
        assert!(inspect(effect, "engine")?.issues.is_empty());
    }
    let raw = r##"fn literal() { let s = r#"// /* unsafe Mutex */"#; }"##;
    let clean = inspect(raw, "core")?;
    assert!(clean.issues.is_empty());
    assert_eq!(clean.metrics.functions, 1);
    assert!(!clean.metrics.sufficient());
    let audit = inspect(
        "fn f(){assert!(a);assert!(a);debug_assert!(b);ensure!(c);}",
        "cli",
    )?;
    assert_eq!(audit.metrics.assertions, 1);
    assert!(!audit.metrics.sufficient());
    assert!(
        Metrics {
            functions: 2,
            assertions: 4
        }
        .sufficient()
    );
    assert!(
        !Metrics {
            functions: 2,
            assertions: 3
        }
        .sufficient()
    );
    boundaries()
}

fn boundaries() -> Result<()> {
    for (open, close) in [
        ("pub fn f() {", "}"),
        ("impl S { fn f() {", "}}"),
        ("trait S { fn f() {", "}}"),
        ("fn f(\n) {", "}"),
    ] {
        for lines in [70, 71] {
            let padding = "\n".repeat(lines - open.lines().count());
            let audit = inspect(&format!("{open}{padding}{close}"), "cli")?;
            assert_eq!(audit.metrics.functions, 1);
            assert_eq!(audit.issues.is_empty(), lines == 70);
        }
    }
    for columns in [100, 101] {
        let line = format!("fn f() {{}}{}", " ".repeat(columns - 9));
        assert_eq!(line.len(), columns);
        assert_eq!(inspect(&line, "cli")?.issues.is_empty(), columns == 100);
    }
    Ok(())
}

fn scope() -> Result<()> {
    let count = |src| inspect(src, "engine").map(|audit| audit.metrics);
    let nested = count("fn outer() {fn inner() {assert!(a);} assert!(a);}")?;
    assert_eq!(nested.functions, 2);
    assert_eq!(nested.assertions, 2);
    assert!(!nested.sufficient());
    let methods = count("trait X {fn a(); fn b(){}} impl S {fn c(){}}")?;
    assert_eq!(methods.functions, 2);
    assert_eq!(methods.assertions, 0);
    let edge = count("const _: () = assert!(LIMIT > 0); fn a(){assert_ne!(x,y);}")?;
    assert_eq!(edge.functions, 1);
    assert_eq!(edge.assertions, 2);
    assert!(edge.sufficient());
    let reversed = count("fn f(){assert_eq!(a,b);assert_eq!(b,a);}")?;
    assert_eq!(reversed.assertions, 1);
    let generic = count("fn f(){assert_eq!(x::<A,B>(), y); assert_eq!(x::<A,C>(),y);}")?;
    assert_eq!(generic.assertions, 2);
    let formatted = count(r#"fn f(){assert!(x,"a");assert!(x,"b");}"#)?;
    assert_eq!(formatted.assertions, 1);
    let guarded = count("fn f(){debug_assert_ne!(x,y);ensure!(a); assert_ne!(a,b);}")?;
    assert_eq!(guarded.assertions, 1);
    assert!(!guarded.sufficient());
    let inert = count(r#"fn f(){let s = "assert!(x); assert!(y);";}"#)?;
    assert_eq!(inert.assertions, 0);
    assert!(!inert.sufficient());
    let clean = inspect("impl C { fn sum(&self) {sum()} }", "cli")?;
    assert!(clean.issues.is_empty());
    assert_eq!(clean.metrics.functions, 1);
    assert!(inspect("fn broken(", "cli").is_err());
    let inline = inspect("fn f(){} // unsafe", "cli")?;
    assert_eq!(inline.issues.len(), 1);
    assert!(inline.issues[0].contains("source comment"));
    let oversized = inspect(
        &format!("fn outer(){{fn inner(){{{}}}}}", "\n".repeat(70)),
        "cli",
    )?;
    assert_eq!(oversized.issues.len(), 2);
    assert!(oversized.issues.iter().any(|issue| issue.contains("inner")));
    assert!(oversized.issues.iter().any(|issue| issue.contains("outer")));
    Ok(())
}

fn inspect(text: &str, name: &str) -> Result<Audit> {
    inspect_at(text, name, Path::new("src/replay.rs"))
}
