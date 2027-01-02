use super::app::{self, App, web};
use super::*;

const WEB: [(&str, &str); 5] = web!("facts.ts" "links.ts" "queue.ts" "still.ts" "ties.ts");
const HOUR_MS: u64 = 60 * 60 * 1000;
const OLD_MS: u64 = 72 * HOUR_MS;
const ASKS_MAX: usize = 20;
const RESTS: u64 = 1;
const READY: u64 = 2;
const OVER: u64 = 3;
const ADD: &str = "INSERT INTO line
        (id, kind, words, body, same, added_by, added_ms, state, outcome, run, after_ms)
    VALUES (?1, 'bug', 'a bug', '{}', ?1, 'agent', ?2, ?3, ?4, ?1, ?5)";
const PACKED: &str = "Accept-Encoding: br, gzip\r\n";
const PLAIN: &str = "Accept-Encoding: gzip;q=0, br\r\n";
const VERSION: &str = include_str!("../../../app/dist/version");
const LASTING: &str = "Cache-Control: public, max-age=31536000, immutable\r\n";
const LISTED: usize = 63;
const GONE_MAX: u64 = 4096;
const PARK: &str = "INSERT INTO line (kind, parent, words, body, same, added_by, run, after_ms)
    SELECT 'approval', id, 'a fix', '{}', 'a fix', 'agent', run, added_ms + 86400000
    FROM line WHERE id = ?1";
const MANY: &str = "WITH RECURSIVE nr (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM nr WHERE n < ?1)
    INSERT INTO line (kind, words, body, same, added_by, added_ms, state, outcome)
    SELECT 'bug', 'one of many', '{}', 'many ' || n, 'agent', 1, 'done', 'rejected' FROM nr";

fn ids(list: &Value) -> Vec<u64> {
    assert!(list.is_array(), "no list: {list}");
    let list = list.as_array().into_iter().flatten();
    let ids: Vec<u64> = list
        .filter_map(|each| each["id"].as_u64().or(each.as_u64()))
        .collect();
    assert!(ids.is_sorted());
    ids
}

fn filled(repo: &Repo, now: u64) -> Result<()> {
    assert!(now > 2 * OLD_MS);
    assert!(repo.line_mark()?.is_empty());
    for (id, ended, outcome) in [
        (RESTS, now - OLD_MS, "no_repair"),
        (READY, now - HOUR_MS, "stale"),
        (OVER, now - OLD_MS, "refuted"),
    ] {
        let stage = json!({"action":"prove","result":"reproduced","started_ms":ended - 1,
            "duration_ms":1,"meter":{"reason":"a long reason"}});
        keep(
            repo,
            &json!({"run":{"id":id,"target":"sum.ts","bug":id},"title":"a bug",
            "started_ms":ended - 1,"finished_ms":ended,"outcome":outcome,"stages":[stage]}),
        )?;
        let is_over = id == OVER;
        let state = if is_over { "done" } else { "waiting" };
        let after = if id == RESTS { now + 2 * HOUR_MS } else { 0 };
        let row = (id, ended - 1, state, is_over.then_some(outcome), after);
        assert_eq!(repo.write(ADD, row)?, 1);
    }
    Ok(())
}

fn counted(sheet: &Value, now: u64) -> Result<()> {
    let given = json!({"sheet":sheet,"now":now});
    let said = app::page(&WEB, include_str!("resting.ts"), &given)?;
    let asleep = json!({"waiting":[READY],"resting":[RESTS],"is_backed":false});
    assert_eq!(said[0], asleep, "a resting bug counts as waiting");
    assert_eq!(ids(&said[1]["resting"]), [0; 0], "it never wakes");
    assert_eq!(said[1]["waiting"].as_array().map(Vec::len), Some(2));
    assert_eq!(said[1]["is_backed"], true, "two wait for one agent");
    Ok(())
}

fn light(app: &App) -> Result<Value> {
    let whole = app.sheet(|sheet| sheet["runs"].as_array().is_some_and(|runs| runs.len() == 3))?;
    assert_eq!(ids(&whole["rows"]), [RESTS, READY, OVER]);
    assert_eq!(whole["runs"][0]["steps"][0]["reason"], "a long reason");
    let lean = app.ask("yard?lean=1")?;
    assert_eq!(ids(&lean["rows"]), [RESTS, READY]);
    assert_eq!(
        ids(&lean["runs"]),
        [RESTS, READY],
        "an open bug lost its run"
    );
    assert_eq!(lean["runs"][0]["steps"][0]["reason"], Value::Null);
    let start = app.ask("start")?;
    assert_eq!(start["names"].as_array().map(Vec::len), Some(1));
    assert_eq!(start["yard"]["rows"], lean["rows"]);
    assert!(app.ask("yard").is_err(), "an older page gets half a list");
    Ok(lean)
}

fn named<'a>(head: &'a str, name: &str) -> &'a str {
    assert!(!name.is_empty());
    assert!(!name.contains(':'));
    let mut lines = head.lines().filter_map(|line| line.split_once(": "));
    let found = lines.find(|(key, _)| *key == name);
    found.map_or("", |(_, value)| value)
}

fn told(app: &App) -> Result<()> {
    let ask = |more: &str| app.get("/app.js", more);
    let [(small, packed), (plain, full)] = [ask(PACKED)?, ask(PLAIN)?];
    assert_eq!(named(&small, "Content-Encoding"), "gzip");
    assert_eq!(named(&plain, "Content-Encoding"), "", "gzip was refused");
    assert!(full.len() > packed.len() && !full.starts_with(&packed[..2]));
    assert_eq!(ask("")?.1, full);
    let (gz, id) = (named(&small, "ETag"), named(&plain, "ETag"));
    assert!(gz.ends_with("-gz\"") && id.ends_with("-id\""), "{gz} {id}");
    let bare = gz.trim_start_matches("W/");
    let inside = bare.trim_matches('"');
    for (list, code) in [
        (gz.to_owned(), "304"),
        (bare.to_owned(), "304"),
        ("*".to_owned(), "304"),
        (format!("\"a,b\", W/\"c\", {gz}"), "304"),
        (id.to_owned(), "200"),
        (format!("W/\"{}\"", inside.to_uppercase()), "200"),
        (format!("\"x{inside}\""), "200"),
        (format!("\"{inside}x\""), "200"),
        (inside.to_owned(), "200"),
    ] {
        let (head, body) = ask(&format!("{PACKED}If-None-Match: {list}\r\n"))?;
        assert!(head.starts_with(&format!("HTTP/1.1 {code} ")), "{list}");
        assert_eq!(body.is_empty(), code == "304");
        assert_eq!(head.contains("Content-Length"), code == "200");
        assert_eq!(named(&head, "Vary"), "Accept-Encoding");
        assert!(dated(&head), "{head}");
    }
    listed(app, &full, gz)?;
    let none = "Accept-Encoding: gzip;q=0, identity;q=0\r\n";
    assert!(ask(none)?.0.starts_with("HTTP/1.1 406 "));
    Ok(())
}

fn listed(app: &App, full: &[u8], tag: &str) -> Result<()> {
    assert!(tag.ends_with("-gz\""));
    let many = |one: fn(usize) -> String| (0..LISTED).map(one).collect::<Vec<_>>().join(", ");
    let codings = many(|nr| format!("x-other-{nr}"));
    let takes = format!("Accept-Encoding: *, {codings}, gzip;q=0\r\n");
    let (head, body) = app.get("/app.js", &takes)?;
    assert!(head.starts_with("HTTP/1.1 200 "));
    assert_eq!(named(&head, "Content-Encoding"), "", "a late no is unheard");
    assert_eq!(body, full);
    let tags = many(|nr| format!("\"other-{nr}\""));
    let known = format!("{PACKED}If-None-Match: \"first\", {tags}, {tag}\r\n");
    let (head, body) = app.get("/app.js", &known)?;
    assert!(head.starts_with("HTTP/1.1 304 "), "a late tag is unseen");
    assert!(body.is_empty());
    Ok(())
}

fn dated(head: &str) -> bool {
    let date = named(head, "Date");
    assert!(head.starts_with("HTTP/1.1 "));
    assert!(date.is_empty() || date.len() == 29, "{date}");
    let given = json!(date);
    let check = "console.log(new Date(await Bun.stdin.json()).getTime())";
    let said = app::page(&[("empty.ts", "")], check, &given).unwrap_or_default();
    let now = symbiote_engine::now_ms().unwrap_or(0);
    date.ends_with(" GMT") && said.as_u64().is_some_and(|ms| now.abs_diff(ms) < 120_000)
}

fn lasting(app: &App) -> Result<()> {
    assert_eq!(VERSION.len(), 16);
    for (path, is_lasting) in [
        ("/app.js", true),
        ("/shared.js", true),
        ("/rest.js", true),
        ("/", false),
        ("/icon.svg", false),
        ("/api/projects", false),
    ] {
        let (head, _) = app.get(&format!("{path}?v={VERSION}"), PACKED)?;
        assert!(head.starts_with("HTTP/1.1 200 "), "{path}");
        assert_eq!(head.contains(LASTING), is_lasting, "{path}");
        assert_eq!(head.contains("immutable"), is_lasting, "{path}");
    }
    let (head, _) = app.get("/app.js?v=another", PACKED)?;
    assert!(head.starts_with("HTTP/1.1 404 "), "{head}");
    Ok(())
}

fn parked(repo: &Repo, app: &App, old: &Value) -> Result<Value> {
    let parked = changed(repo, app, old, PARK)?;
    assert_eq!(ids(&parked["rows"]), [READY]);
    assert_eq!(parked["rows"][0]["step"], "publish");
    assert!(
        parked["rows"][0]["rests_until_ms"].is_u64(),
        "a parked fix waits"
    );
    let clear = "UPDATE line SET after_ms = 0 WHERE parent = ?1";
    let woken = changed(repo, app, &parked, clear)?;
    assert_eq!(woken["rows"][0]["step"], "publish");
    assert_eq!(woken["rows"][0]["rests_until_ms"], Value::Null);
    assert_eq!(
        woken["invariants"], parked["invariants"],
        "a wait that ends asks for all rules"
    );
    changed(repo, app, &woken, "DELETE FROM line WHERE parent = ?1")
}

fn forgotten(repo: &Repo, app: &App) -> Result<()> {
    assert_eq!(repo.write(MANY, [GONE_MAX + 9])? as u64, GONE_MAX + 9);
    let full = |sheet: &Value| sheet["rows"].as_array().map_or(0, Vec::len) as u64 > GONE_MAX;
    let old = app.sheet(full)?;
    let over = "UPDATE line SET outcome = 'refuted' WHERE same LIKE 'many %'";
    assert!(repo.write(over, [])? as u64 > GONE_MAX);
    let (boot, since) = (&old["boot"], &old["version"]);
    let what = format!("yard?lean=0&boot={boot}&since={since}");
    let sheet = app.until(&what, |sheet| sheet["version"] != *since)?;
    assert_eq!(sheet["since"], 0, "a list with holes");
    assert_eq!(sheet["gone"], json!([]));
    assert!(ids(&sheet["rows"]).len() < 9, "rows that are gone are kept");
    Ok(())
}

fn packed(app: &App) -> Result<()> {
    let is_same = (0..ASKS_MAX).any(|_| {
        let (plain, body) = app.take("yard?lean=0", "").unwrap_or_default();
        let (head, small) = app.take("yard?lean=0", PACKED).unwrap_or_default();
        assert!(!plain.contains("Content-Encoding"));
        assert!(head.contains("Content-Encoding: gzip\r\n"));
        assert!(small.len() * 2 < body.len());
        let gzip = process::tool("gzip", |cmd| cmd.arg("-dc"));
        process::run(gzip, small, 2 * body.len(), 20).is_ok_and(|full| full == body)
    });
    assert!(is_same, "a packed answer is another one");
    let is_known = (0..ASKS_MAX).any(|_| {
        let (head, _) = app.take("yard?lean=0", PACKED).unwrap_or_default();
        let tag = head.lines().find_map(|line| line.strip_prefix("ETag: "));
        let known = format!("{PACKED}If-None-Match: {}\r\n", tag.unwrap_or_default());
        let again = app.take("yard?lean=0", &known).unwrap_or_default();
        again.0.starts_with("HTTP/1.1 304 ") && again.1.is_empty()
    });
    assert!(is_known, "an answer the page has is sent again");
    Ok(())
}

fn changed(repo: &Repo, app: &App, old: &Value, sql: &str) -> Result<Value> {
    assert!(old["boot"].is_u64());
    assert_eq!(repo.write(sql, [READY])?, 1);
    let (boot, since) = (&old["boot"], &old["version"]);
    let what = format!("yard?lean=1&boot={boot}&since={since}");
    let is_changed = |sheet: &Value| sheet["rows"] != json!([]) || sheet["gone"] != json!([]);
    let sheet = app.until(&what, is_changed)?;
    assert!(!ids(&sheet["rows"]).contains(&RESTS), "sent what it has");
    Ok(sheet)
}

pub(super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let now = symbiote_engine::now_ms()?;
    filled(&repo, now)?;
    let app = App::open(&repo)?;
    let lean = light(&app)?;
    counted(&lean, now)?;
    packed(&app)?;
    told(&app)?;
    lasting(&app)?;
    let news = app.news()?;
    assert_eq!(news[2], lean["boot"].to_string(), "news of no known app");
    let lean = parked(&repo, &app, &lean)?;
    let sheet = changed(
        &repo,
        &app,
        &lean,
        "UPDATE line SET after_ms = added_ms + 86400000 WHERE id = ?1",
    )?;
    assert_eq!(ids(&sheet["rows"]), [READY]);
    assert!(
        sheet["rows"][0]["rests_until_ms"].as_u64() > Some(now),
        "rests unseen"
    );
    assert_eq!(ids(&sheet["gone"]), [0; 0]);
    let over = "UPDATE line SET state = 'done', outcome = 'refuted', added_ms = 1 WHERE id = ?1";
    let sheet = changed(&repo, &app, &sheet, over)?;
    assert_eq!(ids(&sheet["gone"]), [READY], "a bug that is over stays");
    forgotten(&repo, &app)?;
    Ok(())
}
