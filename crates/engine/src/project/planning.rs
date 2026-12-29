mod companions;
use super::*;
use crate::learning::{Focus, History, Quick};
use std::collections::BTreeMap;
use symbiote_core::standing::Seat;
use symbiote_core::{Action, Lens};

const MISSED_TESTS_MAX: usize = 3;
const REFUSAL_MS: u64 = 600_000;

#[derive(Default)]
struct Request<'a> {
    target: Option<&'a str>,
    lens: Lens,
    model: Option<&'a str>,
    pool: &'a [&'a str],
}

struct Planning<'a> {
    repo: &'a Repo,
    inventory: &'a Inventory,
    runtime: Runtime,
    history: History,
}

impl Repo {
    pub fn plan(&self, inventory: Inventory, runtime: Runtime) -> Result<Plan> {
        let plan = self.plan_inner(inventory, runtime, Request::default(), false)?;
        assert!(plan.hunter_model.is_none());
        assert_eq!(plan.recipe.runtime, runtime);
        Ok(plan)
    }

    pub(crate) fn plan_current(&self, inventory: Inventory, runtime: Runtime) -> Result<Plan> {
        let plan = self.plan_inner(inventory, runtime, Request::default(), true)?;
        assert!(plan.hunter_model.is_none());
        assert_eq!(plan.recipe.runtime, runtime);
        Ok(plan)
    }

    pub fn plan_for_target(
        &self,
        inventory: Inventory,
        runtime: Runtime,
        target: &str,
        lens: Option<Lens>,
        model: Option<&str>,
    ) -> Result<Plan> {
        let request = Request {
            target: Some(target),
            lens: lens.unwrap_or_default(),
            model,
            pool: &[],
        };
        let plan = self.plan_inner(inventory, runtime, request, false)?;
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
        ensure!(
            step.is_none() || run.run.bug.is_none(),
            "saved by another version"
        );
        let update = rows
            .iter()
            .find_map(|row| row.bug().ok()?.update.as_deref());
        let mut plan = if update.is_some() || step.is_some_and(|step| step.is_front()) {
            let mut plan = self.plan(inventory, runtime)?;
            plan.target.clone_from(target);
            update
                .into_iter()
                .for_each(|update| plan.for_update(update));
            plan
        } else {
            self.plan_for_target(inventory, runtime, target, run.lens, hunter)?
        };
        let is_so = self.rest_on(&mut plan, &rows)?;
        ensure!(is_so || run.run.bug.is_some(), "the document has changed");
        plan.take_back(run.run.undo.clone());
        claim.into_iter().for_each(|claim| plan.keep_to(claim));
        let told = self.told_probe(run.run.id)?;
        let is_own = |path: &String| plan.files.iter().all(|file| file.path != *path);
        if let Some(path) = told.filter(is_own) {
            plan.recipe.rename_probe(path);
        }
        assert_eq!(plan.target, run.run.target);
        assert_eq!(plan.undo, run.run.undo);
        Ok(plan)
    }

    pub(crate) fn plan_for_report(
        &self,
        inventory: Inventory,
        runtime: Runtime,
        (target, lens): (&str, Lens),
        pool: &[&str],
    ) -> Result<Plan> {
        assert!(inventory.choices.iter().any(|c| c.runtime == runtime));
        let request = Request {
            target: Some(target),
            lens,
            model: None,
            pool,
        };
        let plan = self.plan_inner(inventory, runtime, request, false)?;
        assert_eq!(plan.target, target);
        assert_eq!(plan.hunter_model.is_some(), !pool.is_empty());
        let hunter = plan.hunter_model.as_deref();
        assert!(hunter.is_none_or(|hunter| pool.contains(&hunter)));
        Ok(plan)
    }

    fn plan_inner(
        &self,
        inventory: Inventory,
        runtime: Runtime,
        request: Request<'_>,
        is_current: bool,
    ) -> Result<Plan> {
        ensure!(
            inventory.choices.iter().any(|c| c.runtime == runtime),
            "runtime outside discovered choices"
        );
        let planning = Planning {
            repo: self,
            history: self.history(
                &inventory.guidance,
                0.0,
                is_current.then_some(&inventory.base),
            )?,
            inventory: &inventory,
            runtime,
        };
        let targets: Vec<_> = inventory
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
        let mut plan = planning.finish(&targets, request)?;
        plan.config = (inventory.config, inventory.package);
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
        Ok(plan)
    }
}

impl Planning<'_> {
    fn finish(self, targets: &[&File], request: Request<'_>) -> Result<Plan> {
        let Request { lens, pool, .. } = request;
        let (runtime, standings) = (self.runtime, &self.history.standings);
        let (base, guidance) = (&self.inventory.base, &self.inventory.guidance);
        let (files, config) = (&self.inventory.files, &self.inventory.config);
        let is_asked = |file: &&&File| request.target.is_none_or(|path| file.path == path);
        let target = targets.iter().find(is_asked);
        let target = target.context("target not eligible at revision")?;
        let primary = &target.path;
        let hunter = match request.model {
            None if !pool.is_empty() => standings.pick(Action::Hunt, Seat::Trial, pool, &[]),
            known => known,
        };
        let signal = self.history.signals.get(primary).cloned();
        let mut advice = guidance.explain(primary, signal.unwrap_or_default());
        let companions = self.companions(primary, targets, &mut advice);
        let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        let recipe = config.recipe(runtime, primary, &self.inventory.package, &paths)?;
        let guards = self.repo.guards(&self.history, &[primary], runtime, base)?;
        let focus = Focus {
            primary,
            lens,
            guards: &guards,
        };
        self.repo
            .populate_episodic(&self.history, base, focus, &mut advice);
        let editable = targets.iter().map(|f| (f.path.clone(), f.mode.clone()));
        let editable = editable.collect();
        let context = context_paths(files, guidance, config, runtime);
        let own = self.inventory.own_test(&recipe, primary);
        let hardening = self.hardening(&editable, own.as_ref())?;
        assert!(editable.contains_key(primary) && companions.len() < guidance.max_files);
        Ok(Plan {
            project: self.repo.project(),
            change_diff: excerpt(self.repo, &base.head, primary),
            area_focus: guidance.area_focus(primary),
            kept_test: self.kept_test(own, &hardening, &recipe),
            editable,
            hardening,
            mutation_verify: guidance.mutation_verify.clone(),
            after: guidance.after.clone(),
            max_files: guidance.max_files,
            missed_tests: self.missed_tests(&context, &recipe),
            context,
            blocked: self.history.blocked,
            proposals_only: guidance.proposals_only,
            guards,
            advice,
            companions,
            base: base.clone(),
            bytes: self.inventory.bytes,
            targets: targets.len(),
            recipe,
            target: primary.clone(),
            lens,
            hunter_model: hunter.map(str::to_owned),
            standings: self.history.standings,
            economy: self.history.economy,
            mode: target.mode.clone(),
            undo: None,
            basis: None,
            overruled: Vec::new(),
            closed: BTreeSet::new(),
            installed: None,
            update: None,
            documents: self.inventory.documents(),
            config: Default::default(),
            files: Vec::new(),
        })
    }

    fn missed_tests(&self, context: &[String], recipe: &Recipe) -> Vec<String> {
        let refusals = &self.history.refusals;
        let refused = |path: &String| refusals.iter().filter(|r| r.contains(path)).count();
        let tests = context.iter().filter(|path| self.runtime.is_test(path));
        let earned_ms = |quick: &Quick| (quick.caught + 1).saturating_mul(REFUSAL_MS);
        let quick = self.history.quick.iter();
        let spent = quick.filter(|(_, quick)| quick.ms > earned_ms(quick));
        let command = |path: &String| recipe.test_command(path, None);
        let spent: Vec<_> = spent.filter_map(|(path, _)| command(path)).collect();
        let is_spent = |path: &String| command(path).is_some_and(|own| spent.contains(&own));
        let missed = tests.filter(|path| refused(path) > 0 && !is_spent(path));
        let mut missed: Vec<_> = missed.cloned().collect();
        missed.sort_by_cached_key(|path| std::cmp::Reverse(refused(path)));
        missed.truncate(MISSED_TESTS_MAX);
        assert!(missed.len() <= MISSED_TESTS_MAX);
        assert!(missed.is_empty() || !refusals.is_empty());
        missed
    }

    fn kept_test(
        &self,
        own: Option<String>,
        hardening: &BTreeMap<String, String>,
        recipe: &Recipe,
    ) -> Result<String, &'static str> {
        let is_run = |path: &String| recipe.test_command(path, Some("name")).is_some();
        assert!(own.as_ref().is_none_or(is_run));
        assert!(hardening.len() <= self.inventory.files.len() + 1);
        match own {
            _ if !self.inventory.guidance.retain_regression => Err("the policy asks for none"),
            None => Err("this runtime can't run one test by its name"),
            Some(path) if hardening.contains_key(&path) => Ok(path),
            Some(path) => {
                let near = |other: &&String| {
                    let both = other.bytes().zip(path.bytes());
                    both.take_while(|(one, two)| one == two).count()
                };
                let open = hardening.keys().filter(|other| is_run(other));
                let nearest = open.max_by_key(near).cloned();
                nearest.ok_or("no test file here may be changed")
            }
        }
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
        let runtime = self.runtime;
        let is_free =
            |path: &&String| there.as_deref() == Some("") && guidance.takes_checks(runtime, path);
        let new = own.filter(is_free);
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

fn excerpt(repo: &Repo, head: &str, path: &str) -> Option<String> {
    assert!(matches!(head.len(), 40 | 64));
    let log = [
        "log",
        "-n8",
        "-p",
        "--no-textconv",
        "--no-ext-diff",
        "--diff-filter=M",
        "--format=%s",
    ];
    let diff = repo.git(&[&log[..], &[head, "--", path]].concat()).ok()?;
    let diff = clipped(diff.trim(), CHANGE_DIFF_BYTES_MAX);
    assert!(diff.len() <= CHANGE_DIFF_BYTES_MAX);
    (!diff.is_empty()).then(|| diff.to_owned())
}
