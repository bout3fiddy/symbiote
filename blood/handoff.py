import hashlib
import json
import sqlite3


def digest(text):
    return hashlib.sha256(text.encode()).hexdigest()


def meter(model=None, **changes):
    reading = dict(model=model, input_tokens=None, output_tokens=None, reported_usd=None,
                   reason=None, checks=[], replays=[], guards={})
    reading.update(changes)
    return reading


def proposal(root, run, base):
    current = root / "unit.py"
    current.write_text("def answer(): return 43\n")
    run(root, "git", "add", "unit.py")
    run(root, "git", "-c", "user.name=Replay", "-c", "user.email=local@example.org",
        "commit", "-qm", "Correct the answer")
    commit = run(root, "git", "rev-parse", "HEAD").decode().strip()
    branch = f"symbiote/1-{commit[:12]}"
    run(root, "git", "branch", branch)
    run(root, "git", "switch", "-q", "--detach", base)
    run(root, "git", "branch", "-f", "main", base)
    run(root, "git", "switch", "-q", "main")
    return dict(title="Correct the answer", branch=branch, commit=commit)


def seed(db, head, revision):
    ticket = dict(id=1, base=dict(branch="main", head=head), target="unit.py", proposal=revision)
    claim = dict(title="Wrong answer", probe="assert answer() == 43")
    failure = "42 != 43"
    candidate = dict(proof=dict(claim=claim, failure=failure), edit=dict(edits=[]))
    actions = [
        ("hunt", "found", meter("finder")),
        ("prove", "reproduced", meter(replays=["assertion:" + digest(failure)] * 3)),
        ("judge", "approved", meter(calls=[meter("judge", reason="approved")])),
        ("repair", "proposed", meter("author")),
        ("verify", "passed", meter(replays=["pass"] * 3, checks=[
            dict(phase="check", index=0, code=0, duration_ms=1)])),
        ("review", "approved", meter(calls=[
            meter("first", reason="approved"), meter("second", reason="approved")])),
        ("publish", "completed", meter()),
    ]
    stages = [dict(action=a, result=r, meter=m, started_ms=i+1, duration_ms=1)
              for i, (a, r, m) in enumerate(actions)]
    evidence = [ticket, candidate, "python", ["unit.py"], stages]
    seal = digest(json.dumps(evidence, sort_keys=True, separators=(",", ":")))
    trace = dict(version=1, run=ticket, runtime="python", advice=None, companions=[],
                 started_ms=1, finished_ms=8, changed=["unit.py"], title=claim["title"],
                 fingerprint=digest("unit.py\0" + claim["probe"]), outcome="ready", feedback=None,
                 stages=stages, prior_attempts=[], seal=seal)
    db.execute("INSERT INTO trace(record, proof) VALUES (?, ?)",
               (json.dumps(trace), json.dumps(dict(run=ticket, candidate=candidate))))
    approval = dict(base=head, branch=revision["branch"], commit=revision["commit"],
                    tree=head, tries=0, failed=[], rechecked_after=0, phase="preparing",
                    left=dict(id=1, after_ms=0, cut_offs=0))
    db.execute("""
        INSERT INTO line(kind, words, body, same, added_by, run)
        VALUES ('approval', 'Review', ?, 'approval', 'symbiote', 1)
    """, (json.dumps(approval),))


def replay(root, pair, run, compare):
    head = run(root, "git", "rev-parse", "HEAD").decode().strip()
    revision = proposal(root, run, head)
    path = root / ".git/symbiote/symbiote.db"
    with sqlite3.connect(path) as db, sqlite3.connect(":memory:") as original:
        db.backup(original)
        seed(db, head, revision)
        db.commit()
        compare(root, pair, "inspect", "1", "--evidence", "--json")
        compare(root, pair, "review", "1", "--json")
        with sqlite3.connect(":memory:") as ready:
            db.backup(ready)
            results = []
            for binary in pair:
                ready.backup(db)
                first = json.loads(run(root, binary, "next", "--json"))
                second = json.loads(run(root, binary, "next", "--json"))
                if first["fix"]["claim"] != 1 or second["fix"] is not None:
                    raise ValueError("two active claims")
                results.append((first, second))
            if results[0] != results[1]:
                raise ValueError("mismatched fix or instructions")
            print("ok next and exclusive claim", flush=True)
            errors = []
            for binary in pair:
                ready.backup(db)
                db.execute("UPDATE run SET proof = json_set(proof, '$.candidate.edit', null)")
                db.commit()
                errors.append(run(root, binary, "next", status=1))
            if errors[0] != errors[1] or b"changed evidence" not in errors[0]:
                raise ValueError(errors)
            print("ok changed evidence", flush=True)
            ready.backup(db)
            landing(root, pair, run, compare, head, revision, db, ready)
        original.backup(db)


def landing(root, pair, run, compare, head, revision, db, ready):
    compare(root, pair, "land", "1", status=1)
    policy = root / ".git/symbiote/policy.json"
    old = policy.read_bytes()
    policy.write_bytes(b"{}")
    compare(root, pair, "review", "1", "--json")
    dirty = root / "untracked"
    dirty.touch()
    compare(root, pair, "land", "1", status=1)
    dirty.unlink()
    results = []
    for binary in pair:
        ready.backup(db)
        result = json.loads(run(root, binary, "land", "1", "--json"))
        tip = run(root, "git", "rev-parse", "HEAD").decode().strip()
        if tip != revision["commit"] or result["outcome"] != "landed":
            raise ValueError("fast-forward failed")
        trace = json.loads(run(root, pair[0], "inspect", "1", "--json"))
        if not trace.pop("finished_ms"):
            raise ValueError("missing finish time")
        state = db.execute("SELECT id,state,outcome,takes,tries FROM line ORDER BY id").fetchall()
        results.append((result, trace, state))
        run(root, "git", "switch", "-q", "--detach", head)
        run(root, "git", "branch", "-f", "main", head)
        run(root, "git", "switch", "-q", "main")
    if results[0] != results[1]:
        raise ValueError("disagreement after fast-forward")
    policy.write_bytes(old)
    print("ok land and resulting history", flush=True)
