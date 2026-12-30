use super::*;
use symbiote_core::dispatch::SPARES_MAX;
use symbiote_core::request::Charge;
use symbiote_providers::budget::Pace;

const SILENT_CALLS: usize = 3;

pub(super) fn replay_models(repo: &Repo) -> Result<()> {
    let mut ds_plan = repo.plan_for_target(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        "a.ts",
        Some(symbiote_core::Lens::Break),
        Some("deepseek/deepseek-v4.1-flash-1214"),
    )?;
    ds_plan.hunter_model = Some("deepseek/deepseek-v4.1-flash-1214".into());
    let ds_snap = repo.snapshot(&ds_plan)?;

    check_length(&ds_plan, &ds_snap)?;
    check_pieces(&ds_plan, &ds_snap)?;
    check_context(repo, &ds_plan, &ds_snap)?;
    check_parallel(&ds_plan, &ds_snap)?;
    ds_plan.hunter_model = Some("amazon/ergo".into());
    let mut ergo_team = Team {
        model: ErgoToolsModel { saw_tools: false },
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut ergo_sheet = symbiote_engine::Sheet::default();
    let ergo_reply = ergo_team.execute(
        &symbiote_core::Step::Hunt,
        &ds_plan,
        &ds_snap,
        &mut ergo_sheet,
    )?;
    assert!(ergo_reply == symbiote_core::Reply::Hunt(None));
    assert!(
        ergo_team.model.saw_tools,
        "amazon/ergo native tools check failed"
    );

    Ok(())
}

fn check_length(ds_plan: &Plan, ds_snap: &Snapshot) -> Result<()> {
    let everyone = SILENT_CALLS * (1 + SPARES_MAX);
    for (answerless, finish) in [
        (1, "stop"),
        (1, "length"),
        (2, "stop"),
        (SILENT_CALLS, "length"),
        (everyone, "stop"),
    ] {
        let mut ds_team = Team {
            model: LengthWrapModel {
                answerless,
                finish,
                calls: 0,
                saw_high_first: false,
                saw_none_recovery: false,
            },
            sandbox: Disposable::new(sample(Runtime::Bun))?,
        };
        let mut ds_sheet = symbiote_engine::Sheet::default();
        let ds_reply = ds_team.execute(&symbiote_core::Step::Hunt, ds_plan, ds_snap, &mut ds_sheet);
        assert!(ds_team.model.saw_high_first);
        let calls = &ds_sheet.meter.calls;
        assert_eq!(json!(calls[0].effort), "high");
        assert!(calls.iter().all(|call| call.effort.is_some()));
        assert_eq!(calls.len(), (answerless + 1).min(everyone), "asked on");
        let handed = calls.iter().filter(|call| call.instead_of.is_some());
        let expected = (answerless / SILENT_CALLS).min(SPARES_MAX);
        assert_eq!(handed.count(), expected, "nobody took over");
        let reasons = calls.iter().filter_map(|call| call.reason.as_deref());
        let marked = reasons.filter(|reason| *reason == "no_answer").count();
        assert_eq!(marked, answerless / SILENT_CALLS, "hid an empty answer");
        if answerless == everyone {
            assert!(ds_reply.is_err());
            continue;
        }
        assert!(ds_reply? == symbiote_core::Reply::Hunt(None));
        let is_own = answerless < SILENT_CALLS;
        assert_eq!(ds_team.model.saw_none_recovery, is_own, "length recovery");
    }

    Ok(())
}

fn check_pieces(plan: &Plan, snapshot: &Snapshot) -> Result<()> {
    let start = "{\"finding\":null,\"covered\":\"two";
    let whole = "{\"finding\":null,\"covered\":\"two words\"}";
    let end = [" words", "\"}"];
    for (pieces, takeovers) in [
        ([&[start], &end[..]].concat(), 0),
        (vec![whole, "\n"], 0),
        ([&[start; 3], &end[..]].concat(), 1),
    ] {
        let mut team = Team {
            model: PiecesModel(pieces),
            sandbox: Disposable::new(sample(Runtime::Bun))?,
        };
        let mut sheet = symbiote_engine::Sheet::default();
        let reply = team.execute(&Step::Hunt, plan, snapshot, &mut sheet)?;
        assert_eq!(reply, Reply::Hunt(None));
        assert_eq!(sheet.covered.as_deref(), Some("two words"));
        let calls = sheet.meter.calls.iter();
        let handed = calls.filter(|call| call.instead_of.is_some());
        assert_eq!(handed.count(), takeovers, "an old piece in a new answer");
    }
    Ok(())
}

struct PiecesModel(Vec<&'static str>);

impl Model for PiecesModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |_| {
            assert!(!self.0.is_empty(), "asked again for an answer it had");
            let text = self.0.remove(0);
            let finish = if self.0.is_empty() { "stop" } else { "length" };
            Ok(json!({"choices":[{"finish_reason":finish,"message":{"content":text}}]}))
        })
    }
}

fn check_context(repo: &Repo, plan: &Plan, snapshot: &Snapshot) -> Result<()> {
    let run = repo.last_run()?;
    let home = tempdir()?;
    let budget = r#"{"BOUNDLESS_API_KEY":{"requests_at_once":1},"BOUNDLESS_API_KEY_B":{}}"#;
    fs::write(home.path().join("budget.json"), budget)?;
    let pace = Pace::acquire_in(home.path(), None)?;
    let mut team = Team {
        model: LongThoughtModel { calls: 0, pace },
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let own = |step: &str| symbiote_engine::Origin {
        project: repo.project(),
        run,
        attempt: 1,
        step: step.into(),
    };
    let mut sheet = symbiote_engine::Sheet {
        origin: Some(own("first")),
        ..Default::default()
    };
    let reply = team.execute(&symbiote_core::Step::Hunt, plan, snapshot, &mut sheet)?;
    assert_eq!(team.model.calls, 10, "started over to look for more");
    assert!(matches!(reply, Reply::Hunt(Some(_))));
    (sheet.meter, sheet.origin) = (Default::default(), Some(own("next")));
    let again = team.execute(&Step::Hunt, plan, snapshot, &mut sheet);
    assert!(again.is_err());
    assert_eq!(
        team.model.calls,
        12 + 3,
        "a long hunt left the next find no room"
    );
    Ok(())
}

struct LongThoughtModel {
    calls: usize,
    pace: Pace,
}

impl Model for LongThoughtModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let (model, origin) = (input.profile.id, input.origin);
        let send = || self.pace.send(model, origin)?.ok().context("held back");
        let busy = (self.calls == 2).then(send).transpose()?;
        let sent = self
            .pace
            .reserve(model, origin, input.first_request, |_| true)?;
        let sent = sent.ok().context("waited on a busy account")?;
        if self.calls == 10 {
            assert_eq!(input.first_request, Some(1), "lost the account on resume");
        }
        assert_eq!(
            sent.key.ends_with("_B"),
            busy.is_some(),
            "lost the conversation"
        );
        if self.calls == 0 {
            let sibling = send()?;
            assert_ne!(sibling.key, sent.key);
            self.pace.settle(&sibling, &Charge::Answered(0))?;
        }
        if let Some(other) = busy {
            self.pace.settle(&other, &Charge::Answered(0))?;
        }
        self.pace.settle(&sent, &Charge::Answered(0))?;
        let mut reply = model::scripted(input, |request| {
            self.calls += 1;
            let messages = request["messages"].as_array().context("missing messages")?;
            let is_warned = messages.iter().any(|m| {
                m["content"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("114 turns and 1"))
            });
            assert_eq!(is_warned, self.calls >= 7, "call {}", self.calls);
            let is_forced = request["tool_choice"] == "none";
            let is_ending = self.calls == 9;
            assert_eq!(is_forced, is_ending, "wrong limit at call {}", self.calls);
            match self.calls {
                9 => return Ok(response(json!({"finding":{"title":"","probe":"x"}}))),
                10 => {
                    let probe = sample(Runtime::Bun).probe;
                    return Ok(response(json!({"finding":{"title":"x","probe":probe}})));
                }
                12.. => bail!("seen enough"),
                _ => {}
            }
            let long = "s".repeat(if is_warned { 60 * 1024 } else { 9 });
            let thought = "t".repeat(if matches!(self.calls, 7 | 8) { 20 } else { 120 } * 1024);
            let command = json!({"command":format!(": {long}_{}", self.calls)});
            Ok(thinking(response(command), &thought))
        })?;
        reply.usage.request = Some(sent.id);
        Ok(reply)
    }
}

fn check_parallel(ds_plan: &Plan, ds_snap: &Snapshot) -> Result<()> {
    let mut pt_team = Team {
        model: ParallelToolsModel {
            turn: 0,
            tools_turn0: Value::Null,
            saw_parallel_tool_results: false,
            saw_wrap_none_same_tools: false,
        },
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut pt_sheet = symbiote_engine::Sheet::default();
    let pt_reply = pt_team.execute(&symbiote_core::Step::Hunt, ds_plan, ds_snap, &mut pt_sheet)?;
    assert!(matches!(pt_reply, symbiote_core::Reply::Hunt(Some(_))));
    assert!(pt_team.model.saw_parallel_tool_results);
    assert!(
        pt_team.model.saw_wrap_none_same_tools,
        "parallel native tools replay failed: reply={pt_reply:?} res={} wrap={}",
        pt_team.model.saw_parallel_tool_results, pt_team.model.saw_wrap_none_same_tools
    );

    Ok(())
}

struct LengthWrapModel {
    answerless: usize,
    finish: &'static str,
    calls: usize,
    saw_high_first: bool,
    saw_none_recovery: bool,
}

impl Model for LengthWrapModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let messages = request["messages"].as_array().context("missing messages")?;
            let mut answers = messages.iter().filter(|m| m["role"] == "assistant");
            let kept = answers.next_back().and_then(|m| m["content"].as_str());
            let end = format!("so far {}", self.calls);
            let is_kept = kept.is_some_and(|s| s.ends_with(&end) && s.len() <= 16_384);
            assert_eq!(is_kept, self.calls > 0, "thinking thrown away");
            let is_begun = !self.calls.is_multiple_of(SILENT_CALLS);
            assert_eq!(request["tool_choice"] == "none", is_begun, "wrong tools");
            self.calls += 1;
            let usage = json!({"input_tokens": 100, "output_tokens": 20});
            if self.calls <= self.answerless {
                if request["reasoning_effort"] == json!(symbiote_core::knobs::KNOBS.hunt) {
                    self.saw_high_first = true;
                }
                return Ok(json!({
                    "usage": usage,
                    "choices": [{"finish_reason": self.finish, "message": {
                        "content": if self.calls == 1 { "\n" } else { "" },
                        "reasoning_content": format!("{}so far {}", "t".repeat(99_999), self.calls)
                    }}]
                }));
            }
            if request["reasoning_effort"] == "none" && request["max_tokens"] == 131_072 {
                self.saw_none_recovery = true;
            }
            Ok(metered_response(
                json!({"finding": null, "covered": "ok"}),
                usage,
            ))
        })
    }
}

struct ParallelToolsModel {
    turn: usize,
    tools_turn0: Value,
    saw_parallel_tool_results: bool,
    saw_wrap_none_same_tools: bool,
}

impl Model for ParallelToolsModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let usage = json!({"input_tokens": 100, "output_tokens": 25});
            let turn = self.turn;
            self.turn += 1;
            match turn {
                0 => self.start(request, usage),
                1 => self.history(request, usage),
                2 => self.wrap(request, usage),
                _ => bail!("unexpected parallel tools turn {turn}"),
            }
        })
    }
}

impl ParallelToolsModel {
    fn start(&mut self, request: Value, usage: Value) -> Result<Value> {
        assert!(request["tools"].as_array().is_some_and(|t| t.len() == 1));
        assert!(request.get("tool_choice").is_none());
        assert!(
            request["reasoning_effort"] == json!(symbiote_core::knobs::KNOBS.hunt),
            "expected tools without tool_choice on deepseek turn 0: {request}"
        );
        self.tools_turn0 = request["tools"].clone();
        let mut reply = tool_calls(&[
            ("run", json!({"command":"ls"})),
            ("run", json!({"command":"echo same; exit 3"})),
        ]);
        reply["usage"] = usage;
        Ok(thinking(reply, "check target and callers"))
    }

    fn history(&mut self, request: Value, usage: Value) -> Result<Value> {
        let msgs = request["messages"].as_array().context("missing messages")?;
        assert!(msgs.len() == 6);
        assert!(msgs[3]["role"] == "assistant");
        assert!(msgs[3]["content"].is_null());
        assert!(msgs[3]["reasoning_content"] == "check target and callers");
        assert!(
            msgs[3]["tool_calls"]
                .as_array()
                .is_some_and(|a| a.len() == 2)
        );
        assert!(msgs[4]["role"] == "tool");
        assert!(msgs[4]["tool_call_id"] == "call_0");
        assert!(
            msgs[4]["content"]
                .as_str()
                .is_some_and(|s| s.starts_with("exit 0\n"))
        );
        assert!(msgs[5]["role"] == "tool");
        assert!(msgs[5]["tool_call_id"] == "call_1");
        assert!(
            msgs[5]["content"]
                .as_str()
                .is_some_and(|s| s == "exit 3\nsame\n"),
            "parallel tool history mismatch: {msgs:?}"
        );
        self.saw_parallel_tool_results = true;
        Ok(json!({
            "usage": usage,
            "choices": [{
                "finish_reason": "stop",
                "message": {"content": "prose needing json wrap"}
            }]
        }))
    }

    fn wrap(&mut self, request: Value, usage: Value) -> Result<Value> {
        assert!(request["tools"] == self.tools_turn0);
        assert!(request["tool_choice"] == "none");
        assert!(
            request["reasoning_effort"] == json!(symbiote_core::knobs::KNOBS.hunt),
            "wrap turn broke tool_choice or tools cache prefix: {request}"
        );
        self.saw_wrap_none_same_tools = true;
        let probe = "import { test, expect } from 'bun:test'\n\
            test('t', () => expect(1).toBe(2))\n";
        let finding = json!({"title": "parallel tools bug", "probe": probe});
        let answer = json!({"finding": finding, "covered": "checked via parallel tools"});
        Ok(metered_response(answer, usage))
    }
}

struct ErgoToolsModel {
    saw_tools: bool,
}

impl Model for ErgoToolsModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            assert!(request["model"] == "amazon/ergo");
            assert!(request["tools"].as_array().is_some_and(|t| t.len() == 1));
            assert!(
                request.get("tool_choice").is_none(),
                "amazon/ergo should receive native tools: {request}"
            );
            self.saw_tools = true;
            Ok(metered_response(
                json!({
                    "finding": null,
                    "covered": "ok"
                }),
                json!({
                    "input_tokens": 100,
                    "output_tokens": 20
                }),
            ))
        })
    }
}
