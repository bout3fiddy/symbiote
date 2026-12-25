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
WRONG = """kind <> 'files' AND outcome IS 'declined' AND (body ->> '$.formula' IS NOT NULL OR NOT
    EXISTS (SELECT 1 FROM line AS files WHERE files.parent = line.id
        AND files.outcome = 'declined'))"""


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


def written(run, model, rows, right):
    begun, over = run["started_ms"] // 1000, (run["finished_ms"] or 0) // 1000
    own = [
        (row in right, is_wrong)
        for row, parent, writer, added, is_wrong in rows
        if (parent, writer) == (run["run"].get("row"), model) and begun <= added <= over
    ]
    is_right, is_wrong = max(own, default=(False, False))
    return "landed" if is_right else "refused" if is_wrong else "kept"


def results(run, fixed, rows, right):
    stages, bug = run["stages"], run["run"].get("bug")
    is_back = run.get("feedback") in ("regressed", "false-positive")
    end = "fixed" if run["outcome"] == "landed" and not is_back else run["outcome"]
    is_fixed = end == "fixed" or bug in fixed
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
            is_empty = result == "no_valid_edit"
            word = drafted([] if is_empty else stages[at + 1 :], end, is_fixed)
            yield step, meter["model"], "refused" if is_empty and word == "kept" else word, None
        elif step in STEPS[:4] and at == 0:
            word = "landed" if end == "fixed" else ended(end, is_fixed)
            if step != "hunt":
                word = written(run, meter["model"], rows, right)
            yield step, meter["model"], "nothing" if result == "no_finding" else word, None


def main(path, first=0, last=2**62):
    db = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    runs = [json.loads(run) for (run,) in db.execute("SELECT record FROM trace ORDER BY id")]
    is_good = lambda run: run.get("feedback") not in ("regressed", "false-positive")
    fixed = {run["run"].get("bug") for run in runs if run["outcome"] == "landed" and is_good(run)}
    fixed.discard(None)
    select = f"SELECT id, parent, added_by, added_ms / 1000, {WRONG} FROM line ORDER BY id DESC"
    rows, right = db.execute(select).fetchall(), set(fixed)
    for row, parent, *_ in rows:
        right |= {parent} if row in right else set()
    count, usd, whys = collections.Counter(), collections.Counter(), collections.Counter()
    for run in runs:
        if not int(first) <= run["run"]["id"] <= int(last):
            continue
        for step, model, word, why in results(run, fixed, rows, right):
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
