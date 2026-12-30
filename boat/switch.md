# Switching a running service

On the first move, install the new binary and keep the existing serve script.
Run `sudo boat/enable.sh UNIT ...` for the project services created by the machine script.
Restart them once with `sudo systemctl restart UNIT ...`. Repeat the installation when
regenerating a unit or changing its arguments. The drop-in keeps the original command,
user, directory, resource limits and stop timeout. Keep `KillMode=none`,
`ExecStop=/bin/kill -TERM $MAINPID` and `Restart=on-failure`. The parent forwards TERM to
every version and waits for them. The serve script must end in `exec symbiote attach "$@"`
so the child PID matches the published status.

For subsequent compatible releases, keep the build and atomic binary rename. In the
deployment script's `swap` operation, replace the combined restart with

```sh
sudo systemctl reload "${units[@]}"
sudo systemctl restart symbiote-app
```

Record the release only after both commands succeed. Reload starts the installed binary
with the same arguments plus `--take-over`. It succeeds when that process owns the project
and has published its status. The previous binary can still be finishing work. If reload
fails, the parent keeps supervising every live child. If the project loses its controller,
the parent starts the installed binary without `--take-over`. Inspect the unit journal and
current status before retrying.

Review changes to the database schema, ledger, serialized values, leases and notices in
both directions. If either version cannot read and safely update what the other writes,
change the four-byte `SWITCH` in `crates/service/src/notice.rs` to a new version.
A missing or different version refuses takeover before asking the old controller to yield.
This check depends on the release author marking the break. For incompatible or uncertain
changes, record each service's `MainPID` and stop **all** project services and the dashboard.
With `KillMode=none`, `systemctl stop` can return early. Wait for those PIDs to exit before
replacing the binary. Start everything together after any migration. This applies to rollbacks.
