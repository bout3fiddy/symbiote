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
    Ok(())
}
