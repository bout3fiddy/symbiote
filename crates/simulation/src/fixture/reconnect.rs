use super::app::{self, web};
use super::*;

const FEED: [(&str, &str); 2] = web!("store.ts" "chunk.ts");
const COUNTS: [(&str, &str); 10] = web!("facts.ts" "health.ts" "queue.ts" "links.ts" "still.ts"
    "ties.ts" "invariants.ts" "story.ts" "colours.ts" "text.ts");
const PARKED: &str = "INSERT INTO line (kind, words, body, same, added_by, after_ms)
    VALUES (?1, 'a fix', '{}', ?2, 'agent', ?3)";

fn reloads(said: &Value) {
    assert!(said["chunks"].is_array());
    let open = json!({"offline":"cut","first":[1, false],"next":2,"restored":true});
    assert_eq!(
        said["chunks"][0], open,
        "a lost script reloads the page again"
    );
    let shut = json!({"offline":false,"first":[0, false],"next":0,"restored":false});
    assert_eq!(
        said["chunks"][1], shut,
        "a page without storage reloads itself"
    );
}

fn restarts(said: &Value) {
    let boots = &said["boots"];
    let kept = json!([200, 5, true, [1]]);
    assert_eq!(boots["kept"], kept, "an older app replaced a newer one");
    assert_eq!(boots["again"], 1, "the whole history is not asked again");
    assert_eq!(boots["whole_now"], json!([200, 5, false, [1, 2]]));
    assert_eq!(boots["same"], 0, "asked for what it has");
    assert_eq!(boots["other"], 1, "a restart at the same version is unseen");
    assert_eq!(boots["moved"], json!([300, 5, false, [1, 2]]));
    assert_eq!(boots["part"], json!([300, 6, false, [1, 2, 3]]));
    let replaced = json!([300, 7, false, [3]]);
    assert_eq!(boots["replaced"], replaced, "a whole list keeps old rows");
}

fn waits(said: &Value) {
    let rests = &said["rests"];
    assert_eq!(rests["whole"], json!([0, 0, 1]), "news cuts a wait short");
    assert_eq!(
        rests["longer"],
        json!([0, 0, 1]),
        "the second wait is no longer"
    );
    assert_eq!(rests["after"], 0);
    assert_eq!(rests["lean"], json!([0, 0, 1]), "news cuts a wait short");
    let rules = json!({"both":1,"held":0,"again":1,"said":[2, 4]});
    assert_eq!(said["rules"], rules, "the rules are asked out of turn");
    let online = json!({"yards":0,"soon":true});
    assert_eq!(
        said["online"], online,
        "each sign of a network asks at once"
    );
    let clocks = json!({"is_server":true,"late":0,"phone":0});
    assert_eq!(said["clocks"], clocks, "a late answer turns the clock back");
}

fn companions() -> Result<()> {
    let said = app::page(&COUNTS, include_str!("companions.ts"), &Value::Null)?;
    let now = |case: &str| {
        let now = &said[case]["now"];
        assert_eq!(now["waiting"].is_array(), now["resting"].is_array());
        (now["waiting"].clone(), now["resting"].clone())
    };
    assert_eq!(now("busy"), (json!([]), json!([2])), "a companion rests");
    assert_eq!(said["busy"]["now"]["held"], 1);
    assert_eq!(said["busy"]["later"]["waiting"], json!([]));
    assert_eq!(said["busy"]["stands"], json!(["publish now", "resting"]));
    assert_eq!(now("ready"), (json!([1]), json!([2])));
    assert_eq!(said["ready"]["stands"], json!(["publish", "resting"]));
    for case in ["parked", "both"] {
        assert_eq!(now(case), (json!([]), json!([1, 2])), "{case}");
        assert_eq!(said[case]["now"]["is_backed"], false);
        assert_eq!(said[case]["later"]["waiting"], json!([1, 2]));
        assert_eq!(said[case]["stands"], json!(["resting"]));
        assert_eq!(said[case]["wakes"], 3_600_000);
    }
    assert_eq!(now("awake"), (json!([1, 2]), json!([])));
    assert_eq!(said["awake"]["now"]["is_backed"], true);
    Ok(())
}

fn marked() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    for (kind, same, after) in [
        ("approval", "a", 100),
        ("approval", "b", 900),
        ("bug", "c", 0),
    ] {
        assert_eq!(repo.write(PARKED, (kind, same, after))?, 1);
    }
    let mut marks = vec![repo.line_mark()?];
    for sql in [
        "UPDATE line SET after_ms = 1000 - after_ms WHERE kind = 'approval'",
        "UPDATE line SET after_ms = 0 WHERE same = 'a'",
        "UPDATE line SET after_ms = 7 WHERE kind = 'bug'",
    ] {
        assert!(repo.write(sql, [])? > 0);
        marks.push(repo.line_mark()?);
        let [.., before, after] = &marks[..] else {
            unreachable!()
        };
        assert_ne!(before, after, "unseen: {sql}");
    }
    assert_eq!(marks.len(), 4);
    assert_eq!(marks.last(), Some(&repo.line_mark()?));
    Ok(())
}

pub(super) fn replay() -> Result<()> {
    marked()?;
    companions()?;
    let said = app::page(&FEED, include_str!("reconnect.ts"), &Value::Null)?;
    assert!(said.is_object());
    reloads(&said);
    restarts(&said);
    waits(&said);
    Ok(())
}
