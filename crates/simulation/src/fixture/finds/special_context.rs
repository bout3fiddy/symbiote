use super::field::{POOL_MILLI, funded};
use super::special::setup;
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use symbiote_core::dispatch::Fault;
use symbiote_engine::{Origin, Sheet, TALK_BYTES_MAX};
use symbiote_providers::boundless::{context_bytes, decode, encode};
use symbiote_providers::machine::Machine;
use symbiote_providers::model::{Finish, Message, ToolCall, Usage};

const MAP_WARN: &str = "Finish your strongest lead and run its probe while room remains.";
const ORDINARY_WARN: &str = "are left in this conversation.";
const FINISH: &str = "You are out of turns or context.";
const CONTEXT_FULL: &str =
    "Context budget is nearly full. Reply with your final required JSON answer now.";
const CUT_OFF: &str = "Symbiote stopped while this command ran";
const NOT_BEGUN: &str = "Symbiote stopped before this command began";
const CLIP_CMD: &str = "printf '%040000d\\n' 0";

enum WireTurn {
    Answer(Value),
    Raw(Response),
    Fail(Fault, &'static str),
    Pause,
}

struct WireCall {
    can_call: bool,
    bytes: usize,
    messages: String,
    has_reasoning: bool,
    tools: Vec<(String, String)>,
}

struct WireModel {
    turns: Vec<WireTurn>,
    asked: Vec<WireCall>,
    keep_reply: Option<Response>,
    failure_usage: Option<Usage>,
}

impl WireModel {
    fn new(turns: Vec<WireTurn>) -> Self {
        assert!(!turns.is_empty());
        Self {
            turns,
            asked: vec![],
            keep_reply: None,
            failure_usage: None,
        }
    }
}

impl Model for WireModel {
    fn context_bytes(&self, messages: &[Message]) -> Result<usize> {
        let bytes = context_bytes(messages)?;
        assert!(bytes >= 2);
        Ok(bytes)
    }

    fn take_failure_usage(&mut self) -> Option<Usage> {
        self.failure_usage.take()
    }

    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let encoded = encode(input)?;
        let bytes = context_bytes(input.messages)?;
        let messages = encoded["messages"].to_string();
        let has_reasoning = messages.contains("reasoning_content");
        let tools = input
            .messages
            .iter()
            .filter_map(|msg| match msg {
                Message::Tool { id, content } => Some((id.clone(), content.clone())),
                _ => None,
            })
            .collect();
        self.asked.push(WireCall {
            can_call: input.can_call,
            bytes,
            messages,
            has_reasoning,
            tools,
        });
        if let Some(reply) = self.keep_reply.take() {
            let usage = reply.usage;
            let kept = input.kept(&reply);
            if let Err(error) = kept {
                self.failure_usage = Some(usage);
                return Err(error);
            }
            return Ok(reply);
        }
        assert!(!self.turns.is_empty(), "unexpected wire call");
        match self.turns.remove(0) {
            WireTurn::Answer(value) => {
                let paid = json!({"input_tokens": 100, "output_tokens": 20});
                decode(input.profile, metered_response(value, paid))
            }
            WireTurn::Raw(reply) => Ok(reply),
            WireTurn::Fail(fault, why) => Err(anyhow::anyhow!("{why}").context(fault)),
            WireTurn::Pause => Err(symbiote_engine::BudgetStop("paused").into()),
        }
    }
}

struct WatchMachine<'a> {
    inner: &'a dyn Machine,
    cleanups: AtomicUsize,
}

impl Machine for WatchMachine<'_> {
    fn call(
        &self,
        args: &[&str],
        input: Vec<u8>,
        kept: [usize; 2],
        secs: u64,
    ) -> Result<symbiote_engine::process::Ran> {
        assert!(!args.is_empty());
        if matches!(args[0], "drop" | "prune" | "free" | "df") {
            self.cleanups.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.call(args, input, kept, secs)
    }
}

struct WatchSandbox<'a> {
    inner: Disposable,
    machine: WatchMachine<'a>,
}

impl Sandbox for WatchSandbox<'_> {
    fn machine(&self) -> &dyn Machine {
        &self.machine
    }

    fn run(&mut self, plan: &Plan, root: &Path) -> Result<Vec<u8>> {
        self.inner.run(plan, root)
    }
}

fn paused_map(case: Sample) -> Result<(tempfile::TempDir, Repo, u64)> {
    let dir = tempdir()?;
    let repo = setup(dir.path(), case, POOL_MILLI)?;
    let mut crew = team(&[Value::Null], "supported")?;
    let mut held = Held::new();
    let task = funded(&repo, &mut held, &crew)?;
    let id = task.run;
    assert_eq!(
        act(&repo, &mut held, task, &mut crew)?,
        Some(Outcome::Interrupted)
    );
    assert_eq!(
        repo.write("UPDATE next SET after_ms = 0 WHERE run = ?1", [id])?,
        1
    );
    Ok((dir, repo, id))
}

fn paused_ordinary() -> Result<(tempfile::TempDir, Repo, u64)> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let mut crew = team(&[Value::Null], "")?;
    let mut held = Held::new();
    let task = pick(&repo, &mut held, &crew)?;
    let id = task.run;
    assert_eq!(
        act(&repo, &mut held, task, &mut crew)?,
        Some(Outcome::Interrupted)
    );
    assert_eq!(
        repo.write("UPDATE next SET after_ms = 0 WHERE run = ?1", [id])?,
        1
    );
    Ok((dir, repo, id))
}

fn read_talk(repo: &Repo, run: u64, who: &str) -> Result<Value> {
    assert!(run > 0);
    assert!(!who.is_empty());
    let sql = "SELECT json(record) FROM talk WHERE run = ?1 AND who = ?2";
    repo.read::<Value>(sql, (run, who))?
        .into_iter()
        .next()
        .context("missing talk")
}

fn write_talk(repo: &Repo, run: u64, who: &str, record: &Value) -> Result<()> {
    assert!(run > 0);
    assert!(!who.is_empty());
    let sql = "UPDATE talk SET record = ?3 WHERE run = ?1 AND who = ?2";
    assert_eq!(repo.write(sql, (run, who, record.to_string()))?, 1);
    Ok(())
}

fn pad_messages(messages: &mut Vec<Message>, target_bytes: usize) -> Result<()> {
    let now = context_bytes(messages)?;
    let empty = context_bytes(&[Message::User(String::new())])? - 1;
    assert!(target_bytes >= now + empty);
    let pad = target_bytes - now - empty;
    messages.push(Message::User("p".repeat(pad)));
    assert_eq!(context_bytes(messages)?, target_bytes);
    Ok(())
}

fn set_talk_bytes(
    repo: &Repo,
    run: u64,
    target_bytes: usize,
    turns: usize,
    slack: usize,
) -> Result<()> {
    let mut record = read_talk(repo, run, "hunt")?;
    let mut messages: Vec<Message> = serde_json::from_value(record["messages"].clone())?;
    pad_messages(&mut messages, target_bytes)?;
    record["messages"] = json!(messages);
    record["turns"] = json!(turns);
    record["slack"] = json!(slack);
    write_talk(repo, run, "hunt", &record)
}

fn run_wire(
    repo: &Repo,
    run: u64,
    is_map: bool,
    model: WireModel,
) -> Result<(Option<Outcome>, WireModel)> {
    let mut workers = Team {
        sandbox: Disposable::new(sample(Runtime::Bun))?,
        model,
    };
    let mut held = Held::new();
    let task = if is_map {
        let mut ctrl = Controller {
            repo,
            options: Options {
                grants: symbiote_providers::catalog::GRANTS,
                spent: &|at, runs| {
                    symbiote_providers::budget::spent(&repo.state_dir, &repo.project(), at, runs)
                },
                ..options()
            },
            emit: &mut |_| {},
        };
        ctrl.pick(&mut held, workers.models())?
            .context("no map task")?
    } else {
        let mut ctrl = Controller {
            repo,
            options: options(),
            emit: &mut |_| {},
        };
        ctrl.pick(&mut held, workers.models())?.context("no task")?
    };
    assert_eq!(task.run, run);
    let mut ctrl = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    let end = match ctrl.work(task, &mut workers)? {
        ControlFlow::Continue(_) => None,
        ControlFlow::Break(rec) => Some(rec.outcome),
    };
    Ok((end, workers.model))
}

pub(super) fn byte_thresholds() -> Result<()> {
    let case = sample(Runtime::Bun);
    for (target, want_warn, want_finish, can_call) in [
        (1456 * 1024 - 1, false, false, true),
        (1456 * 1024, true, false, true),
        (1456 * 1024 + 1, true, false, true),
        (1664 * 1024 - 1, true, false, true),
        (1664 * 1024, false, true, false),
        (1664 * 1024 + 1, false, true, false),
        (1792 * 1024, false, true, false),
    ] {
        let (_dir, repo, run) = paused_map(case)?;
        set_talk_bytes(&repo, run, target, 1, 0)?;
        let (end, model) = run_wire(
            &repo,
            run,
            true,
            WireModel::new(vec![WireTurn::Answer(nothing())]),
        )?;
        assert_eq!(end, Some(Outcome::NoFinding), "target {target}");
        assert_eq!(model.asked.len(), 1);
        let call = &model.asked[0];
        assert_eq!(call.can_call, can_call, "can_call at {target}");
        assert_eq!(
            call.messages.contains(MAP_WARN),
            want_warn,
            "warn at {target}"
        );
        assert_eq!(
            call.messages.contains(FINISH),
            want_finish,
            "finish at {target}"
        );
    }
    let (_dir, repo, run) = paused_map(case)?;
    set_talk_bytes(&repo, run, 1792 * 1024 + 1, 1, 0)?;
    let (end, model) = run_wire(
        &repo,
        run,
        true,
        WireModel::new(vec![WireTurn::Answer(nothing())]),
    )?;
    assert_eq!(end, Some(Outcome::Interrupted));
    assert!(model.asked.is_empty());
    ordinary_byte_thresholds()
}

fn ordinary_byte_thresholds() -> Result<()> {
    for (target, want_warn, want_finish, can_call) in [
        (660 * 1024 - 1, false, false, true),
        (660 * 1024, true, false, true),
        (880 * 1024 - 1, true, false, true),
        (880 * 1024, false, true, false),
    ] {
        let (_dir, repo, run) = paused_ordinary()?;
        set_talk_bytes(&repo, run, target, 1, 0)?;
        let (end, model) = run_wire(
            &repo,
            run,
            false,
            WireModel::new(vec![WireTurn::Answer(nothing())]),
        )?;
        assert_eq!(end, Some(Outcome::NoFinding), "ordinary {target}");
        let call = &model.asked[0];
        assert_eq!(call.can_call, can_call, "ordinary can_call {target}");
        assert_eq!(
            call.messages.contains(ORDINARY_WARN),
            want_warn,
            "ordinary warn {target}"
        );
        assert_eq!(
            call.messages.contains(FINISH),
            want_finish,
            "ordinary finish {target}"
        );
        assert!(!call.messages.contains(MAP_WARN));
    }
    Ok(())
}

pub(super) fn resume_and_corrections() -> Result<()> {
    resume_large_map()?;
    correction_boundaries_264()?;
    force_now_at_end_turn()
}

fn resume_large_map() -> Result<()> {
    let case = sample(Runtime::Bun);
    let (_dir, repo, run) = paused_map(case)?;
    let mut record = read_talk(&repo, run, "hunt")?;
    let mut messages: Vec<Message> = serde_json::from_value(record["messages"].clone())?;
    pad_messages(&mut messages, 1456 * 1024 - 12_000)?;
    messages.push(Message::Calls {
        text: String::new(),
        reasoning: None,
        calls: vec![
            ToolCall {
                id: "interrupted_0".into(),
                name: "run".into(),
                arguments: json!({"command": "echo dup > dup.marker"}).to_string(),
            },
            ToolCall {
                id: "interrupted_1".into(),
                name: "run".into(),
                arguments: json!({"command": "echo dup2 > dup2.marker"}).to_string(),
            },
        ],
    });
    record["messages"] = json!(messages);
    record["turns"] = json!(130);
    record["slack"] = json!(500_000);
    write_talk(&repo, run, "hunt", &record)?;
    let turns = vec![
        WireTurn::Answer(json!({"command": CLIP_CMD})),
        WireTurn::Answer(nothing()),
    ];
    let (end, model) = run_wire(&repo, run, true, WireModel::new(turns))?;
    assert_eq!(end, Some(Outcome::NoFinding));
    assert_eq!(model.asked.len(), 2);
    assert!(model.asked[0].bytes > 1024 * 1024);
    assert!(!model.asked[0].messages.contains(MAP_WARN));
    assert_eq!(model.asked[0].tools.len(), 2);
    assert!(model.asked[0].tools[0].1.starts_with(CUT_OFF));
    assert!(model.asked[0].tools[1].1.starts_with(NOT_BEGUN));
    assert!(model.asked[1].messages.contains(MAP_WARN));
    assert!(!model.asked[1].messages.contains(FINISH));
    Ok(())
}

fn correction_boundaries_264() -> Result<()> {
    let case = sample(Runtime::Bun);
    let (_dir, repo, run) = paused_map(case)?;
    let mut record = read_talk(&repo, run, "hunt")?;
    record["turns"] = json!(240);
    record["warned"] = json!(true);
    record["forced"] = json!(false);
    write_talk(&repo, run, "hunt", &record)?;
    let bad =
        json!({"finding":{"title":"no probe","kind":"bug","target":case.path,"severity":"high"}});
    let mut turns = Vec::new();
    for cycle in 0..6 {
        turns.push(WireTurn::Answer(bad.clone()));
        for late in 0..3 {
            turns.push(WireTurn::Answer(
                json!({"command": format!(": c{cycle}_{late}")}),
            ));
        }
    }
    turns.push(WireTurn::Answer(nothing()));
    let (end, model) = run_wire(&repo, run, true, WireModel::new(turns))?;
    assert_eq!(end, Some(Outcome::NoFinding));
    assert_eq!(model.asked.len(), 25);
    assert!(!model.asked[0].can_call);
    assert!(model.asked[1].can_call);
    assert!(!model.asked[24].can_call);
    let (_dir2, repo2, run2) = paused_map(case)?;
    let mut record2 = read_talk(&repo2, run2, "hunt")?;
    record2["turns"] = json!(265);
    record2["forced"] = json!(true);
    write_talk(&repo2, run2, "hunt", &record2)?;
    let (end2, model2) = run_wire(
        &repo2,
        run2,
        true,
        WireModel::new(vec![WireTurn::Answer(nothing())]),
    )?;
    assert_eq!(end2, Some(Outcome::Interrupted));
    assert!(model2.asked.is_empty());
    Ok(())
}

fn force_now_at_end_turn() -> Result<()> {
    let case = sample(Runtime::Bun);
    let (_dir, repo, run) = paused_map(case)?;
    set_talk_bytes(&repo, run, 1660 * 1024, 262, 0)?;
    let mut record = read_talk(&repo, run, "hunt")?;
    record["warned"] = json!(true);
    write_talk(&repo, run, "hunt", &record)?;
    let bad =
        json!({"finding":{"title":"no probe","kind":"bug","target":case.path,"severity":"high"}});
    let bad_text = bad.to_string();
    let split = bad_text.len() / 2;
    let first = Response {
        text: bad_text[..split].into(),
        reasoning: None,
        calls: vec![],
        finish: Finish::Length,
        usage: Usage::default(),
    };
    let second = Response {
        text: bad_text[split..].into(),
        reasoning: None,
        calls: vec![],
        finish: Finish::Stop,
        usage: Usage::default(),
    };
    let huge = format!("echo {}", "\"".repeat(25_000));
    let calls: Vec<ToolCall> = (0..3)
        .map(|nr| ToolCall {
            id: format!("end_{nr}"),
            name: "run".into(),
            arguments: json!({"command": huge}).to_string(),
        })
        .collect();
    let third = Response {
        text: String::new(),
        reasoning: None,
        calls,
        finish: Finish::ToolCalls,
        usage: Usage::default(),
    };
    let turns = vec![
        WireTurn::Raw(first),
        WireTurn::Raw(second),
        WireTurn::Raw(third),
    ];
    let (end, model) = run_wire(&repo, run, true, WireModel::new(turns))?;
    assert_eq!(end, Some(Outcome::Interrupted));
    assert_eq!(model.asked.len(), 3);
    assert!(!model.asked[0].can_call);
    assert!(!model.asked[1].can_call);
    assert!(model.asked[2].can_call);
    Ok(())
}

pub(super) fn wire_batch_safety() -> Result<()> {
    escaped_batch_overflow()?;
    unrepresentable_envelope()
}

fn escaped_batch_overflow() -> Result<()> {
    let case = sample(Runtime::Bun);
    let (_dir, repo, run) = paused_map(case)?;
    set_talk_bytes(&repo, run, 1655 * 1024, 1, 0)?;
    let mut record = read_talk(&repo, run, "hunt")?;
    record["warned"] = json!(true);
    write_talk(&repo, run, "hunt", &record)?;
    let escape_cmd = r#"python3 -c 'import sys; sys.stdout.write("\x01" * 32000); sys.exit(1)'"#;
    let ids: Vec<String> = (0..4)
        .map(|nr| format!("id_{nr}_{}", r#""\"#.repeat(48)))
        .collect();
    let calls: Vec<ToolCall> = ids
        .iter()
        .enumerate()
        .map(|(nr, id)| ToolCall {
            id: id.clone(),
            name: "run".into(),
            arguments: json!({"command": if nr == 0 { escape_cmd } else { "echo skipped" }})
                .to_string(),
        })
        .collect();
    let first = Response {
        text: String::new(),
        reasoning: Some("r".repeat(20_000)),
        calls,
        finish: Finish::ToolCalls,
        usage: Usage::default(),
    };
    let turns = vec![WireTurn::Raw(first), WireTurn::Answer(nothing())];
    let (end, model) = run_wire(&repo, run, true, WireModel::new(turns))?;
    assert_eq!(end, Some(Outcome::NoFinding));
    assert_eq!(model.asked.len(), 2);
    let after = &model.asked[1];
    assert!(!after.can_call);
    assert!(after.bytes <= 1792 * 1024, "overshot: {}", after.bytes);
    assert!(!after.has_reasoning);
    assert!(after.messages.contains(FINISH));
    assert_eq!(after.tools.len(), 4);
    for (index, id) in ids.iter().enumerate() {
        assert_eq!(&after.tools[index].0, id);
    }
    assert!(after.tools[0].1.starts_with("exit 1\n"));
    assert!(after.tools[0].1.contains(CONTEXT_FULL));
    assert!(
        after.tools[1..]
            .iter()
            .all(|(_, text)| text == CONTEXT_FULL)
    );
    Ok(())
}

fn unrepresentable_envelope() -> Result<()> {
    let case = sample(Runtime::Bun);
    let (_dir, repo, run) = paused_map(case)?;
    set_talk_bytes(&repo, run, 1660 * 1024, 1, 0)?;
    let mut record = read_talk(&repo, run, "hunt")?;
    record["warned"] = json!(true);
    write_talk(&repo, run, "hunt", &record)?;
    let huge = format!("echo {}", "\"".repeat(25_000));
    let calls: Vec<ToolCall> = (0..3)
        .map(|nr| ToolCall {
            id: format!("huge_{nr}"),
            name: "run".into(),
            arguments: json!({"command": huge}).to_string(),
        })
        .collect();
    let first = Response {
        text: String::new(),
        reasoning: Some("r".repeat(16_000)),
        calls,
        finish: Finish::ToolCalls,
        usage: Usage::default(),
    };
    let turns = vec![WireTurn::Raw(first), WireTurn::Answer(nothing())];
    let (end, model) = run_wire(&repo, run, true, WireModel::new(turns))?;
    assert_eq!(end, Some(Outcome::NoFinding));
    assert_eq!(model.asked.len(), 2);
    let after = &model.asked[1];
    assert!(!after.can_call);
    assert!(!after.has_reasoning);
    assert!(after.tools.is_empty());
    assert!(after.messages.contains(FINISH));
    assert!(after.bytes <= 1792 * 1024);
    Ok(())
}

pub(super) fn checkpoint_and_repair_bounds() -> Result<()> {
    checkpoint_preflight()?;
    repair_reuse_bounds()
}

fn pad_checkpoint(record: &mut Value, target_bytes: usize) -> Result<()> {
    record["tests"] = json!({"0": ""});
    let base = serde_json::to_string(record)?.len();
    assert!(target_bytes >= base);
    record["tests"] = json!({"0": "t".repeat(target_bytes - base)});
    assert_eq!(serde_json::to_string(record)?.len(), target_bytes);
    Ok(())
}

fn direct_hunt(
    repo: &Repo,
    run: u64,
    case: Sample,
    model: WireModel,
) -> Result<(Result<Reply>, Sheet, usize, WireModel)> {
    let trace = repo.inspect(run, false)?;
    let finder = trace["run"]["finder"].as_str().context("no finder")?;
    let plan = repo.plan_for_target(
        repo.discover(None)?,
        case.runtime,
        case.path,
        None,
        Some(finder),
    )?;
    let mut plan = plan;
    plan.basis = Some(symbiote_engine::Basis {
        rows: vec![],
        text: String::new(),
        source: None,
        action_paths: vec![],
        checks: vec![],
        sentences: Default::default(),
        request: json!({"map": "range.ts"}),
    });
    let snapshot = repo.snapshot(&plan)?;
    let step = repo.read::<String>(
        "SELECT json_quote(step) FROM talk WHERE run = ?1 AND who = 'hunt'",
        [run],
    )?;
    let step = step.into_iter().next().context("missing step")?;
    let mut sheet = Sheet {
        origin: Some(Origin {
            project: repo.project(),
            run,
            attempt: 1,
            step,
        }),
        ..Sheet::default()
    };
    let disp = Disposable::new(case)?;
    let watch = WatchSandbox {
        inner: Disposable::new(case)?,
        machine: WatchMachine {
            inner: disp.machine(),
            cleanups: AtomicUsize::new(0),
        },
    };
    let mut workers = Team {
        sandbox: watch,
        model,
    };
    let result = workers.execute(&Step::Hunt, &plan, &snapshot, &mut sheet);
    let cleanups = workers.sandbox.machine.cleanups.load(Ordering::SeqCst);
    Ok((result, sheet, cleanups, workers.model))
}

fn checkpoint_preflight() -> Result<()> {
    let case = sample(Runtime::Bun);
    let (_dir, repo, run) = paused_map(case)?;
    let base_record = read_talk(&repo, run, "hunt")?;
    let mut exact = base_record.clone();
    pad_checkpoint(&mut exact, TALK_BYTES_MAX)?;
    write_talk(&repo, run, "hunt", &exact)?;
    let (res, _, cleanups, model) =
        direct_hunt(&repo, run, case, WireModel::new(vec![WireTurn::Pause]))?;
    assert!(
        res.expect_err("expected pause")
            .is::<symbiote_engine::BudgetStop>()
    );
    assert_eq!((model.asked.len(), cleanups), (1, 0));

    let mut over = base_record.clone();
    pad_checkpoint(&mut over, TALK_BYTES_MAX + 1)?;
    let over_text = over.to_string();
    assert_eq!(over_text.len(), TALK_BYTES_MAX + 1);
    let sql = "UPDATE talk SET record = ?2 WHERE run = ?1 AND who = 'hunt'";
    assert_eq!(repo.write(sql, (run, &over_text))?, 1);
    let (res, sheet_over, cleanups, model) = direct_hunt(
        &repo,
        run,
        case,
        WireModel::new(vec![WireTurn::Answer(nothing())]),
    )?;
    let error = res.expect_err("accepted +1 byte checkpoint");
    assert_eq!(
        error.downcast_ref::<Fault>(),
        Some(&Fault::CheckpointTooLarge)
    );
    assert!(sheet_over.over.iter().any(|who| who == "hunt"));
    assert_eq!((model.asked.len(), cleanups), (0, 0));
    assert_eq!(
        read_talk(&repo, run, "hunt")?.to_string().len(),
        TALK_BYTES_MAX + 1
    );
    checkpoint_keep_and_overflow(&repo, run, case, base_record)
}

fn checkpoint_keep_and_overflow(
    repo: &Repo,
    run: u64,
    case: Sample,
    mut tight: Value,
) -> Result<()> {
    pad_checkpoint(&mut tight, TALK_BYTES_MAX - 10)?;
    write_talk(repo, run, "hunt", &tight)?;
    let mut keep_model = WireModel::new(vec![WireTurn::Pause]);
    keep_model.keep_reply = Some(Response {
        text: nothing().to_string(),
        reasoning: None,
        calls: vec![],
        finish: Finish::Stop,
        usage: Usage {
            input_tokens: Some(123),
            output_tokens: Some(45),
            estimated_nano_usd: Some(9_000),
            ..Usage::default()
        },
    });
    let (res, sheet, cleanups, _) = direct_hunt(repo, run, case, keep_model)?;
    let error = res.expect_err("accepted +1 byte keep");
    assert_eq!(
        error.downcast_ref::<Fault>(),
        Some(&Fault::CheckpointTooLarge)
    );
    assert!(sheet.over.iter().any(|who| who == "hunt"));
    assert_eq!(cleanups, 0);
    assert_eq!(sheet.meter.calls.len(), 1);
    assert_eq!(sheet.meter.calls[0].estimated_nano_usd, Some(9_000));
    assert!(read_talk(repo, run, "hunt")?["reply"].is_null());
    let (res, sheet_ctx, _, _) = direct_hunt(
        repo,
        run,
        case,
        WireModel::new(vec![WireTurn::Fail(
            Fault::ContextOverflow,
            "Boundless HTTP 413",
        )]),
    )?;
    assert_eq!(
        res.expect_err("accepted 413").downcast_ref::<Fault>(),
        Some(&Fault::ContextOverflow)
    );
    assert!(sheet_ctx.over.iter().any(|who| who == "hunt"));
    Ok(())
}

fn repair_setup() -> Result<(tempfile::TempDir, Repo, Held, u64, Value)> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let place = files(&repo)?.id;
    if place.is_multiple_of(2) {
        assert_eq!(
            repo.write("UPDATE line SET id = id + 1 WHERE id = ?1", [place])?,
            1
        );
    }
    let read = json!({"command": "echo hunt-'marker'"});
    let mut hunters = team(&[read, find("upper bound"), nothing()], "")?;
    let mut held = Held::new();
    let hunt = pick(&repo, &mut held, &hunters)?;
    assert_eq!(
        finish(&repo, &mut held, hunt, &mut hunters)?,
        Outcome::Written
    );
    let row = listed(&repo, Kind::Bug)?.remove(0);
    assert!(row.id.is_multiple_of(2));
    let mut judges = team(&[], "supported")?;
    judges.model.severity = Some(Severity::High);
    let mut held = Held::new();
    for _ in [Action::Prove, Action::Judge] {
        let task = pick(&repo, &mut held, &judges)?;
        assert_eq!(act(&repo, &mut held, task, &mut judges)?, None);
        pair::join(&repo, &held)?;
    }
    let raw = repo.read::<Value>(
        "SELECT json(record) FROM hunt_context WHERE bug = ?1",
        [row.id],
    )?;
    let base_ctx = raw.into_iter().next().context("missing hunt_context")?;
    Ok((dir, repo, held, row.id, base_ctx))
}

fn repair_reuse_bounds() -> Result<()> {
    let (_dir0, repo0, mut held0, bug0, base_ctx0) = repair_setup()?;
    let (reused0, can_call0, base_bytes) = repair_probe(&repo0, &mut held0, bug0, &base_ctx0, 0)?;
    assert!(reused0 && can_call0);
    for (delta, expect_reused) in [(-1_isize, true), (0_isize, false), (1_isize, false)] {
        let (_dir, repo, mut held, bug, base_ctx) = repair_setup()?;
        let target = (880 * 1024_isize + delta) as usize;
        let pad = target - base_bytes;
        let (reused, can_call, bytes) = repair_probe(&repo, &mut held, bug, &base_ctx, pad)?;
        assert_eq!(reused, expect_reused, "delta {delta} bytes {bytes}");
        assert!(can_call, "tools disabled at delta {delta}");
        if expect_reused {
            assert!(bytes > target && bytes < target + 256, "bytes {bytes}");
        }
    }
    Ok(())
}

fn repair_probe(
    repo: &Repo,
    held: &mut Held,
    bug: u64,
    base_ctx: &Value,
    pad: usize,
) -> Result<(bool, bool, usize)> {
    let mut ctx = base_ctx.clone();
    let user = ctx["messages"][1]["User"].as_str().context("no prefix")?;
    let mut obj: Value = serde_json::from_str(user)?;
    obj["pad"] = json!("z".repeat(pad));
    ctx["messages"][1]["User"] = json!(obj.to_string());
    assert_eq!(
        repo.write(
            "UPDATE hunt_context SET record = ?2 WHERE bug = ?1",
            (bug, ctx.to_string()),
        )?,
        1
    );
    let mut workers = Team {
        sandbox: Disposable::new(sample(Runtime::Bun))?,
        model: WireModel::new(vec![WireTurn::Pause]),
    };
    let mut ctrl = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    let task = ctrl.pick(held, workers.models())?.context("no repair")?;
    let id = task.run;
    let _ = ctrl.work(task, &mut workers)?;
    let call = &workers.model.asked[0];
    let trace = repo.inspect(id, false)?;
    let stages = trace["stages"].as_array().into_iter().flatten();
    let prior = trace["prior_attempts"].as_array().into_iter().flatten();
    let repair = stages
        .chain(prior)
        .rfind(|s| s["action"] == "repair")
        .context("no repair stage")?;
    let from_hunt = repair["meter"]["from_hunt"] == true;
    assert_eq!(from_hunt, call.messages.contains("hunt-marker"));
    Ok((from_hunt, call.can_call, call.bytes))
}

pub(super) fn controller_terminal_rejection() -> Result<()> {
    let case = sample(Runtime::Bun);
    for fault in [Fault::ContextOverflow, Fault::CheckpointTooLarge] {
        terminal_map_hunt(case, fault)?;
        terminal_bug_repair(fault)?;
    }
    Ok(())
}

fn terminal_map_hunt(case: Sample, fault: Fault) -> Result<()> {
    let dir = tempdir()?;
    let repo = setup(dir.path(), case, POOL_MILLI * 2)?;
    let turns = vec![
        WireTurn::Answer(json!({"command": ": step 1"})),
        WireTurn::Fail(fault, "Boundless HTTP 413"),
    ];
    let mut workers = Team {
        sandbox: Disposable::new(case)?,
        model: WireModel::new(turns),
    };
    let mut held = Held::new();
    let mut ctrl = Controller {
        repo: &repo,
        options: Options {
            grants: symbiote_providers::catalog::GRANTS,
            spent: &|at, runs| {
                symbiote_providers::budget::spent(&repo.state_dir, &repo.project(), at, runs)
            },
            ..options()
        },
        emit: &mut |_| {},
    };
    let task = ctrl
        .pick(&mut held, workers.models())?
        .context("no map task")?;
    let id = task.run;
    let end = ctrl.work(task, &mut workers)?;
    let ControlFlow::Break(record) = end else {
        bail!("terminal fault did not end run");
    };
    assert_eq!(record.outcome, Outcome::Interrupted);
    assert_eq!(workers.model.asked.len(), 2);
    let talks = repo.read::<String>("SELECT json_quote(who) FROM talk WHERE run = ?1", [id])?;
    assert!(talks.is_empty(), "retained talk: {talks:?}");
    assert!(repo.unfinished()?.iter().all(|u| u.id != id));
    let trace = repo.inspect(id, false)?;
    let calls = trace["stages"][0]["meter"]["calls"]
        .as_array()
        .context("no calls")?;
    assert!(calls[0]["estimated_nano_usd"].as_u64().unwrap_or(0) > 0);
    let next = ctrl
        .pick(&mut held, workers.models())?
        .context("no next work")?;
    assert_ne!(next.run, id, "resumed terminal run");
    Ok(())
}

fn terminal_bug_repair(fault: Fault) -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let mut hunters = team(&[find("upper bound"), nothing()], "")?;
    let mut held = Held::new();
    let hunt = pick(&repo, &mut held, &hunters)?;
    assert_eq!(
        finish(&repo, &mut held, hunt, &mut hunters)?,
        Outcome::Written
    );
    let mut judges = team(&[], "supported")?;
    judges.model.severity = Some(Severity::High);
    for _ in [Action::Prove, Action::Judge] {
        let task = pick(&repo, &mut held, &judges)?;
        assert_eq!(act(&repo, &mut held, task, &mut judges)?, None);
        pair::join(&repo, &held)?;
    }
    let turns = vec![
        WireTurn::Answer(json!({"command": ": step 1"})),
        WireTurn::Fail(fault, "Boundless HTTP 413"),
    ];
    let mut workers = Team {
        sandbox: Disposable::new(sample(Runtime::Bun))?,
        model: WireModel::new(turns),
    };
    let mut ctrl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let task = ctrl
        .pick(&mut held, workers.models())?
        .context("no repair")?;
    let id = task.run;
    let end = ctrl.work(task, &mut workers)?;
    let ControlFlow::Break(record) = end else {
        bail!("terminal repair fault did not end run");
    };
    assert_eq!(record.outcome, Outcome::Interrupted);
    let talks = repo.read::<String>("SELECT json_quote(who) FROM talk WHERE run = ?1", [id])?;
    assert!(talks.is_empty(), "retained repair talk: {talks:?}");
    assert!(repo.unfinished()?.iter().all(|u| u.id != id));
    let trace = repo.inspect(id, false)?;
    let stages = trace["stages"].as_array().context("no stages")?;
    let repair = stages
        .iter()
        .rev()
        .find(|s| s["action"] == "repair")
        .context("no repair")?;
    assert!(
        repair["meter"]["calls"][0]["estimated_nano_usd"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
    if let Some(next) = ctrl.pick(&mut held, workers.models())? {
        assert_ne!(next.run, id, "resumed terminal repair run");
    }
    Ok(())
}
