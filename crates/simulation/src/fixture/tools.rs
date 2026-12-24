use super::*;
use symbiote_core::dispatch::SPARES_MAX;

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
    check_context(&ds_plan, &ds_snap)?;
    check_parallel(&ds_plan, &ds_snap)?;
    check_pages(&ds_plan, &ds_snap)?;
    check_search(&ds_plan, &ds_snap)?;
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

fn check_context(plan: &Plan, snapshot: &Snapshot) -> Result<()> {
    let mut team = Team {
        model: LongThoughtModel { calls: 0 },
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut sheet = symbiote_engine::Sheet::default();
    let reply = team.execute(&symbiote_core::Step::Hunt, plan, snapshot, &mut sheet)?;
    assert_eq!(team.model.calls, 10, "started over to look for more");
    let symbiote_core::Reply::Hunt(Some(claim)) = reply else {
        bail!("missing find");
    };
    let repair = Step::Repair(symbiote_core::Proof {
        claim,
        failure: "x".into(),
        judge_reasons: vec![],
    });
    sheet.meter.calls.clear();
    assert!(team.execute(&repair, plan, snapshot, &mut sheet).is_err());
    assert_eq!(
        team.model.calls,
        12 + 3,
        "a long hunt left the repair no room"
    );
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
            assert_eq!(is_warned, self.calls >= 7, "call {}", self.calls);
            let is_forced = request["tool_choice"] == "none";
            let is_ending = matches!(self.calls, 9 | 10);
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

fn check_pages(plan: &Plan, snapshot: &Snapshot) -> Result<()> {
    let file = snapshot.path().join(&plan.context[0]);
    let kept = fixture_text(&file)?;
    let text = format!("{}é{}", "x".repeat(99), "x".repeat(40 * 1024));
    fs::write(&file, text)?;
    let mut team = Team {
        model: PagesModel(vec![], plan.context[0].clone()),
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut sheet = symbiote_engine::Sheet::default();
    let reply = team.execute(&Step::Hunt, plan, snapshot, &mut sheet)?;
    assert_eq!(reply, Reply::Hunt(None));
    let ends = [32 * 1024, 99 + 8 * 1024];
    assert_eq!(team.model.0, ends, "a look into the middle of a file grew");
    fs::write(&file, kept)?;
    Ok(())
}

struct PagesModel(Vec<u64>, String);

impl Model for PagesModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let messages = request["messages"].as_array().context("missing messages")?;
            let mut errors = vec![];
            for page in messages.iter().filter(|m| m["role"] == "tool") {
                let page: Value = serde_json::from_str(page["content"].as_str().unwrap_or(""))?;
                self.0.extend(page["next_byte"].as_u64());
                errors.extend(page["error"].as_str().map(str::to_owned));
            }
            if !self.0.is_empty() {
                assert_eq!(errors, ["unknown tool"]);
                return Ok(response(json!({"finding":null,"covered":"ok"})));
            }
            let calls = [
                ("read_page", json!({"read":"0"})),
                ("read_page", json!({"slot":self.1,"offset":100})),
                ("open_file", json!({"read":"0"})),
            ];
            let calls = calls.map(|(name, arguments)| {
                json!({"id":format!("{name} {arguments}"),"type":"function",
                    "function":{"name":name,"arguments":arguments.to_string()}})
            });
            Ok(json!({"choices":[{"finish_reason":"tool_calls",
                "message":{"content":"","tool_calls":calls}}]}))
        })
    }
}

fn check_search(plan: &Plan, snapshot: &Snapshot) -> Result<()> {
    let file = snapshot.path().join(&plan.context[0]);
    let kept = fixture_text(&file)?;
    let lines = [
        "apple(1)",
        "type Sign = 'x'|'y'",
        "pear = 'x'",
        "first then last",
        "last then first",
    ];
    fs::write(&file, lines.join("\n"))?;
    let asked = vec![
        (json!({"query":"apple|pear"}), vec![1, 3]),
        (json!({"search":"apple|pear","skip":1}), vec![3]),
        (
            json!({"search":"APPLE|PEAR","ignore_case":true}),
            vec![1, 3],
        ),
        (json!({"search":"apple\\(|plum"}), vec![1]),
        (json!({"search":"first.*last"}), vec![4]),
        (json!({"search":"'x'|'y'"}), vec![2]),
        (json!({"search":"pear || plum"}), vec![]),
        (json!({"search":"plum"}), vec![]),
    ];
    let mut team = Team {
        model: SearchModel(asked),
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut sheet = symbiote_engine::Sheet::default();
    let reply = team.execute(&Step::Hunt, plan, snapshot, &mut sheet)?;
    assert_eq!(reply, Reply::Hunt(None));
    fs::write(&file, kept)?;
    Ok(())
}

struct SearchModel(Vec<(Value, Vec<u64>)>);

impl Model for SearchModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let messages = request["messages"].as_array().context("missing messages")?;
            let answers = messages.iter().filter(|m| m["role"] == "tool");
            let answers: Vec<&str> = answers.filter_map(|m| m["content"].as_str()).collect();
            if !answers.is_empty() {
                assert_eq!(answers.len(), self.0.len());
                for (answer, (asked, lines)) in answers.into_iter().zip(&self.0) {
                    let answer: Value = serde_json::from_str(answer)?;
                    let hits = answer["hits"].as_array().context("missing hits")?;
                    let found = hits.iter().filter_map(|hit| hit["line"].as_u64());
                    assert_eq!(&found.collect::<Vec<_>>(), lines, "wrong lines for {asked}");
                }
                return Ok(response(json!({"finding":null,"covered":"ok"})));
            }
            let calls = self.0.iter().enumerate().map(|(index, (asked, _))| {
                let mut asked = asked.clone();
                asked["slot"] = json!(0);
                json!({"id":format!("find_{index}"),"type":"function",
                    "function":{"name":"search_code","arguments":asked.to_string()}})
            });
            Ok(json!({"choices":[{"finish_reason":"tool_calls",
                "message":{"content":"","tool_calls":calls.collect::<Vec<_>>()}}]}))
        })
    }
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
                if request["reasoning_effort"] == "high" {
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
        assert!(request["tools"].as_array().is_some_and(|t| t.len() == 3));
        assert!(request.get("tool_choice").is_none());
        assert!(
            request["reasoning_effort"] == "high",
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
            assert!(request["tools"].as_array().is_some_and(|t| t.len() == 3));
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
