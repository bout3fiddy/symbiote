import collections
import json
import sqlite3
import sys

USAGE = "quality.py <symbiote.db> [first run] [last run]"
WORDS = ("landed", "kept", "corrected", "refused", "nothing")
STEPS = ("read", "derive", "find", "hunt", "judge", "repair", "review")
SIDE_WORK = {"judge": "repair", "repair": "review"}
OVER = ("refuted", "unproven", "duplicate", "rejected", "declined", "no_repair", "landed")
NO = ("duplicate", "invalid_probe")
ROWS = """SELECT line.id, line.parent, CASE WHEN line.added_by IN ('agent', 'symbiote') THEN NULL
        WHEN line.kind = 'behaviour' AND up.kind = 'project' THEN 'read'
        WHEN line.kind = 'invariant' THEN 'derive' WHEN line.kind = 'files' THEN 'find'
        WHEN hunt.id > 0 AND coalesce(line.outcome, '') NOT IN ('interrupted', 'stale')
            THEN 'hunt' END,
    line.added_by, line.added_ms, CASE
        WHEN line.kind = 'invariant' AND line.outcome = 'disputed' THEN 'kept'
        WHEN line.kind = 'bug' THEN iif(line.outcome IN ('refuted', 'unproven', 'duplicate',
            'rejected', 'declined', 'no_repair', 'landed'), 'refused', NULL)
        WHEN line.body ->> '$.wrong' <> '' AND line.id IN (SELECT files.parent FROM trace
            JOIN line AS bug ON bug.id = trace.record ->> '$.run.bug'
            JOIN line AS files ON files.id = bug.parent
            WHERE trace.record ->> '$.outcome' = 'disputed') THEN 'landed'
        WHEN line.body ->> '$.wrong' <> '' OR line.kind <> 'files' AND line.outcome = 'declined'
            THEN 'refused' END
    FROM line LEFT JOIN line AS up ON up.id = line.parent
    LEFT JOIN run AS hunt ON hunt.id = line.body ->> '$.hunt'
        AND hunt.record ->> '$.run.bug' IS NOT line.id
    ORDER BY line.id DESC"""


def ended(end, is_fixed):
    if is_fixed:
        return "corrected"
    return "refused" if end in OVER else "kept"


def drafted(later, end, is_fixed):
    after = [stage["action"] for stage in later]
    own = later[: after.index("repair")] if "repair" in after else later
    checks = [stage["result"] for stage in own if stage["action"] in ("verify", "review")]
    if "approved" in checks:
        return "landed" if end == "fixed" else ended(end, is_fixed)
    is_judged = any(check in ("rejected", "checks_failed", "probe_failed") for check in checks)
    is_mended = is_fixed or any(stage["result"] == "approved" for stage in later)
    return "corrected" if is_mended else "refused" if is_judged else "kept"


def voted(vote, panel, step, end, is_fixed):
    if vote != (panel == "approved"):
        return "corrected"
    if not vote:
        return "kept"
    is_right = is_fixed if step == "judge" else end == "fixed"
    return "landed" if is_right else "refused" if end in OVER else "kept"


def results(run, fixed):
    stages, bug = run["stages"], run["run"].get("bug")
    is_back = run.get("feedback") in ("regressed", "false-positive")
    end = "fixed" if run["outcome"] == "landed" and not is_back else run["outcome"]
    is_fixed = end == "fixed" or bug in fixed
    is_listed = not bug and "found" in [s["result"] for s in stages if s["action"] == "hunt"]
    for at, stage in enumerate(stages):
        step, result, meter = stage["action"], stage["result"], stage["meter"]
        if result in ("error", "interrupted", "pending"):
            continue
        if step in ("judge", "review"):
            for call in meter.get("calls") or []:
                if call.get("reason") in ("approved", "rejected") and call.get("input_tokens"):
                    vote = call["reason"] == "approved"
                    why = None if vote or result in ("approved", "rejected") else result
                    yield step, call["model"], voted(vote, result, step, end, is_fixed), why
        elif step == "repair":
            later = [s["meter"].get("model") for s in stages[at + 1 :] if s["action"] == step]
            if meter["model"] in later:
                continue
            is_empty = result == "no_valid_edit"
            word = drafted([] if is_empty else stages[at + 1 :], end, is_fixed)
            yield step, meter["model"], "refused" if is_empty and word == "kept" else word, None
        elif step in STEPS[:4] and at == 0 and not is_listed:
            word = "landed" if end == "fixed" else ended(end, is_fixed)
            if step == "hunt" or result == "no_finding":
                yield step, meter["model"], "nothing" if result == "no_finding" else word, None


def main(path, first=0, last=2**62):
    db = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    runs = [json.loads(run) for (run,) in db.execute("SELECT record FROM trace ORDER BY id")]
    is_good = lambda run: run.get("feedback") not in ("regressed", "false-positive")
    fixed = {run["run"].get("bug") for run in runs if run["outcome"] == "landed" and is_good(run)}
    fixed.discard(None)
    count, usd, whys = collections.Counter(), collections.Counter(), collections.Counter()
    runs = [run for run in runs if int(first) <= run["run"]["id"] <= int(last)]
    begun = min((run["started_ms"] for run in runs), default=0)
    over = max((run["finished_ms"] or 2**62 for run in runs), default=0)
    right = set(fixed)
    for row, parent, step, model, added_ms, end in db.execute(ROWS):
        right |= {parent} if row in right else set()
        word = "landed" if row in fixed else end or ("landed" if row in right else "kept")
        if step and begun // 1000 <= added_ms // 1000 <= over // 1000:
            count.update([(step, model, word), (step, "all", word)])
    for run in runs:
        for step, model, word, why in results(run, fixed):
            for model in (model or "unknown", "all"):
                count[step, model, word] += 1
                whys.update([(step, model, why)])
        for stage in run["stages"] + run["prior_attempts"]:
            for call in stage["meter"].get("calls") or [stage["meter"]]:
                step = stage["action"]
                if call.get("reason") == "discarded":
                    step = SIDE_WORK.get(step, step)
                for model in (call.get("model"), "all"):
                    usd[step, model] += (call.get("estimated_nano_usd") or 0) / 1e9
    heads = "".join(f"{word:>12}" for word in WORDS)
    heads += f"{'$ each':>9}{'$ per landed':>14}"
    print(f"{'step':7}{'model':28}{'results':>7}{heads}", *(f"{why:>15}" for why in NO))
    for step in STEPS:
        models = {model for (at, model, _) in count if at == step}
        total = lambda model: sum(count[step, model, word] for word in WORDS)
        for model in sorted(sorted(models), key=total, reverse=True):
            all_of, landed = total(model), count[step, model, "landed"]
            counts = [count[step, model, word] for word in WORDS]
            shares = "".join(f"{one:7}{one / all_of:5.0%}" for one in counts)
            spent = usd[step, model]
            line = f"{step:7}{model.split('/')[-1]:28}{all_of:7}{shares}{spent / all_of:9.3f}"
            line += f"{spent / landed:14.3f}" if landed else f"{'-':>14}"
            print(line, *(f"{whys[step, model, why]:15}" for why in NO))


if __name__ == "__main__":
    main(*sys.argv[1:]) if len(sys.argv) > 1 else sys.exit(USAGE)
