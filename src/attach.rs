use super::{Access, Attach, connect, preview, service};
use anyhow::{Result, ensure};

pub(super) fn run(args: Attach, json: bool) -> Result<()> {
    let access = if args.dry_run {
        Access::Preview
    } else {
        Access::Attach
    };
    let connection = connect(&args.project.path, access)?;
    let repo = &connection.repo;
    if args.dry_run {
        return preview(repo, args.runtime, json);
    }
    let automatic = repo.automatic()?;
    ensure!(
        automatic || !args.github,
        "set automatic in the GitHub policy, or leave out --github to queue the fixes"
    );
    ensure!(
        !(automatic && args.auto_land),
        "configured GitHub delivery conflicts with local landing"
    );
    let _lease = repo.lease()?;
    service::run(repo, &args, json)
}
