mod companions;
mod ranking;
use super::changes::Changes;
use super::*;
use crate::{
    State,
    learning::{Focus, History},
};
use std::collections::BTreeMap;
use symbiote_core::Lens;

const MISSED_TESTS_MAX: usize = 3;

type Forced<'a> = (&'a str, Option<Lens>, Option<&'a str>);

struct Request<'a> {
    runtime: Runtime,
    previous: &'a str,
    position: usize,
    pool: &'a [&'a str],
    now_ms: u64,
    forced: Option<Forced<'a>>,
}

struct Planning<'a> {
    repo: &'a Repo,
    inventory: &'a Inventory,
    request: Request<'a>,
    state: State,
    working: Vec<crate::Working>,
    history: History,
    changes: Changes,
}

struct Selection {
    cursor: usize,
    lens: Lens,
    hunter_model: Option<String>,
    changes: Vec<String>,
    changes_break: Vec<String>,
}
impl Repo {
    pub fn plan_for_target(
        &self,
        inventory: Inventory,
        runtime: Runtime,
        target: &str,
        lens: Option<symbiote_core::Lens>,
        model: Option<&str>,
    ) -> Result<Plan> {
        let plan = self.plan_inner(
            inventory,
            Request {
                runtime,
                previous: "",
                position: 0,
                pool: &[],
                now_ms: crate::now_ms()?,
                forced: Some((target, lens, model)),
            },
        )?;
        assert_eq!(plan.target, target);
        assert_eq!(plan.recipe.runtime, runtime);
        Ok(plan)
    }

    pub(crate) fn plan_for_run(
        &self,
        inventory: Inventory,
        run: &crate::Trace,
        claim: Option<&symbiote_core::Claim>,
        hunter: Option<&str>,
    ) -> Result<Plan> {
        let runtime = run.runtime.context("missing runtime")?;
        let target = &run.run.target;
        let row = run.run.bug.or(run.run.row);
        let rows = row.map(|row| self.above(row)).transpose()?;
        let rows = rows.unwrap_or_default();
        let step = rows.first().and_then(|row| row.step());
        let mut plan = if step.is_some_and(|step| step.is_front()) {
            let mut plan = self.plan(inventory, runtime, "", 0)?;
            plan.target.clone_from(target);
            plan
        } else {
            self.plan_for_target(inventory, runtime, target, run.lens, hunter)?
        };
        let is_so = self.rest_on(&mut plan, &rows)?;
        ensure!(is_so || run.run.bug.is_some(), "the document has changed");
        plan.take_back(run.run.undo.clone());
        plan.report = self.report_on(run.run.bug)?;
        claim.into_iter().for_each(|claim| plan.keep_to(claim));
        assert_eq!(plan.target, run.run.target);
        assert_eq!(plan.undo, run.run.undo);
        Ok(plan)
    }

    pub(crate) fn plan_for_report(
        &self,
        inventory: Inventory,
        runtime: Runtime,
        target: &str,
        pool: &[&str],
    ) -> Result<Plan> {
        assert!(inventory.choices.iter().any(|c| c.runtime == runtime));
        let plan = self.plan_inner(
            inventory,
            Request {
                runtime,
                previous: "",
                position: 0,
                pool,
                now_ms: crate::now_ms()?,
                forced: Some((target, Some(Lens::Break), None)),
            },
        )?;
        assert_eq!(plan.target, target);
        assert_eq!(plan.hunter_model.is_some(), !pool.is_empty());
        let hunter = plan.hunter_model.as_deref();
        assert!(hunter.is_none_or(|hunter| pool.contains(&hunter)));
        Ok(plan)
    }

    pub fn plan_with_hunters(
        &self,
        inventory: Inventory,
        runtime: Runtime,
        previous: &str,
        position: usize,
        pool: &[&str],
        now_ms: u64,
    ) -> Result<Plan> {
        let plan = self.plan_inner(
            inventory,
            Request {
                runtime,
                previous,
                position,
                pool,
                now_ms,
                forced: None,
            },
        )?;
        assert_eq!(plan.recipe.runtime, runtime);
        assert!(plan.cursor < plan.targets);
        Ok(plan)
    }

    fn plan_inner(&self, inventory: Inventory, request: Request<'_>) -> Result<Plan> {
        let runtime = request.runtime;
        ensure!(
            inventory.choices.iter().any(|c| c.runtime == runtime),
            "runtime outside discovered choices"
        );
        let state = self.state()?;
        let history = self.history(&inventory.guidance)?;
        let changes = Changes::load(
            self,
            &state,
            &history,
            &inventory,
            runtime,
            request.previous,
        )?;
        let forced = request.forced;
        let planning = Planning {
            repo: self,
            inventory: &inventory,
            request,
            state,
            working: self.working()?,
            history,
            changes,
        };
        let mut targets: Vec<_> = inventory
            .files
            .iter()
            .filter(|file| {
                source(file)
                    && inventory.config.accepts(runtime, &file.path)
                    && inventory.guidance.selected(&file.path)
            })
            .collect();
        ensure!(!targets.is_empty(), "no eligible sources at HEAD");
        assert!(targets.len() <= inventory.files.len());
        let selection = planning.select(&mut targets)?;
        let mut plan = planning.finish(&targets, selection)?;
        plan.files = inventory.files;
        assert_eq!(plan.recipe.runtime, runtime);
        assert_eq!(plan.base, inventory.base);
        assert!(plan.targets <= plan.files.len());
        assert!(plan.files.iter().any(|f| f.path == plan.target));
        assert_eq!(plan.editable.get(&plan.target), Some(&plan.mode));
        assert!(
            plan.hardening
                .keys()
                .all(|p| !plan.editable.contains_key(p))
        );
        assert!(
            plan.companions
                .iter()
                .all(|c| plan.editable.get(&c.path) == Some(&c.mode))
        );
        assert!(plan.changes.iter().all(|p| plan.editable.contains_key(p)));
        assert!(
            plan.changes_break
                .iter()
                .all(|p| plan.editable.contains_key(p))
        );
        if let Some((target, lens, model)) = forced {
            assert_eq!(plan.target, target);
            assert!(lens.is_none_or(|l| l == plan.lens));
            assert!(model.is_none() || plan.hunter_model.as_deref() == model);
        }
        Ok(plan)
    }
}

impl Planning<'_> {
    fn advice(&self, path: &str) -> Advice {
        assert!(!path.is_empty());
        self.inventory.guidance.explain(
            path,
            self.history.signals.get(path).cloned().unwrap_or_default(),
            self.changes.changed.contains(path) || self.changes.changed_break.contains(path),
        )
    }

    fn finish(self, targets: &[&File], selection: Selection) -> Result<Plan> {
        let cursor = selection.cursor;
        let lens = selection.lens;
        let runtime = self.request.runtime;
        let base = &self.inventory.base;
        let guidance = &self.inventory.guidance;
        let files = &self.inventory.files;
        let config = &self.inventory.config;
        assert!(cursor < targets.len());
        let target = targets[cursor];
        let primary = &target.path;
        let mut advice = self.advice(primary);
        let companions = self.companions(primary, targets, &mut advice);
        let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        let recipe = config.recipe(runtime, primary, &self.inventory.package, &paths)?;
        let guards = self.repo.guards(&self.history, primary, runtime, base)?;
        let focus = Focus {
            primary,
            lens,
            guards: &guards,
        };
        self.repo
            .populate_episodic(&self.history, base, focus, &mut advice);
        let change_diff = Changes::excerpt(self.repo, &base.head, primary);
        let editable = targets
            .iter()
            .map(|f| (f.path.clone(), f.mode.clone()))
            .collect();
        let context = context_paths(files, guidance, config, runtime);
        let missed_tests = self.missed_tests(&context);
        let own = self.inventory.own_test(&recipe, primary);
        let hardening = self.hardening(&editable, own.as_ref())?;
        assert!(editable.contains_key(primary));
        assert!(companions.len() < guidance.max_files);
        Ok(Plan {
            changes: selection.changes,
            changes_break: selection.changes_break,
            removed_checks: self.changes.removed_checks,
            change_diff,
            area_focus: guidance.area_focus(primary),
            kept_test: own.filter(|path| hardening.contains_key(path)),
            editable,
            hardening,
            mutation_verify: guidance.mutation_verify.clone(),
            max_files: guidance.max_files,
            missed_tests,
            context,
            blocked: self.history.blocked,
            proposals_only: guidance.proposals_only,
            guards,
            advice,
            companions,
            base: base.clone(),
            cursor,
            bytes: self.inventory.bytes,
            targets: targets.len(),
            recipe,
            target: primary.clone(),
            lens,
            hunter_model: selection.hunter_model,
            standings: self.history.standings,
            mode: target.mode.clone(),
            undo: None,
            report: None,
            basis: None,
            documents: self.inventory.documents(),
            files: Vec::new(),
        })
    }

    fn missed_tests(&self, context: &[String]) -> Vec<String> {
        let named = |path: &&String| {
            let refusals = &self.history.refusals;
            self.request.runtime.is_test(path) && refusals.iter().any(|r| r.contains(*path))
        };
        let missed = context.iter().filter(named).take(MISSED_TESTS_MAX);
        let missed: Vec<String> = missed.cloned().collect();
        assert!(missed.len() <= MISSED_TESTS_MAX);
        assert!(missed.is_empty() || !self.history.refusals.is_empty());
        missed
    }

    fn hardening(
        &self,
        editable: &BTreeMap<String, String>,
        own: Option<&String>,
    ) -> Result<BTreeMap<String, String>> {
        let Inventory {
            files, guidance, ..
        } = self.inventory;
        let head = &self.inventory.base.head;
        let there = |path: &String| self.repo.git(&["ls-tree", head, "--", path]);
        let there = own.map(there).transpose()?;
        let new = own.filter(|_| there.as_deref() == Some(""));
        let runtime = self.request.runtime;
        let tests: BTreeMap<_, _> = files
            .iter()
            .filter(|f| {
                f.bytes <= SOURCE_BYTES_MAX
                    && !f.path.split('/').any(|p| p.starts_with('.'))
                    && !editable.contains_key(&f.path)
                    && guidance.takes_checks(runtime, &f.path)
            })
            .map(|f| (f.path.clone(), f.mode.clone()))
            .chain(new.map(|path| (path.clone(), "100644".into())))
            .collect();
        assert!(tests.len() + editable.len() <= files.len() + usize::from(new.is_some()));
        assert!(tests.keys().all(|path| !editable.contains_key(path)));
        Ok(tests)
    }
}
