use super::*;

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
    check_context(&ds_plan, &ds_snap)?;
    check_parallel(&ds_plan, &ds_snap)?;
    ds_plan.hunter_model = Some("amazon/ergo".into());
    let mut ergo_team = Team {
        model: ErgoToolsModel { saw_tools: false },
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut ergo_meter = symbiote_engine::Meter::default();
    let ergo_reply = ergo_team.execute(
        &symbiote_core::Step::Hunt,
        &ds_plan,
        &ds_snap,
        &mut ergo_meter,
    )?;
    assert!(ergo_reply == symbiote_core::Reply::Hunt(None));
    assert!(
        ergo_team.model.saw_tools,
        "amazon/ergo native tools check failed"
    );
    ds_plan.hunter_model = Some("qwen/qwen4-35b-a3b".into());
    let mut tie_team = Team {
        model: DirectTieModel {
            saw_no_tools: false,
        },
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut tie_meter = symbiote_engine::Meter::default();
    let tie_reply = tie_team.execute(
        &symbiote_core::Step::Hunt,
        &ds_plan,
        &ds_snap,
        &mut tie_meter,
    )?;
    assert!(tie_reply == symbiote_core::Reply::Hunt(None));
    assert!(tie_team.model.saw_no_tools, "tie direct mode check failed");

    Ok(())
}

fn check_length(ds_plan: &Plan, ds_snap: &Snapshot) -> Result<()> {
    for answerless in 1..=3 {
        let mut ds_team = Team {
            model: LengthWrapModel {
                answerless,
                calls: 0,
                saw_medium_first: false,
                saw_none_recovery: false,
            },
            sandbox: Disposable::new(sample(Runtime::Bun))?,
        };
        let mut ds_meter = symbiote_engine::Meter::default();
        let ds_reply = ds_team.execute(&symbiote_core::Step::Hunt, ds_plan, ds_snap, &mut ds_meter);
        assert!(ds_team.model.saw_medium_first);
        if answerless == 3 {
            assert!(ds_reply.is_err() && ds_team.model.calls == 3, "asked on");
            continue;
        }
        assert!(ds_reply? == symbiote_core::Reply::Hunt(None));
        assert!(ds_team.model.saw_none_recovery, "length recovery failed");
    }

    Ok(())
}

fn check_context(plan: &Plan, snapshot: &Snapshot) -> Result<()> {
    let mut team = Team {
        model: LongThoughtModel { calls: 0 },
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut meter = symbiote_engine::Meter::default();
    let reply = team.execute(&symbiote_core::Step::Hunt, plan, snapshot, &mut meter)?;
    assert_eq!(team.model.calls, 6, "started over to look for more");
    let symbiote_core::Reply::Hunt(Some(claim)) = reply else {
        bail!("missing find");
    };
    let repair = Step::Repair(symbiote_core::Proof {
        claim,
        failure: "x".into(),
        judge_reasons: vec![],
    });
    meter.calls.clear();
    assert!(team.execute(&repair, plan, snapshot, &mut meter).is_err());
    assert_eq!(team.model.calls, 8, "a long hunt left the repair no room");
    Ok(())
}

struct LongThoughtModel {
    calls: usize,
}

impl Model for LongThoughtModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            self.calls += 1;
            let messages = request["messages"].as_array().context("missing messages")?;
            let is_warned = messages.iter().any(|m| {
                m["content"]
                    .as_str()
                    .is_some_and(|s| s.contains("nearly out of turns or context"))
            });
            assert_eq!(is_warned, self.calls >= 4, "call {}", self.calls);
            let is_forced = request["tool_choice"] == "none";
            let is_ending = matches!(self.calls, 5 | 6);
            assert_eq!(is_forced, is_ending, "wrong limit at call {}", self.calls);
            match self.calls {
                5 => return Ok(response(json!({"finding":{"title":"","probe":"x"}}))),
                6 => {
                    let probe = sample(Runtime::Bun).probe;
                    return Ok(response(json!({"finding":{"title":"x","probe":probe}})));
                }
                8 => bail!("seen enough"),
                _ => {}
            }
            let long = "s".repeat(if is_warned { 60 * 1024 } else { 9 });
            let thought = "t".repeat(if is_warned { 20 } else { 120 } * 1024);
            let search = json!({"search":format!("{long}_{}", self.calls)}).to_string();
            Ok(json!({"choices":[{"finish_reason":"tool_calls","message":{
                "content":"",
                "reasoning_content":thought,
                "tool_calls":[{
                    "id":"call_s",
                    "type":"function",
                    "function":{"name":"search_code","arguments":search}
                }]
            }}]}))
        })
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
    let mut pt_meter = symbiote_engine::Meter::default();
    let pt_reply = pt_team.execute(&symbiote_core::Step::Hunt, ds_plan, ds_snap, &mut pt_meter)?;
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
    calls: usize,
    saw_medium_first: bool,
    saw_none_recovery: bool,
}

impl Model for LengthWrapModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let messages = request["messages"].as_array().context("missing messages")?;
            let kept = messages[messages.len() - 2]["content"].as_str();
            let end = format!("so far {}", self.calls);
            let is_kept = kept.is_some_and(|s| s.ends_with(&end) && s.len() <= 16_384);
            assert_eq!(is_kept, self.calls > 0, "thinking thrown away");
            self.calls += 1;
            let usage = json!({"input_tokens": 100, "output_tokens": 20});
            if self.calls <= self.answerless {
                if request["reasoning_effort"] == "medium" {
                    self.saw_medium_first = true;
                }
                return Ok(json!({
                    "usage": usage,
                    "choices": [{"finish_reason": "length", "message": {
                        "content": "",
                        "reasoning_content": format!("{}so far {}", "t".repeat(99_999), self.calls)
                    }}]
                }));
            }
            if request["reasoning_effort"] == "none"
                && request["max_tokens"].as_u64().unwrap_or(0) >= 24_576
            {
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
        assert!(request["tools"].as_array().is_some_and(|t| t.len() == 2));
        assert!(request.get("tool_choice").is_none());
        assert!(
            request["reasoning_effort"] == "medium",
            "expected tools without tool_choice on deepseek turn 0: {request}"
        );
        self.tools_turn0 = request["tools"].clone();
        Ok(json!({
            "usage": usage,
            "choices": [{
                "finish_reason": "tool_calls",
                "message": {
                    "content": "",
                    "reasoning_content": "check target and callers",
                    "tool_calls": [
                        {
                            "id": "call_r0",
                            "type": "function",
                            "function":{
                                "name": "read_page",
                                "arguments": "{\"read\":0,\"offset\":0}"
                            }
                        },
                        {
                            "id": "call_s1",
                            "type": "function",
                            "function":{
                                "name": "search_code",
                                "arguments": "{\"search\":\"return\"}"
                            }
                        }
                    ]
                }
            }]
        }))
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
        assert!(msgs[4]["tool_call_id"] == "call_r0");
        assert!(
            msgs[4]["content"]
                .as_str()
                .is_some_and(|s| s.contains("excerpt"))
        );
        assert!(msgs[5]["role"] == "tool");
        assert!(msgs[5]["tool_call_id"] == "call_s1");
        assert!(
            msgs[5]["content"]
                .as_str()
                .is_some_and(|s| s.contains("hits")),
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
            request["reasoning_effort"] == "none",
            "wrap turn broke tool_choice or tools cache prefix: {request}"
        );
        self.saw_wrap_none_same_tools = true;
        Ok(json!({
            "usage": usage,
            "choices": [{
                "finish_reason": "stop",
                "message": {"content": json!({
                    "finding": {
                        "title": "parallel tools bug",
                        "probe": "import { test, expect } from 'bun:test'\n\
                            test('t', () => expect(1).toBe(2))\n"
                    },
                    "covered": "checked via parallel tools"
                }).to_string()}
            }]
        }))
    }
}

struct ErgoToolsModel {
    saw_tools: bool,
}

impl Model for ErgoToolsModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            assert!(request["model"] == "amazon/ergo");
            assert!(request["tools"].as_array().is_some_and(|t| t.len() == 2));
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

struct DirectTieModel {
    saw_no_tools: bool,
}

impl Model for DirectTieModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            assert!(request["model"] == "qwen/qwen4-35b-a3b");
            assert!(request.get("tools").is_none());
            assert!(
                request.get("tool_choice").is_none(),
                "tie model must stay in direct mode without tools: {request}"
            );
            self.saw_no_tools = true;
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
