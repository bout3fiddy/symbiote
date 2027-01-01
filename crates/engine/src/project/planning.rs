mod companions;
use super::*;
use crate::learning::{Focus, History, MISSED_TESTS_MAX, Quick};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use symbiote_core::standing::{Seat, Standings};
use symbiote_core::{Action, Lens};

const REFUSAL_MS: u64 = 600_000;

#[derive(Default)]
pub(crate) struct Request<'a> {
    pub(crate) target: Option<&'a str>,
    pub(crate) lens: Lens,
    pub(crate) model: Option<&'a str>,
    pub(crate) pool: &'a [&'a str],
}

impl<'a> Request<'a> {
    fn hunter(&self, standings: &Standings) -> Option<&'a str> {
        match self.model {
            None if !self.pool.is_empty() => {
                standings.pick(Action::Hunt, Seat::Trial, self.pool, &[])
            }
            known => known,
        }
    }
}

pub(crate) struct Planning<'a> {
    repo: &'a Repo,
    pub(crate) inventory: Inventory,
    pub(crate) runtime: Runtime,
    is_current: bool,
    history: OnceCell<History>,
    general: OnceCell<Plan>,
    busy: [OnceCell<BTreeSet<String>>; 2],
}

fn once<T>(cell: &OnceCell<T>, make: impl FnOnce() -> Result<T>) -> Result<&T> {
    if cell.get().is_none() {
        assert!(cell.set(make()?).is_ok());
    }
    assert!(cell.get().is_some());
    Ok(cell.get().expect("just made"))
}

impl Repo {
    pub fn plan(&self, inventory: Inventory, runtime: Runtime) -> Result<Plan> {
        let plan = Planning::new(self, inventory, runtime, false)?.plan(Request::default())?;
        assert!(plan.hunter_model.is_none());
        assert_eq!(plan.recipe.runtime, runtime);
        Ok(plan)
    }

    pub(crate) fn plan_current(&self, inventory: Inventory, runtime: Runtime) -> Result<Plan> {
        let plan = Planning::new(self, inventory, runtime, true)?.plan(Request::default())?;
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
        let plan = Planning::new(self, inventory, runtime, false)?.plan(request)?;
        assert_eq!(plan.target, target);
        assert_eq!(plan.recipe.runtime, runtime);
        Ok(plan)
    }

    pub(crate) fn plan_for_run(
        &self,
        mut inventory: Inventory,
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
            if let Some(path) = claim.and_then(|claim| claim.existing.as_deref()) {
                ensure!(inventory.guidance.readable(path), "changed test scope");
            }
            let added = |path: &&String| {
                inventory.is_test_path(runtime, path)
                    && inventory.files.iter().all(|file| file.path != **path)
            };
            inventory.new_test = run.changed.iter().find(added).cloned();
            self.plan_for_target(inventory, runtime, target, run.lens, hunter)?
        };
        let is_so = self.rest_on(&mut plan, &rows)?;
        ensure!(is_so || run.run.bug.is_some(), "the document has changed");
        plan.take_back(run.run.undo.clone());
        claim.into_iter().for_each(|claim| plan.keep_to(claim));
        self.restore_probe(&mut plan.recipe, run.run.id, &plan.files)?;
        assert_eq!(plan.target, run.run.target);
        assert_eq!(plan.undo, run.run.undo);
        Ok(plan)
    }

    fn restore_probe(&self, recipe: &mut Recipe, run: u64, files: &[File]) -> Result<()> {
        let folder = Path::new(&recipe.probe_path).parent();
        let is_own = |path: &String| {
            Path::new(path).parent() == folder && files.iter().all(|file| file.path != *path)
        };
        if let Some(path) = self.told_probe(run)?.filter(is_own) {
            ensure!(safe_path(&path), "invalid saved probe path");
            recipe.rename_probe(path);
        }
        assert!(!recipe.probe_command.is_empty());
        assert!(!recipe.probe_path.is_empty());
        Ok(())
    }

    pub(crate) fn can_join(
        &self,
        plan: &Plan,
        target: &str,
        run: u64,
        claim: &symbiote_core::Claim,
    ) -> Result<bool> {
        assert!(run > 0);
        assert!(plan.editable.contains_key(&plan.target));
        if !plan.editable.contains_key(target) {
            return Ok(false);
        }
        let recipe = self.listed_recipe(plan, target, run)?;
        let probe = &recipe.probe_path;
        if plan.occupied(probe) || plan.hardening.contains_key(probe) {
            return Ok(false);
        }
        if let Some(path) = &claim.existing {
            let test = recipe.test_command(path, Some(&claim.title));
            if plan.kept_test.is_ok()
                || !plan.context.contains(path)
                || test.is_none()
                || test != plan.recipe.test_command(path, Some(&claim.title))
            {
                return Ok(false);
            }
            let blob = format!("{}:{path}", plan.base.head);
            let bytes = self.bytes(&["cat-file", "blob", &blob], vec![], crate::PROBE_BYTES_MAX)?;
            return Ok(bytes == claim.probe.as_bytes());
        }
        if !plan.retain_regression || target == plan.target && plan.kept_test.is_ok() {
            return Ok(true);
        }
        let inventory = self.discover_base(plan.base.clone(), Some(recipe.runtime))?;
        let own = inventory.own_test(&recipe, target);
        let other = Planning::new(self, inventory, recipe.runtime, false)?;
        let access = other.inventory.access(recipe.runtime);
        let paths = other.hardening(access, own.as_ref())?;
        Ok(other.kept_test(own, &paths, &recipe).is_ok() == plan.kept_test.is_ok())
    }

    pub(crate) fn listed_recipe(&self, plan: &Plan, target: &str, run: u64) -> Result<Recipe> {
        ensure!(plan.editable.contains_key(target), "missing probe target");
        let mut recipe = plan.beside(Some(target))?;
        self.restore_probe(&mut recipe, run, &plan.files)?;
        assert_eq!(recipe.runtime, plan.recipe.runtime);
        assert_ne!(recipe.probe_path, target);
        Ok(recipe)
    }
}

impl<'a> Planning<'a> {
    pub(crate) fn new(
        repo: &'a Repo,
        inventory: Inventory,
        runtime: Runtime,
        is_current: bool,
    ) -> Result<Self> {
        ensure!(
            inventory.choices.iter().any(|c| c.runtime == runtime),
            "runtime outside discovered choices"
        );
        let planning = Self {
            repo,
            inventory,
            runtime,
            is_current,
            history: OnceCell::new(),
            general: OnceCell::new(),
            busy: Default::default(),
        };
        let mut files = planning.inventory.files.iter();
        let has_target = files.any(|file| planning.is_target(file));
        ensure!(has_target, "no eligible sources at HEAD");
        assert!(!planning.inventory.files.is_empty());
        assert!(planning.history.get().is_none());
        Ok(planning)
    }

    fn is_target(&self, file: &File) -> bool {
        let Inventory {
            config, guidance, ..
        } = &self.inventory;
        assert!(!file.path.is_empty());
        assert!(!file.mode.is_empty());
        source(file) && config.accepts(self.runtime, &file.path) && guidance.selected(&file.path)
    }

    pub(crate) fn is_editable(&self, path: &str) -> bool {
        assert!(!path.is_empty());
        assert!(!path.starts_with('/'));
        let mut files = self.inventory.files.iter();
        files.any(|file| file.path == path && self.is_target(file))
    }

    pub(crate) fn history(&self) -> Result<&History> {
        let Inventory { base, guidance, .. } = &self.inventory;
        assert!(matches!(base.head.len(), 40 | 64));
        assert!(!base.branch.is_empty());
        let current = self.is_current.then_some(base);
        once(&self.history, || {
            self.repo.history(guidance, Default::default(), current)
        })
    }

    pub(crate) fn general(&self) -> Result<&Plan> {
        let plan = once(&self.general, || self.plan(Request::default()))?;
        assert!(plan.hunter_model.is_none());
        assert!(plan.basis.is_none() && plan.update.is_none());
        Ok(plan)
    }

    pub(crate) fn busy(&self, is_asked: bool) -> Result<&BTreeSet<String>> {
        let head = &self.inventory.base.head;
        let busy = once(&self.busy[usize::from(is_asked)], || {
            self.repo.held_files((Action::Hunt, is_asked), head)
        })?;
        assert!(self.is_current);
        assert!(busy.iter().all(|path| !path.is_empty()));
        Ok(busy)
    }

    pub(crate) fn plan(&self, request: Request<'_>) -> Result<Plan> {
        let inventory = &self.inventory;
        let targets = inventory.files.iter().filter(|file| self.is_target(file));
        let targets: Vec<_> = targets.collect();
        assert!(!targets.is_empty());
        let mut plan = self.finish(&targets, request)?;
        plan.config = (inventory.config.clone(), inventory.package.clone());
        plan.files.clone_from(&inventory.files);
        plan.stand_ins.clone_from(&inventory.stand_ins);
        assert_eq!(plan.recipe.runtime, self.runtime);
        assert_eq!(plan.base, inventory.base);
        assert!(plan.companions.len() < plan.max_files);
        assert!(plan.targets <= plan.files.len());
        assert!(plan.files.iter().any(|f| f.path == plan.target));
        assert!(
            plan.editable
                .keys()
                .all(|p| plan.repairable.contains_key(p))
        );
        assert_eq!(plan.editable.get(&plan.target), Some(&plan.mode));
        assert!(
            plan.hardening
                .keys()
                .all(|p| !plan.repairable.contains_key(p))
        );
        assert!(
            plan.companions
                .iter()
                .all(|c| plan.editable.get(&c.path) == Some(&c.mode))
        );
        Ok(plan)
    }

    fn finish(&self, targets: &[&File], request: Request<'_>) -> Result<Plan> {
        let (repo, history) = (self.repo, self.history()?);
        let runtime = self.runtime;
        let (base, guidance) = (&self.inventory.base, &self.inventory.guidance);
        let (files, config) = (&self.inventory.files, &self.inventory.config);
        let is_asked = |file: &&&File| request.target.is_none_or(|path| file.path == path);
        let target = targets.iter().find(is_asked).context("ineligible target")?;
        let primary = &target.path;
        let hunter = request.hunter(&history.standings);
        let signal = history.signals.get(primary).cloned();
        let mut advice = guidance.explain(primary, signal.unwrap_or_default());
        let companions = self.companions(history, primary, targets, &mut advice);
        let recipe = config.for_source(runtime, primary, &self.inventory.package, files)?;
        let guards = repo.guards(history, &[primary], runtime, base)?;
        let focus = Focus {
            primary,
            lens: request.lens,
            guards: &guards,
        };
        repo.populate_episodic(history, base, focus, &mut advice);
        let access = self.inventory.access(runtime);
        let context = context_paths(files, guidance, config, (runtime, &access));
        let own = self.inventory.own_test(&recipe, primary);
        let hardening = self.hardening(&access, own.as_ref())?;
        Ok(Plan {
            file_rules: config.file_rules(guidance)?,
            project: repo.project(),
            change_diff: excerpt(repo, &base.head, primary),
            area_focus: guidance.area_focus(primary),
            retain_regression: guidance.retain_regression,
            kept_test: self.kept_test(own, &hardening, &recipe),
            editable: modes(targets.iter().copied()),
            repairable: modes(files.iter().filter(|f| access(&f.path) == "eligible")),
            hardening,
            mutation_verify: guidance.mutation_verify.clone(),
            after: guidance.after.clone(),
            max_files: guidance.max_files,
            missed_tests: self.missed_tests(history, &context, &recipe),
            context,
            blocked: history.blocked.clone(),
            proposals_only: guidance.proposals_only,
            guards,
            replays: BTreeMap::new(),
            advice,
            companions,
            base: base.clone(),
            bytes: self.inventory.bytes,
            targets: targets.len(),
            recipe,
            target: primary.clone(),
            lens: request.lens,
            hunter_model: hunter.map(str::to_owned),
            standings: history.standings.clone(),
            economy: history.economy.clone(),
            mode: target.mode.clone(),
            undo: None,
            basis: None,
            others: Vec::new(),
            overruled: Vec::new(),
            closed: BTreeSet::new(),
            installed: None,
            update: None,
            documents: self.inventory.documents(),
            config: Default::default(),
            files: Vec::new(),
            stand_ins: StandIns::default(),
        })
    }

    fn missed_tests(&self, history: &History, context: &[String], recipe: &Recipe) -> Vec<String> {
        let refusals = &history.refusals;
        let refused = |path: &String| refusals.iter().filter(|r| r.contains(path)).count();
        let tests = context.iter().filter(|path| recipe.is_test(path));
        let earned_ms = |quick: &Quick| (quick.caught + 1).saturating_mul(REFUSAL_MS);
        let quick = history.quick.iter();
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
            None => hardening
                .keys()
                .find(|path| is_run(path))
                .cloned()
                .ok_or("this runtime can't run one test by its name"),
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
        access: impl Fn(&str) -> &'static str,
        own: Option<&String>,
    ) -> Result<BTreeMap<String, String>> {
        let Inventory { files, base, .. } = &self.inventory;
        let is_open = |path: &str| access(path) == "hardening";
        let mut tests = modes(files.iter().filter(|file| is_open(&file.path)));
        if let Some(path) = own.filter(|path| is_open(path))
            && self
                .repo
                .git(&["ls-tree", &base.head, "--", path])?
                .is_empty()
        {
            tests.insert(path.clone(), "100644".into());
        }
        assert!(tests.len() <= files.len() + 1);
        assert!(tests.keys().all(|path| is_open(path)));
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

pub fn line_range(lines: &str) -> Option<(usize, usize)> {
    let digits = |s: &str| s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (first, rest) = lines.split_at(digits(lines));
    let first = first.parse::<u32>().ok().filter(|first| *first > 0)?;
    let end = rest.strip_prefix('-').unwrap_or_default();
    let last = end[..digits(end)].parse().unwrap_or(first).max(first);
    assert!(last > 0);
    assert!(first <= last);
    Some((first as usize, last as usize))
}
