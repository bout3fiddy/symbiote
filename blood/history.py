import hashlib
import json
import sqlite3


def seed(db, head):
    base = dict(branch="main", head=head)
    outcomes = ("landed", "ready", "no_repair", "landed", "rejected", "interrupted")
    for number, end in enumerate(outcomes, 1):
        commit = head if end == "landed" else str(number) * 40
        branch = f"symbiote/{number}-{commit[:12]}"
        proposal = None
        if end in ("landed", "ready"):
            proposal = dict(title="Range", branch=branch, commit=commit)
        ticket = dict(id=number, base=base, target="unit.py", proposal=proposal)
        if number == 2:
            ticket["bug"] = 4
        trace = dict(version=1, run=ticket, runtime="python", advice=None, companions=[],
                     started_ms=number, finished_ms=number + 1, changed=["unit.py"],
                     title="Range", fingerprint=commit, outcome=end, feedback=None)
        meter = dict(model="a", input_tokens=8, output_tokens=2, estimated_nano_usd=123,
                     reported_usd=0.1, reason=None, checks=[], replays=[], guards={})
        stage = dict(action="hunt", started_ms=number, duration_ms=1, result="found", meter=meter)
        trace["stages"] = [stage]
        trace["prior_attempts"] = [dict(stage, result="error")]
        if number >= 4:
            repair = dict(stage, action="repair", result="proposed")
            trace["prior_attempts"].append(dict(repair, meter=dict(meter, model="first")))
            trace["stages"].append(dict(repair, meter=dict(meter, model="last")))
        claim = dict(title="Range", probe=f"assert answer() == {42 + number}")
        trace["fingerprint"] = hashlib.sha256(("unit.py\0" + claim["probe"]).encode()).hexdigest()
        candidate = dict(proof=dict(claim=claim), edit=dict(invariant="Stay in range"))
        proof = dict(run=ticket, candidate=candidate)
        db.execute("INSERT INTO trace(record, proof) VALUES (?, ?)",
                   (json.dumps(trace), json.dumps(proof)))
        if number == 2:
            approval = dict(base=head, branch=branch, commit=commit, tree=commit, tries=0,
                            failed=[], rechecked_after=0, phase="preparing",
                            left=dict(id=number, after_ms=0, cut_offs=0))
            db.execute("""
                INSERT INTO line(kind, words, body, same, added_by, run, tries, takes, after_ms)
                VALUES ('approval', 'Review', ?, 'approval', 'symbiote', 2, 2, 2, 10)
            """, (json.dumps(approval),))
            db.execute("INSERT INTO next(run, record) VALUES (2, '{}')")
            db.execute("INSERT INTO talk VALUES (2, 'repair', 'edit', '{}')")


def replay(root, pair, run, compare):
    head = run(root, "git", "rev-parse", "HEAD").decode().strip()
    path = root / ".git/symbiote/symbiote.db"
    with sqlite3.connect(path) as db:
        seed(db, head)
    compare(root, pair, "inspect", "1", "--json")
    compare(root, pair, "inspect", "2", "--evidence", "--json")
    compare(root, pair, "report", "--json")
    compare(root, pair, "inbox", "--json")
    compare(root, pair, "feedback", "3", "regressed", status=1)
    compare(root, pair, "feedback", "1", "regressed", "--json")
    compare(root, pair, "inspect", "1", "--evidence", "--json")
    compare(root, pair, "redo", "2", status=1)
    compare(root, pair, "redo", "1", status=1)
    compare(root, pair, "refuse", "1", "--because", "not a source", "--source-is-wrong", status=1)
    compare(root, pair, "done", "2", "--declined", "old claim", "--claim", "1", status=1)
    compare(root, pair, "done", "2", "--declined", "  ", "--claim", "2", status=1)
    compare(root, pair, "done", "2", "--merged", "123", "--claim", "2", status=1)
    with sqlite3.connect(path) as db, sqlite3.connect(":memory:") as before:
        db.backup(before)
        for option, answer in [("--merged", head), ("--declined", "Too broad")]:
            results = []
            for binary in pair:
                before.backup(db)
                args = ["done", "2", "--claim", "2", option, answer, "--json"]
                record = json.loads(run(root, binary, *args))
                after = json.loads(run(root, pair[0], "inspect", "2", "--evidence", "--json"))
                finished = after.pop("finished_ms")
                if not finished or after["delivery"]["outcome"] != record["outcome"]:
                    raise ValueError("unfinished delivery")
                if db.execute("SELECT run FROM next UNION SELECT run FROM talk").fetchall():
                    raise ValueError("unfinished work")
                rows = db.execute("SELECT id, state, outcome FROM line ORDER BY id").fetchall()
                results.append((record, after, rows))
            if results[0] != results[1]:
                raise ValueError(f"{option} changed the history differently")
            print("ok done", option, flush=True)
            compare(root, pair, *args, status=1)
        refusals(root, pair, run, db, before)
        before.backup(db)
        retest(root, pair, run, compare, db)


def refusals(root, pair, run, db, before):
    for row in range(1, 6):
        results = []
        for binary in pair:
            before.backup(db)
            db.execute("UPDATE line SET state='done', outcome='written' WHERE id=2")
            db.commit()
            args = ["refuse", str(row), "--because", "Changed requirement", "--json"]
            if row == 2:
                args.append("--source-is-wrong")
            result = json.loads(run(root, binary, *args))
            trace = json.loads(run(root, pair[0], "inspect", "2", "--json"))
            trace.pop("finished_ms")
            rows = db.execute("SELECT id, state, outcome FROM line ORDER BY id").fetchall()
            results.append((result, trace, rows))
        if results[0] != results[1]:
            raise ValueError(f"refusal of row {row} produced different results")
        print("ok refuse", row, flush=True)


def retest(root, pair, run, compare, db):
    (root / "unit.py").write_text("def answer(): return 43\n")
    (root / "test_unit.py").write_text("")
    run(root, "git", "add", "unit.py", "test_unit.py")
    run(root, "git", "-c", "user.name=Replay", "-c", "user.email=local@example.org",
        "commit", "-qm", "Landed")
    commit = run(root, "git", "rev-parse", "HEAD").decode().strip()
    db.execute("UPDATE run SET record=json_set(record, '$.run.proposal.commit', ?) WHERE id=1",
               (commit,))
    db.commit()
    (root / "policy").write_text('{"retain_regression":true}')
    run(root, pair[0], "policy", "--file", "policy")
    with sqlite3.connect(":memory:") as before:
        db.backup(before)
        rows = []
        for binary in pair:
            before.backup(db)
            row = json.loads(run(root, binary, "redo", "1", "--json"))
            if not row.pop("added_ms") or row["body"]["undo"]["commit"] != commit:
                raise ValueError("missing undo commit")
            rows.append(row)
        if rows[0] != rows[1]:
            raise ValueError("redo changed the reported bug")
    compare(root, pair, "redo", "1", "--json")
