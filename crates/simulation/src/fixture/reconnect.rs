use super::app::{self, web};
use super::*;

const FEED: [(&str, &str); 4] = web!("store.ts" "chunk.ts" "links.ts" "route.ts");
const COUNTS: [(&str, &str); 11] = web!("facts.ts" "health.ts" "queue.ts" "links.ts" "still.ts"
    "ties.ts" "invariants.ts" "story.ts" "colours.ts" "text.ts" "woken.ts");
const NEAR_MS: u64 = 1_800_000_010_000;
const PARKED: &str = "INSERT INTO line (kind, words, body, same, added_by, after_ms)
    VALUES (?1, 'a fix', '{}', ?2, 'agent', ?3)";

fn reloads(said: &Value) {
    assert!(said["chunks"].is_array());
    let open = json!({"offline":"cut","first":[1, false],"next":2,"restored":[true, false]});
    assert_eq!(
        said["chunks"][0], open,
        "a lost script reloads the page again"
    );
    let shut = json!({"offline":false,"first":[0, false],"next":0,"restored":[false, false]});
    assert_eq!(
        said["chunks"][1], shut,
        "a page without storage reloads itself"
    );
    let passed = &said["passed"];
    let calm = json!({"said":[false],"reloads":0,"is_cut":true});
    assert_eq!(passed[0], calm, "a page that has its script reloads");
    assert_eq!(passed[1], calm, "a page left or tried again reloads");
    let newer = json!({"said":[false, true],"reloads":1,"is_cut":true});
    assert_eq!(passed[2], newer, "two tries reload twice");
    assert_eq!(passed[3], "cut", "a stalled try is not told");
}

fn crossed(said: &Value) {
    let crossed = &said["crossed"];
    for (case, again, late) in [(0, 1, 0), (1, 0, 1)] {
        let found = &crossed[case];
        assert_eq!(found["old"], json!([100, 9, false, [7]]));
        assert_eq!(found["kept"], json!([200, 5, true, [1]]), "an old start");
        let asks = (&found["again"], &found["late"]);
        assert_eq!(asks, (&json!(again), &json!(late)), "not asked once");
        assert_eq!(found["is_whole"], true, "the whole history is not asked");
        assert_eq!(found["now"], json!([200, 5, false, [1, 2]]));
    }
    let same = &crossed[2];
    assert_eq!(same["again"], 0, "one start is asked twice");
    assert_eq!(same["kept"], same["old"], "a light answer hid the history");
}

fn lands(said: &Value) {
    let opened = &said["opened"];
    let links = json!(["#/solo///run%3A1", "#/solo"]);
    for case in 0..4 {
        let found = &opened[case];
        assert_eq!(found["first"], json!(["solo", "now", 0]), "not on Now");
        assert_eq!(found["inside"], found["first"], "a run asks for more");
        assert_eq!(found["outside"], found["first"], "closing asks for more");
        assert_eq!(found["light"], json!(["/api/start"]), "more is asked");
        assert_eq!(found["links"], links, "a run leaves the page it is on");
        assert_eq!(found["home"], json!(["solo", "home", 1]));
        assert_eq!(found["shown"], json!([false, 2]), "Home has no history");
        assert_eq!(found["back"], json!(["solo", "now", 1]), "asked twice");
    }
    assert_eq!(opened[4]["first"], json!(["solo", "home", 1]));
    let moved = json!(["#/solo/home", "", "", "#/solo/bugs/open", "", ""]);
    assert_eq!(said["moved"], moved, "an old address leads nowhere");
    let many = &opened[5];
    assert_eq!(many["first"], json!(["", "now", 2]), "the list is not full");
    let views = json!([
        ["home", 1, 1],
        ["bugs", 1, 1],
        ["home", 1, 1],
        ["invariants", 1, 1],
        ["now", 0, 1],
        ["now", 0, 0],
        ["now", 0, 1],
        ["now", 1, 1],
        ["now", 0, 0],
        ["now", 0, 0],
        ["now", 1, 1]
    ]);
    assert_eq!(said["views"], views, "a page asks for the wrong data");
}

fn follows(said: &Value) {
    let followed = &said["followed"];
    assert_eq!(followed.as_array().map(Vec::len), Some(5));
    let home = json!(["#/solo/home", "solo", "home", ""]);
    let bug = json!(["#/solo/home//bug%3A1", "solo", "home", "bug:1"]);
    for case in 0..3 {
        let [first, inside, outside] = [0, 1, 2].map(|at| &followed[case][at]);
        let area = json!(["#/solo/home//area%3Aa%2Fb", "solo", "home", "area:a/b"]);
        let start = if case == 2 { &area } else { &home };
        assert_eq!(first, start, "an old address is not Home");
        assert_eq!(inside, &bug, "a bug does not open from an old address");
        assert_eq!(outside, &home, "a bug does not close to Home");
    }
    for (case, name) in [(3, "performance"), (4, "code")] {
        let root = format!("#/{name}");
        let now = json!([root, name, "now", ""]);
        let bug = json!([format!("{root}///bug%3A1"), name, "now", "bug:1"]);
        let all = json!([now, bug, now]);
        assert_eq!(followed[case], all, "a project loses its name");
    }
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
    let clocks = json!({"is_server":true,"late":[0, 0, 0],"phone":0,"ahead":[5000, 5000]});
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
    agreed(&said);
    settled(&said);
    twins(&said["twins"]);
    Ok(())
}

fn agreed(said: &Value) {
    assert!(said.is_object());
    for (case, now, woken, chunks) in [
        ("busy", [1, 0, 1], [2, 0, 0], [1, 0]),
        ("ready", [0, 1, 1], [0, 2, 0], [1, 0]),
        ("parked", [0, 0, 2], [0, 2, 0], [0, 0]),
        ("mixed", [1, 0, 1], [2, 0, 0], [1, 0]),
    ] {
        let shown = &said[case]["shown"];
        for (at, seen, made) in [(0, now, 3), (1, now, 3), (2, woken, 6)] {
            let all = json!([seen, seen, seen, seen]);
            assert_eq!(shown[at]["all"], all, "{case} at {at}: the views differ");
            assert_eq!(shown[at]["made"], made, "{case} at {at}: made anew");
        }
        assert_eq!(shown[0]["chunks"], json!(chunks), "{case}: a wrong chunk");
        assert_eq!(shown[2]["chunks"], json!([2, 2]), "{case}: a wrong chunk");
    }
    for (case, seen) in [
        ("awake", [0, 2, 0]),
        ("stale", [2, 0, 0]),
        ("over", [2, 0, 0]),
    ] {
        let all = json!([seen, seen, seen, seen]);
        assert_eq!(
            said[case]["shown"][0]["all"], all,
            "{case}: the views differ"
        );
    }
}

fn settled(said: &Value) {
    assert!(said.is_object());
    for (case, resting, wakes) in [
        ("over", json!([]), &Value::Null),
        ("mixed", json!([2]), &said["busy"]["wakes"]),
    ] {
        let found = &said[case];
        assert_eq!(found["now"]["resting"], resting, "a settled bug rests");
        assert_eq!(found["later"]["resting"], json!([]), "it never wakes");
        assert_eq!(&found["wakes"], wakes, "a settled bug wakes the page");
        let stands = found["stands"].as_array();
        assert!(stands.is_some_and(|all| all.contains(&json!("stopped"))));
    }
}

fn twins(twins: &Value) {
    assert!(twins.is_object());
    for (at, seen, rests) in [
        (0, [0, 1, 1], [true, false]),
        (1, [0, 1, 1], [true, false]),
        (2, [0, 2, 0], [false, false]),
    ] {
        let shown = &twins["shown"][at];
        let all = json!([seen, seen, seen, seen]);
        assert_eq!(shown["all"], all, "one title for two bugs at {at}");
        let opened = json!([[1, rests[0]], [2, rests[1]]]);
        assert_eq!(shown["opened"], opened, "the wrong bug opens at {at}");
    }
}

fn marked() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    for (kind, same, after) in [
        ("approval", "a", 100),
        ("approval", "b", 900),
        ("bug", "c", 0),
        ("bug", "d", NEAR_MS),
        ("bug", "e", NEAR_MS + 1_000_003),
    ] {
        assert_eq!(repo.write(PARKED, (kind, same, after))?, 1);
    }
    let mut marks = vec![repo.line_mark()?];
    for sql in [
        "UPDATE line SET after_ms = 1000 - after_ms WHERE kind = 'approval'",
        "UPDATE line SET after_ms = 0 WHERE same = 'a'",
        "UPDATE line SET after_ms = 7 WHERE same = 'c'",
        "UPDATE line SET after_ms = 3600001020003 - after_ms WHERE same IN ('d', 'e')",
    ] {
        assert!(repo.write(sql, [])? > 0);
        marks.push(repo.line_mark()?);
        let [.., before, after] = &marks[..] else {
            unreachable!()
        };
        assert_ne!(before, after, "unseen: {sql}");
    }
    assert_eq!(marks.len(), 5);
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
    crossed(&said);
    lands(&said);
    follows(&said);
    waits(&said);
    Ok(())
}
