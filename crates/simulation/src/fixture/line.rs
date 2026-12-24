use super::*;
use symbiote_core::Severity::{self, Critical, High, Low};
use symbiote_core::line::{Kind, Waiting, line_up};
use symbiote_engine::line::{
    AGENT, Behaviour, Body, Bug, Document, Draft, Files, Invariant, Place, Progress, SYMBIOTE,
    done, put_back, take,
};

const PROMISE: &str = "The total is the sum of the parts";

pub(super) fn replay() -> Result<()> {
    in_order();
    seated();
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    assert!(repo.rows(None, None)?.is_empty());
    assert!(repo.offered(0)?.is_empty());
    assert!(!repo.state_dir.exists(), "a look at the line left a file");
    let files = grown(&repo)?;
    worked(&repo, files)?;
    returned(&repo)?;
    refused(&repo)
}

fn waiting(id: u64, kind: Kind) -> Waiting {
    assert!(id > 0);
    Waiting {
        id,
        kind,
        tries: 0,
        is_reported: false,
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
    assert_eq!(ids(rows.collect(), &[]), [8, 7, 6, 5, 4, 3, 2, 1]);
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
    assert_eq!(ids(bugs, &[]), [8, 7, 6, 4, 5, 2, 3, 1]);
}

fn seated() {
    for (kind, seats) in [
        (Kind::Project, 2),
        (Kind::Behaviour, 2),
        (Kind::Invariant, 2),
        (Kind::Files, 10),
        (Kind::Bug, 10),
    ] {
        let offered = |busy| ids(vec![waiting(1, kind)], &vec![kind; busy]).len();
        assert_eq!(offered(seats - 1), 1, "{kind:?} rests too early");
        assert_eq!(offered(seats) == 0, seats == 2, "{kind:?} at {seats}");
    }
    for (count, is_resting) in [(39, false), (40, true)] {
        let files = (2..).take(count).map(|id| waiting(id, Kind::Files));
        let rows: Vec<_> = files.chain([waiting(1, Kind::Invariant)]).collect();
        let first = ids(rows, &[])[0];
        assert_eq!(first != 1, is_resting, "find with {count} files waiting");
    }
}

fn draft(parent: Option<u64>, words: &str, body: Body) -> Draft {
    assert_ne!(parent, Some(0));
    Draft {
        parent,
        words: words.into(),
        body,
        added_by: SYMBIOTE.into(),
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
    let invariant = Invariant {
        formula: None,
        harm: High,
    };
    let invariant = draft(Some(promise), PROMISE, Body::Invariant(invariant));
    let invariant = repo.add_row(&invariant)?;
    let places = |oids: &[&str]| {
        let place = |oid: &&str| Place {
            path: format!("{oid}.ts"),
            oid: (*oid).into(),
            why: "it adds them up".into(),
        };
        let files = Files {
            how: "it adds the parts up".into(),
            files: oids.iter().map(place).collect(),
        };
        draft(Some(invariant), PROMISE, Body::Files(files))
    };
    let files = repo.add_row(&places(&["a", "b"]))?;
    assert_eq!(repo.add_row(&places(&["b", "a"]))?, files);
    assert_ne!(repo.add_row(&places(&["a", "c"]))?, files, "a changed file");
    for count in [0, 13] {
        assert!(repo.add_row(&places(&vec!["a"; count])).is_err());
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
    assert_eq!(repo.rows(Some(Kind::Files), None)?.len(), 2);
    let older = repo.rows(None, Some(invariant))?;
    assert_eq!(older[0].id, promise);
    Ok(files)
}

fn worked(repo: &Repo, id: u64) -> Result<()> {
    for run in 1..=3 {
        keep(repo, &json!({"run":{"id":run}}))?;
        let line = repo.store();
        let row = line.change(|db| take(db, id, run))?;
        assert_eq!((row.state, u64::from(row.tries)), (Progress::Taken, run));
        assert!(repo.offered(u64::MAX >> 1)?.iter().all(|row| row.id != id));
        assert!(line.change(|db| take(db, id, run)).is_err(), "taken twice");
        let is_waiting = line.change(|db| put_back(db, id, 1000 * run))?;
        assert_eq!(is_waiting, run < 3, "after {run} tries");
        let is_offered =
            |now| -> Result<bool> { Ok(repo.offered(now)?.iter().any(|row| row.id == id)) };
        assert!(!is_offered(1000 * run - 1)?, "taken again too early");
        assert_eq!(is_offered(1000 * run)?, is_waiting);
    }
    let row = repo.above(id)?.swap_remove(0);
    assert_eq!(row.outcome, Some(Outcome::Interrupted));
    assert_eq!((row.state, row.run), (Progress::Done, Some(3)));
    Ok(())
}

fn returned(repo: &Repo) -> Result<()> {
    keep(repo, &json!({"run":{"id":4}}))?;
    let line = repo.store();
    for (added, outcome, is_back) in [
        (bug("the total is wrong"), Outcome::Landed, true),
        (behaviour(None, "it keeps order"), Outcome::Stale, true),
        (behaviour(None, "it stops"), Outcome::NoFinding, false),
    ] {
        let first = repo.add_row(&added)?;
        assert!(line.change(|db| done(db, first, outcome)).is_err());
        line.change(|db| take(db, first, 4))?;
        assert_eq!(repo.add_row(&added)?, first, "two rows at once");
        line.change(|db| done(db, first, outcome))?;
        assert!(line.change(|db| put_back(db, first, 0)).is_err());
        assert_eq!(repo.add_row(&added)? != first, is_back, "{outcome:?}");
    }
    Ok(())
}

fn refused(repo: &Repo) -> Result<()> {
    let count = repo.rows(None, None)?.len();
    for words in ["", " \n\t", &"é".repeat(2001)] {
        assert!(repo.add_row(&bug(words)).is_err(), "took {words:?}");
    }
    repo.add_row(&bug(&"é".repeat(2000)))?;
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
