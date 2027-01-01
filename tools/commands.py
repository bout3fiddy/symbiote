import argparse
import bisect
import collections
import json
import re
import subprocess
import sys
import time

STARTED = "39f53479d3a045ac8e11786248231fbf"
SCOPE = r"copy-([a-z0-9-]{1,64})[.]\d+[.]scope"
END = re.compile(f"({SCOPE}) peak_bytes=([0-9]+) exit=([0-9]+)")
LIMIT = 500000


def journal(start, end, fields, *matches):
    cmd = ["journalctl", "--no-pager", "-q", "-o", "json", "--output-fields=" + fields,
           "--since=@" + str(start), "--until=@" + str(end), *matches]
    with subprocess.Popen(cmd, stdout=subprocess.PIPE) as proc:
        for index, line in enumerate(proc.stdout):
            if index >= LIMIT:
                proc.kill()
                raise SystemExit("too many journal entries, use a shorter window")
            yield json.loads(line)
        if proc.wait():
            raise SystemExit("journalctl failed")


def events(entries, stage):
    calls = []
    following = {}
    for entry in entries:
        text = entry.get("MESSAGE")
        if not isinstance(text, str) or len(text) > 1024:
            continue
        link = re.fullmatch(r"tool-next-v1 (\d{1,20}) (\d{1,20})", text)
        if link:
            request, at = map(int, link.groups())
            following[request] = min(at, following.get(request, at))
        elif text.startswith("tool-v1 "):
            try:
                item = json.loads(text[8:])
            except ValueError:
                continue
            if isinstance(item, dict) and (stage == "all" or item.get("stage") == stage):
                calls.append(item)
    return calls, following


def scopes(start, end):
    starts = collections.defaultdict(list)
    peaks = {}
    for row in journal(start, end, "UNIT", "_PID=1", "MESSAGE_ID=" + STARTED):
        unit = row.get("UNIT", "")
        match = re.fullmatch(SCOPE, unit) if isinstance(unit, str) else None
        if match:
            starts[match[1]].append((int(row["__REALTIME_TIMESTAMP"]) // 1000, unit))
    for row in journal(start, end, "MESSAGE", "_UID=0", "SYSLOG_IDENTIFIER=copy"):
        message = row.get("MESSAGE")
        match = END.fullmatch(message) if isinstance(message, str) else None
        if match:
            peaks[match[1]] = (int(match[3]), int(match[4]))
    for group in starts.values():
        group.sort()
    return starts, peaks


def measure(item, following, starts, peaks):
    at, wall = item["at"], item["wall"]
    reply = item["reply"]
    resumed = following.get(item["request"])
    gap = resumed - reply if resumed and reply and resumed >= reply else None
    run = startup = peak = None
    if at is not None:
        group = starts.get(item["copy"], [])
        i = bisect.bisect_left(group, (at,))
        j = bisect.bisect_left(group, (at + wall + 1,))
        if j == i + 1:
            began, unit = group[i]
            startup = item["open"] + began - at
            run = wall - (began - at)
            memory, status = peaks.get(unit, (None, None))
            if status == item["exit"]:
                peak = memory
    return dict(item, gap_ms=gap, run_ms=run, startup_ms=startup, peak_bytes=peak,
                queue_ms=item["queue"], total_ms=wall + item["open"])


def report(rows):
    groups = collections.defaultdict(list)
    for row in rows:
        groups[row["stage"], row["name"]].append(row)
    summary = []
    for (stage, name), group in groups.items():
        def seconds(key):
            return round(sum(r[key] or 0 for r in group) / 1000, 3)
        peak = max((r["peak_bytes"] or 0 for r in group), default=0)
        summary.append(dict(stage=stage, name=name, calls=len(group),
                            total_s=seconds("total_ms"), run_s=seconds("run_ms"),
                            startup_s=seconds("startup_ms"), queue_s=seconds("queue_ms"),
                            peak_mib=round(peak / 1048576, 1) if peak else None,
                            missing_peak=sum(r["peak_bytes"] is None for r in group),
                            unsplit=sum(r["run_ms"] is None for r in group),
                            failures=sum(r["exit"] != 0 for r in group)))
    return sorted(summary, key=lambda x: -x["total_s"])


def main():
    parser = argparse.ArgumentParser(description="Rank agent commands by elapsed time")
    parser.add_argument("unit", help="systemd service name, including .service")
    parser.add_argument("--stage", default="repair", help="stage or all")
    parser.add_argument("--hours", type=int, default=24, choices=range(1, 25))
    parser.add_argument("--long", action="store_true", help="reply gaps over 30 seconds")
    parser.add_argument("--rows", action="store_true", help="one JSON object per command")
    args = parser.parse_args()
    end = int(time.time())
    start = end - args.hours * 3600
    logs = journal(start, end, "MESSAGE", "_SYSTEMD_UNIT=" + args.unit,
                   "--grep=^tool-(next-)?v1 ")
    calls, following = events(logs, args.stage)
    if not calls:
        raise SystemExit("no command records, check service name, deployment and journal access")
    starts, peaks = scopes(start - 1800, end)
    rows = [measure(c, following, starts, peaks) for c in calls]
    unknown = sum(r["gap_ms"] is None for r in rows)
    if args.long:
        rows = [r for r in rows if (r["gap_ms"] or 0) > 30000]
    print(f"{len(rows)}/{len(calls)} commands selected, {unknown} without next gap",
          file=sys.stderr)
    for row in rows if args.rows else report(rows):
        print(json.dumps(row, separators=(",", ":")))


if __name__ == "__main__":
    main()
