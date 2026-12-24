use super::*;
use symbiote_core::Severity::{self, Critical, High, Low};
use symbiote_core::line::{Kind, Waiting, due_again, line_up};
use symbiote_engine::line::{
    AGENT, Behaviour, Body, Bug, Document, Draft, Files, Formula, Invariant, Place, Progress, Row,
    SYMBIOTE, done, put_back, take, withdraw, write,
};

const PROMISE: &str = "The total is the sum of the parts";

pub(super) fn replay() -> Result<()> {
    in_order();
    seated();
    rested();
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    assert!(repo.rows(None, None)?.is_empty());
    assert!(repo.offered(0)?.is_empty());
    assert!(!repo.state_dir.exists(), "a look at the line left a file");
    let files = grown(&repo)?;
    worked(&repo, files)?;
    replaced(&repo, files)?;
    carried(&repo)?;
    returned(&repo)?;
    refused(&repo)
}

fn waiting(id: u64, kind: Kind) -> Waiting {
    assert!(id > 0);
    Waiting {
        id,
        kind,
        run: None,
        tries: 0,
        is_reported: false,
        is_wide: false,
        harm: None,
    }
}

fn ids(rows: Vec<Waiting>, taken: &[Kind]) -> Vec<u64> {
    let count = rows.len();
    let ids: Vec<_> = line_up(rows, taken).iter().map(|row| row.id).collect();
    assert!(ids.len() <= count);
    ids
}

fn in_order() {
    let steps = [
        Kind::Files,
        Kind::Project,
        Kind::Behaviour,
        Kind::Invariant,
        Kind::Bug,
        Kind::Proof,
        Kind::Fix,
        Kind::Approval,
    ];
    let rows = (1..).zip(steps).map(|(id, kind)| waiting(id, kind));
    assert_eq!(ids(rows.collect(), &[]), [8, 7, 6, 5, 3, 2, 1, 4]);
    let bug = |id, tries, is_reported, harm: Option<Severity>| Waiting {
        tries,
        is_reported,
        harm,
        ..waiting(id, Kind::Bug)
    };
    let bugs = vec![
        bug(1, 0, false, None),
        bug(2, 1, false, Some(High)),
        bug(3, 0, false, Some(Low)),
        bug(5, 0, false, Some(High)),
        bug(4, 0, false, Some(High)),
        bug(6, 2, false, Some(Critical)),
        bug(7, 1, true, None),
        bug(8, 0, true, None),
    ];
    assert_eq!(ids(bugs, &[]), [8, 7, 1, 6, 4, 5, 2, 3]);
}

fn seated() {
    for (kind, seats) in [
        (Kind::Project, 4),
        (Kind::Behaviour, 2),
        (Kind::Invariant, 2),
        (Kind::Files, 4),
        (Kind::Proof, 4),
        (Kind::Fix, 2),
        (Kind::Approval, 1),
    ] {
        let offered = |busy| ids(vec![waiting(1, kind)], &vec![kind; busy]).len();
        assert_eq!(offered(seats - 1), 1, "{kind:?} rests too early");
        assert_eq!(offered(seats), 0, "{kind:?} at {seats}");
    }
    for (kind, next, count) in [
        (Kind::Project, Kind::Behaviour, 200),
        (Kind::Behaviour, Kind::Invariant, 1000),
        (Kind::Invariant, Kind::Files, 12),
    ] {
        for (count, is_resting) in [(count - 1, false), (count, true)] {
            let rows = (2..).take(count).map(|id| waiting(id, next));
            let rows = ids(rows.chain([waiting(1, kind)]).collect(), &[]);
            assert_eq!(!rows.contains(&1), is_resting, "{kind:?} at {count}");
        }
    }
    use Kind::{Approval, Behaviour, Bug, Files, Fix, Invariant, Project, Proof};
    let front = [&[Behaviour; 2][..], &[Project; 4]].concat();
    let quiet = [&front[..], &[Files; 4]].concat();
    let busy = [&[Approval, Fix, Fix, Proof, Bug], &front[..5]].concat();
    let costly = [&[Project][..], &[Files; 4], &[Invariant; 2]].concat();
    for (counts, expected) in [
        ([5, 5, 5, 30, 0, 0, 0, 0], quiet),
        ([5, 5, 5, 30, 1, 1, 2, 3], busy),
        ([0, 0, 0, 0, 12, 0, 0, 0], vec![Bug; 10]),
        ([1, 0, 5, 15, 0, 0, 0, 0], costly),
        (
            [0, 0, 0, 30, 0, 0, 0, 3],
            [&[Approval][..], &[Files; 4]].concat(),
        ),
    ] {
        let kinds = [
            Project, Behaviour, Invariant, Files, Bug, Proof, Fix, Approval,
        ];
        let rows = kinds.iter().zip(counts);
        let rows = rows.flat_map(|(kind, count)| vec![*kind; count]);
        let mut rows: Vec<_> = (1..)
            .zip(rows)
            .map(|(id, kind)| waiting(id, kind))
            .collect();
        let mut taken = vec![];
        while taken.len() < 10
            && let Some(first) = line_up(rows.clone(), &taken).first()
        {
            taken.push(first.kind);
            rows.retain(|row| row.id != first.id);
        }
        assert_eq!(taken, expected, "{counts:?}");
    }
}

fn rested() {
    let due = [0, 1, 2, 3, 4, u32::MAX].map(|tries| due_again(tries, 5));
    let [first, second] = [600_005, 2_400_005].map(Some);
    assert_eq!(due, [first, first, second, None, None, None]);
}

fn draft(parent: Option<u64>, words: &str, body: Body) -> Draft {
    assert_ne!(parent, Some(0));
    Draft {
        parent,
        words: words.into(),
        body,
        added_by: SYMBIOTE.into(),
        run: None,
    }
}

fn document(part: u32) -> Draft {
    let document = Document {
        path: "README.md".into(),
        oid: "a".repeat(40),
        part,
    };
    draft(None, "README.md, as it stands", Body::Project(document))
}

fn behaviour(parent: Option<u64>, words: &str) -> Draft {
    let behaviour = Behaviour {
        source: "README.md".into(),
        quote: PROMISE.into(),
    };
    draft(parent, words, Body::Behaviour(behaviour))
}

fn bug(words: &str) -> Draft {
    draft(None, words, Body::Bug(Bug::default()))
}

fn grown(repo: &Repo) -> Result<u64> {
    let first = repo.add_row(&document(0))?;
    assert_eq!(
        repo.add_row(&document(0))?,
        first,
        "one version is two rows"
    );
    assert_ne!(repo.add_row(&document(1))?, first, "two parts are one row");
    let promise = Draft {
        added_by: AGENT.into(),
        ..behaviour(Some(first), PROMISE)
    };
    let promise = repo.add_row(&promise)?;
    let again = behaviour(None, &format!(" {}\n", PROMISE.to_uppercase()));
    assert_eq!(repo.add_row(&again)?, promise, "one promise is two rows");
    let invariant = |name: Option<&str>| {
        let formula = name.map(|name| Formula {
            file: "total.tla".into(),
            name: name.into(),
            definition: String::new(),
        });
        let invariant = Invariant {
            formula,
            harm: High,
            spans: vec![],
        };
        repo.add_row(&draft(Some(promise), PROMISE, Body::Invariant(invariant)))
    };
    let (named, invariant) = (invariant(Some("Total"))?, invariant(None)?);
    assert_ne!(named, invariant, "a formula was lost");
    let places = |files: &[(&str, &str)]| {
        let place = |(path, oid): &(&str, &str)| Place {
            path: (*path).into(),
            oid: (*oid).into(),
            why: "it adds them up".into(),
        };
        let files = Files {
            how: "it adds the parts up".into(),
            files: files.iter().map(place).collect(),
        };
        draft(Some(invariant), PROMISE, Body::Files(files))
    };
    let (one, two) = (("one.ts", "a"), ("two.ts", "a"));
    let files = repo.add_row(&places(&[one, two]))?;
    assert_eq!(repo.add_row(&places(&[two, one]))?, files);
    for other in [places(&[one]), places(&[one, ("two.ts", "b")])] {
        assert_ne!(repo.add_row(&other)?, files, "{other:?}");
    }
    for count in [0, 13] {
        assert!(repo.add_row(&places(&vec![one; count])).is_err());
    }
    let above = repo.above(files)?;
    let above: Vec<_> = above.iter().map(|row| row.id).collect();
    assert_eq!(above, [files, invariant, promise, first]);
    let offered = repo.offered(0)?;
    let row = offered.iter().find(|row| row.id == files);
    let row = row.context("the files are not offered")?;
    assert_eq!((row.is_reported, row.harm), (true, Some(High)));
    let row = offered.iter().find(|row| row.id == first);
    assert!(!row.context("the document is not offered")?.is_reported);
    assert_eq!(repo.rows(Some(Kind::Files), None)?.len(), 3);
    let older = repo.rows(None, Some(named))?;
    assert_eq!(older[0].id, promise);
    Ok(files)
}

fn row(repo: &Repo, id: u64) -> Result<Row> {
    let row = repo.above(id)?.swap_remove(0);
    assert_eq!(row.id, id);
    Ok(row)
}

fn worked(repo: &Repo, id: u64) -> Result<()> {
    let line = repo.store();
    for run in 1..=4 {
        keep(repo, &json!({"run":{"id":run}}))?;
        let now = 1000 * run;
        let is_offered =
            |now| -> Result<bool> { Ok(repo.offered(now)?.iter().any(|row| row.id == id)) };
        if run > 1 {
            assert!(!is_offered(now - 1)?, "offered too early");
            let early = line.change(|db| take(db, id, run, now - 1));
            assert!(early.is_err(), "taken too early");
        }
        assert!(is_offered(now)?);
        let taken = line.change(|db| take(db, id, run, now))?;
        assert_eq!(
            (taken.state, u64::from(taken.tries)),
            (Progress::Taken, run)
        );
        assert!(!is_offered(u64::MAX >> 1)?, "offered while taken");
        assert!(line.change(|db| take(db, id, run, now)).is_err());
        line.change(|db| put_back(db, &taken, now + 1000))?;
        assert_eq!(
            (row(repo, id)?.state, row(repo, id)?.run),
            (Progress::Waiting, Some(run))
        );
    }
    let resting = row(repo, id)?;
    assert_eq!(repo.add_row(&again(&resting, "a model"))?, id);
    assert_eq!(row(repo, id)?, resting, "a model woke a resting row");
    assert_eq!(repo.add_row(&again(&resting, AGENT))?, id);
    assert_eq!(row(repo, id)?.after_ms, 0, "asked for in vain");
    Ok(())
}

fn again(row: &Row, added_by: &str) -> Draft {
    assert!(!added_by.is_empty());
    Draft {
        parent: row.parent,
        words: row.words.clone(),
        body: row.body.clone(),
        added_by: added_by.into(),
        run: row.run,
    }
}

fn replaced(repo: &Repo, id: u64) -> Result<()> {
    let line = repo.store();
    let late = line.change(|db| take(db, id, 1, 0))?;
    line.change(|db| put_back(db, &late, 0))?;
    for run in [2, 1] {
        let next = line.change(|db| take(db, id, run, 0))?;
        let refused = [
            line.change(|db| done(db, &late, Outcome::Refuted)),
            line.change(|db| put_back(db, &late, 9)),
            line.change(|db| withdraw(db, id, Outcome::Stale)),
        ];
        assert!(
            refused.iter().all(Result::is_err),
            "a late worker was heard"
        );
        assert_eq!(row(repo, id)?, next, "a late worker changed the row");
        line.change(|db| put_back(db, &next, 0))?;
    }
    let last = line.change(|db| take(db, id, 2, 0))?;
    line.change(|db| done(db, &last, Outcome::Refuted))?;
    assert_eq!(row(repo, id)?.outcome, Some(Outcome::Refuted));
    assert!(line.change(|db| withdraw(db, id, Outcome::Stale)).is_err());
    Ok(())
}

fn approval(phase: &Value) -> Result<Body> {
    assert!(phase.is_string() || phase.is_object());
    let oid = "a".repeat(40);
    let body = json!({
        "policy": null, "base": oid, "branch": "symbiote/3-a", "commit": oid, "tree": oid,
        "proven_on": null, "rechecked_after": 0, "verified_tree": null, "refused": null,
        "tries": 0, "failed": [], "own": null, "phase": phase,
    });
    let body = json!({"kind": "approval", "body": body});
    Ok(serde_json::from_value(body)?)
}

fn carried(repo: &Repo) -> Result<()> {
    let line = repo.store();
    let born = draft(None, "it keeps the limit", approval(&json!("preparing"))?);
    assert!(repo.add_row(&born).is_err(), "approved without a run");
    let born = Draft {
        run: Some(3),
        ..born
    };
    let id = repo.add_row(&born)?;
    assert_eq!(row(repo, id)?.run, Some(3), "born without its run");
    assert_eq!(repo.add_row(&born)?, id, "one run is approved twice");
    line.change(|db| put_back(db, &take(db, id, 3, 9)?, 0))?;
    let first = line.change(|db| take(db, id, 3, 9))?;
    let mut held = first.clone();
    held.body = approval(&json!({"checking": "b".repeat(40)}))?;
    line.change(|db| write(db, &held, None))?;
    assert_eq!(row(repo, id)?, held, "a write under a claim lost the row");
    line.change(|db| write(db, &held, Some(5)))?;
    let given = row(repo, id)?;
    assert_eq!((given.state, given.tries), (Progress::Waiting, 0));
    assert_eq!((given.after_ms, &given.body), (5, &held.body));
    for nr in [1, 2] {
        assert_eq!(repo.add_row(&again(&given, AGENT))?, id);
        let next = line.change(|db| take(db, id, 3, 0))?;
        assert_eq!((next.tries, &next.body), (nr, &held.body));
        assert_eq!(next.takes, first.takes + nr, "a claim came twice");
        let late = [
            line.change(|db| write(db, &first, None)),
            line.change(|db| write(db, &first, Some(9))),
            line.change(|db| put_back(db, &first, 9)),
            line.change(|db| done(db, &first, Outcome::Landed)),
        ];
        assert!(late.iter().all(Result::is_err), "a late worker was heard");
        assert_eq!(row(repo, id)?, next, "a late worker changed the row");
        line.change(|db| put_back(db, &next, 0))?;
    }
    let mut last = line.change(|db| take(db, id, 3, 9))?;
    last.body = Body::Bug(Bug::default());
    let refused = line.change(|db| write(db, &last, None));
    assert!(refused.is_err(), "an approval became a bug");
    line.change(|db| done(db, &last, Outcome::Landed))
}

fn returned(repo: &Repo) -> Result<()> {
    let line = repo.store();
    for (added, outcome, is_back) in [
        (bug("the total is wrong"), Outcome::Landed, true),
        (behaviour(None, "it keeps order"), Outcome::Stale, true),
        (behaviour(None, "it stops"), Outcome::NoFinding, false),
    ] {
        let first = repo.add_row(&added)?;
        let taken = line.change(|db| take(db, first, 4, 0))?;
        assert_eq!(repo.add_row(&added)?, first, "two rows at once");
        line.change(|db| done(db, &taken, outcome))?;
        assert!(line.change(|db| done(db, &taken, outcome)).is_err());
        assert_eq!(repo.add_row(&added)? != first, is_back, "{outcome:?}");
    }
    let dropped = repo.add_row(&bug("nobody works on it"))?;
    line.change(|db| withdraw(db, dropped, Outcome::Declined))?;
    assert_eq!(row(repo, dropped)?.outcome, Some(Outcome::Declined));
    Ok(())
}

fn refused(repo: &Repo) -> Result<()> {
    let count = repo.rows(None, None)?.len();
    for words in ["", " \n\t", &"é".repeat(2001)] {
        assert!(repo.add_row(&bug(words)).is_err(), "took {words:?}");
    }
    let long = "é".repeat(2000);
    let long = repo.add_row(&bug(&long))?;
    let echo = draft(Some(long), &"é".repeat(2000), Body::Bug(Bug::default()));
    assert_eq!(repo.add_row(&echo)?, long, "a bug below itself");
    let orphan = behaviour(Some(1 << 40), "it has no parent");
    assert!(repo.add_row(&orphan).is_err());
    assert!(repo.above(1 << 40).is_err());
    let odd = "INSERT INTO line (kind, words, body, same, added_by, state)
        VALUES ('bug', 'x', '{}', 'x', 'agent', ?1)";
    for state in ["taken", "done", "lost"] {
        assert!(repo.write(odd, [state]).is_err(), "took a row {state}");
    }
    assert_eq!(repo.rows(None, None)?.len(), count + 1);
    Ok(())
}
