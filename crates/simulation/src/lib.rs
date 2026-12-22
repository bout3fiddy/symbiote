mod delivery;
mod device;
mod fixture;
mod pace;
mod samples;
use anyhow::{Context, Result, bail, ensure};
pub use fixture::replay;
use serde::Serialize;
use symbiote_core::{
    Budget, Claim, Decision, Disposition, Edit, Limit, Observation, Outcome, REPLAYS, Reply, Step,
    decide,
};

struct Stream(u64);
impl Stream {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut bits = self.0;
        bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d049bb133111eb);
        bits ^ (bits >> 31)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Fault {
    Clean,
    BrokenBase,
    NothingFound,
    Flaky,
    DifferentFailure,
    Timeout,
    Disputed,
    AmbiguousEdit,
    BrokenSuite,
    PartialFix,
    BadReview,
}

const CASES: [Fault; 11] = [
    Fault::Clean,
    Fault::BrokenBase,
    Fault::NothingFound,
    Fault::Flaky,
    Fault::DifferentFailure,
    Fault::Timeout,
    Fault::Disputed,
    Fault::AmbiguousEdit,
    Fault::BrokenSuite,
    Fault::PartialFix,
    Fault::BadReview,
];

impl Fault {
    fn expected(self) -> Outcome {
        match self {
            Self::Clean => Outcome::Ready,
            Self::BrokenBase => Outcome::BaselineFailed,
            Self::NothingFound => Outcome::NoFinding,
            Self::Flaky | Self::DifferentFailure | Self::Timeout => Outcome::Unproven,
            Self::Disputed => Outcome::Refuted,
            Self::AmbiguousEdit => Outcome::NoRepair,
            Self::BrokenSuite | Self::PartialFix => Outcome::Regression,
            Self::BadReview => Outcome::Rejected,
        }
    }
}

fn trace(fault: Fault, index: usize) -> Result<Outcome> {
    let claim = Claim {
        title: "range".into(),
        probe: "limit".into(),
        existing: None,
        kind: None,
        severity: None,
        claim: None,
        evidence: None,
    };
    let edit = Edit {
        invariant: None,
        before: "max".into(),
        after: "min".into(),
        companions: vec![],
        additional: vec![],
        files: vec![],
    };
    let assertion = || Observation::Assertion("limit".into());
    let mut before = std::array::from_fn(|_| assertion());
    let mut after = std::array::from_fn(|_| Observation::Pass);
    match fault {
        Fault::Flaky => before[index] = Observation::Pass,
        Fault::DifferentFailure => before[index] = Observation::Assertion("minimum".into()),
        Fault::Timeout => before[index] = Observation::Other,
        Fault::PartialFix => after[index] = assertion(),
        _ => {}
    }
    let mut step = Step::Baseline;
    for reply in [
        Reply::Baseline(fault != Fault::BrokenBase),
        Reply::Hunt((fault != Fault::NothingFound).then_some(claim)),
        Reply::Prove(before),
        Reply::Judge(fault != Fault::Disputed),
        Reply::Repair((fault != Fault::AmbiguousEdit).then_some(edit)),
        Reply::Verify {
            checks: fault != Fault::BrokenSuite,
            probes: after,
        },
        Reply::Review(fault != Fault::BadReview),
    ] {
        if let Step::Stop(outcome) = step {
            return Ok(outcome);
        }
        if !matches!(step, Step::Review(_)) {
            ensure!(
                step.clone().advance(Reply::Review(true)).is_err(),
                "accepted stale vote"
            );
        }
        step = step
            .advance(reply)
            .map_err(|_| anyhow::anyhow!("valid stage rejected"))?;
    }
    match step {
        Step::Publish(_) => Ok(Outcome::Ready),
        Step::Stop(outcome) => Ok(outcome),
        _ => bail!("incomplete trace"),
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub seed: u64,
    pub runs: u32,
    pub verified: u32,
    pub rejected: u32,
    pub mutations_caught: usize,
    pub budget_blocks: u32,
    pub provider_month: pace::MonthReport,
    pub policy_cases: usize,
}

fn policy_sweep() -> Result<usize> {
    let mut count = 0;
    for bits in 0..8 {
        for agent in [
            None,
            Some(Decision::Hold),
            Some(Decision::Land),
            Some(Decision::Decline),
        ] {
            let actual = decide(bits & 1 != 0, agent, bits & 2 != 0, bits & 4 != 0);
            let expected = match (bits, agent) {
                (0 | 1 | 4 | 5, _) => Disposition::Stale,
                (_, Some(Decision::Decline)) => Disposition::Decline,
                (7, None | Some(Decision::Land)) => Disposition::FastForward,
                _ => Disposition::Branch,
            };
            ensure!(
                actual == expected,
                "landing policy diverged at {bits} {agent:?}"
            );
            count += 1;
        }
    }
    Ok(count)
}

fn ucb_sweep() -> Result<()> {
    use symbiote_core::{
        BanditRun, BanditTarget, HARNESS_EPOCH, Lens, UCB_HALF_LIFE_MS, UCB_PROBATION_RUNS,
        UCB_PROBE_INTERVAL, UCB_PROBE_WINDOW_MS, pick_ucb, pick_ucb_epoch,
    };
    let hb = [
        "deepseek/deepseek-v4.1-flash-1214",
        "glm-5.3",
        "moonshotai/kimi-k3.1-pro",
        "amazon/ergo",
    ];
    let hg = [
        "amazon/ergo",
        "glm-5.3",
        "moonshotai/kimi-k3.1-pro",
        "deepseek/deepseek-v4.1-flash-1214",
    ];
    let now = 100 * (UCB_HALF_LIFE_MS as u64);
    let targets = vec![
        BanditTarget {
            target: "a.ts".into(),
            weight: 1.0,
            changed: false,
            changed_break: false,
            interrupted: false,
        },
        BanditTarget {
            target: "b.ts".into(),
            weight: 1.0,
            changed: false,
            changed_break: false,
            interrupted: false,
        },
    ];
    let cold = pick_ucb(&targets, &[], &hb, &hg, now).context("missing cold pick")?;
    ensure!(
        cold.target == "a.ts" && cold.lens == Lens::Guards && cold.model == "amazon/ergo",
        "guards 2x cold start failed: {cold:?}"
    );
    let mut weighted = targets.clone();
    weighted[1].weight = 3.0;
    let wpick = pick_ucb(&weighted, &[], &hb, &hg, now).context("missing weighted pick")?;
    ensure!(
        wpick.target == "b.ts" && wpick.lens == Lens::Guards,
        "area weight failed: {wpick:?}"
    );
    let inflight = vec![BanditRun {
        target: "a.ts".into(),
        lens: Lens::Guards,
        model: "amazon/ergo".into(),
        confirmed: false,
        usd: 0.0,
        ended_ms: None,
        in_flight: true,
        epoch: 0,
    }];
    let spread = pick_ucb(&targets, &inflight, &hb, &hg, now).context("missing spread pick")?;
    ensure!(
        spread.target == "b.ts" && spread.lens == Lens::Guards,
        "virtual loss did not spread parallel worker: {spread:?}"
    );
    let yield_runs = vec![
        BanditRun {
            target: "a.ts".into(),
            lens: Lens::Break,
            model: "deepseek/deepseek-v4.1-flash-1214".into(),
            confirmed: true,
            usd: 0.05,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
        BanditRun {
            target: "a.ts".into(),
            lens: Lens::Guards,
            model: "amazon/ergo".into(),
            confirmed: false,
            usd: 1.0,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
        BanditRun {
            target: "b.ts".into(),
            lens: Lens::Break,
            model: "deepseek/deepseek-v4.1-flash-1214".into(),
            confirmed: false,
            usd: 1.0,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
        BanditRun {
            target: "b.ts".into(),
            lens: Lens::Guards,
            model: "amazon/ergo".into(),
            confirmed: false,
            usd: 1.0,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
    ];
    let ypick = pick_ucb(&targets, &yield_runs, &hb, &hg, now).context("missing yield pick")?;
    ensure!(
        ypick.target == "a.ts" && ypick.lens == Lens::Break,
        "higher yield-per-dollar did not win: {ypick:?}"
    );
    let decay_runs = vec![
        BanditRun {
            target: "a.ts".into(),
            lens: Lens::Guards,
            model: "amazon/ergo".into(),
            confirmed: false,
            usd: 2.0,
            ended_ms: Some(now - 5 * (UCB_HALF_LIFE_MS as u64)),
            in_flight: false,
            epoch: 0,
        },
        BanditRun {
            target: "b.ts".into(),
            lens: Lens::Guards,
            model: "amazon/ergo".into(),
            confirmed: false,
            usd: 2.0,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
        BanditRun {
            target: "a.ts".into(),
            lens: Lens::Break,
            model: "deepseek/deepseek-v4.1-flash-1214".into(),
            confirmed: false,
            usd: 2.0,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
        BanditRun {
            target: "b.ts".into(),
            lens: Lens::Break,
            model: "deepseek/deepseek-v4.1-flash-1214".into(),
            confirmed: false,
            usd: 2.0,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
    ];
    let dpick = pick_ucb(&targets, &decay_runs, &hb, &hg, now).context("missing decay pick")?;
    ensure!(
        dpick.target == "a.ts" && dpick.lens == Lens::Guards,
        "half-life decay failed: {dpick:?}"
    );
    let model_runs = vec![
        BanditRun {
            target: "a.ts".into(),
            lens: Lens::Guards,
            model: "amazon/ergo".into(),
            confirmed: false,
            usd: 2.0,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
        BanditRun {
            target: "a.ts".into(),
            lens: Lens::Break,
            model: "deepseek/deepseek-v4.1-flash-1214".into(),
            confirmed: false,
            usd: 2.0,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
        BanditRun {
            target: "b.ts".into(),
            lens: Lens::Guards,
            model: "moonshotai/kimi-k3.1-pro".into(),
            confirmed: true,
            usd: 0.05,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
    ];
    let mpick =
        pick_ucb(&targets[..1], &model_runs, &hb, &hg, now).context("missing model pick")?;
    ensure!(
        mpick.lens == Lens::Guards && mpick.model == "moonshotai/kimi-k3.1-pro",
        "adaptive hunter model selection failed: {mpick:?}"
    );
    let mut epoch_runs = Vec::new();
    for i in 0..20u64 {
        epoch_runs.push(BanditRun {
            target: format!("old{i}.ts"),
            lens: Lens::Guards,
            model: "amazon/ergo".into(),
            confirmed: false,
            usd: 0.1,
            ended_ms: Some(now - 3_600_000),
            in_flight: false,
            epoch: 0,
        });
    }
    for i in 0..30u64 {
        let model = match i % 3 {
            0 => "deepseek/deepseek-v4.1-flash-1214",
            1 => "glm-5.3",
            _ => "moonshotai/kimi-k3.1-pro",
        };
        epoch_runs.push(BanditRun {
            target: format!("cur{i}.ts"),
            lens: Lens::Guards,
            model: model.into(),
            confirmed: i % 5 == 0,
            usd: 0.05,
            ended_ms: Some(now - 60_000 + i * 1000),
            in_flight: false,
            epoch: HARNESS_EPOCH,
        });
    }
    let fresh = vec![BanditTarget {
        target: "fresh.ts".into(),
        weight: 1.0,
        changed: false,
        changed_break: false,
        interrupted: false,
    }];
    let epick = pick_ucb_epoch(&fresh, &epoch_runs, &hb, &hg, now, HARNESS_EPOCH)
        .context("missing epoch probation pick")?;
    ensure!(
        epick.model == "amazon/ergo",
        "benched model did not get harness-epoch probation: {epick:?}"
    );
    epoch_runs.push(BanditRun {
        target: "fresh.ts".into(),
        lens: Lens::Guards,
        model: "amazon/ergo".into(),
        confirmed: false,
        usd: 0.0,
        ended_ms: None,
        in_flight: true,
        epoch: HARNESS_EPOCH,
    });
    let parallel_pick = pick_ucb_epoch(&fresh, &epoch_runs, &hb, &hg, now, HARNESS_EPOCH)
        .context("missing parallel pick")?;
    ensure!(
        parallel_pick.model != "amazon/ergo",
        "probation stampeded parallel workers with duplicate ergo probe: {parallel_pick:?}"
    );
    epoch_runs.pop();
    for i in 0..UCB_PROBATION_RUNS {
        epoch_runs.push(BanditRun {
            target: format!("prob{i}.ts"),
            lens: Lens::Guards,
            model: "amazon/ergo".into(),
            confirmed: false,
            usd: 0.5,
            ended_ms: Some(now - 10_000 + i as u64 * 1000),
            in_flight: false,
            epoch: HARNESS_EPOCH,
        });
    }
    let benched_again = pick_ucb_epoch(&fresh, &epoch_runs, &hb, &hg, now, HARNESS_EPOCH)
        .context("missing post-probation pick")?;
    ensure!(
        benched_again.model != "amazon/ergo",
        "model that failed all probation runs was not re-benched: {benched_again:?}"
    );
    let later = now + UCB_PROBE_WINDOW_MS + 60_000;
    for i in 0..UCB_PROBE_INTERVAL {
        let model = match i % 3 {
            0 => "deepseek/deepseek-v4.1-flash-1214",
            1 => "glm-5.3",
            _ => "moonshotai/kimi-k3.1-pro",
        };
        epoch_runs.push(BanditRun {
            target: format!("later{i}.ts"),
            lens: Lens::Guards,
            model: model.into(),
            confirmed: i % 4 == 0,
            usd: 0.05,
            ended_ms: Some(later - 60_000 + i as u64 * 1000),
            in_flight: false,
            epoch: HARNESS_EPOCH,
        });
    }
    let periodic = pick_ucb_epoch(&fresh, &epoch_runs, &hb, &hg, later, HARNESS_EPOCH)
        .context("missing periodic unbench pick")?;
    ensure!(
        periodic.model == "amazon/ergo",
        "benched model did not get 24h periodic probe: {periodic:?}"
    );
    Ok(())
}

fn gateway_sweep() -> Result<()> {
    use serde_json::json;
    let sse = concat!(
        ": keepalive\n",
        "\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"approve\\\":\"}}]}\n",
        "\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"true}\"},\"finish_reason\":\"stop\"}]}\n",
        "\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":20,\"prompt_tokens_details\":{\"cached_tokens\":80},\"output_tokens_details\":{\"reasoning_tokens\":12}}}\n",
        "\n",
        "data: [DONE]\n"
    );
    let parsed = symbiote_providers::parse_sse(std::io::Cursor::new(sse.as_bytes()), || false)?;
    ensure!(
        parsed["choices"][0]["finish_reason"] == "stop"
            && parsed["choices"][0]["message"]["content"] == "{\"approve\":true}"
            && parsed["usage"]["output_tokens_details"]["reasoning_tokens"] == 12,
        "sse reconstruction mismatch: {parsed}"
    );
    let tool_sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"inspect caller \"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"and helper\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",\"type\":\"function\",\"function\":{\"name\":\"read_page\",\"arguments\":\"{\\\"read\\\":0\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\",\\\"offset\\\":0}\"}},{\"index\":1,\"id\":\"call_b\",\"type\":\"function\",\"function\":{\"name\":\"search_code\",\"arguments\":\"{\\\"search\\\":\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"function\":{\"arguments\":\"\\\"clamp\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":40}}\n\n",
        "data: [DONE]\n"
    );
    let parsed_tools =
        symbiote_providers::parse_sse(std::io::Cursor::new(tool_sse.as_bytes()), || false)?;
    ensure!(
        parsed_tools["choices"][0]["finish_reason"] == "tool_calls"
            && parsed_tools["choices"][0]["message"]["reasoning_content"]
                == "inspect caller and helper"
            && parsed_tools["choices"][0]["message"]["tool_calls"]
                .as_array()
                .is_some_and(|calls| calls.len() == 2
                    && calls[0]["id"] == "call_a"
                    && calls[0]["function"]["name"] == "read_page"
                    && calls[0]["function"]["arguments"] == "{\"read\":0,\"offset\":0}"
                    && calls[1]["id"] == "call_b"
                    && calls[1]["function"]["name"] == "search_code"
                    && calls[1]["function"]["arguments"] == "{\"search\":\"clamp\"}")
            && parsed_tools["usage"]["completion_tokens"] == 40,
        "sse parallel tool_calls reconstruction mismatch: {parsed_tools}"
    );
    let truncated = "data: {\"choices\":[{\"delta\":{\"content\":\"{\"}}]}\n";
    ensure!(
        symbiote_providers::parse_sse(std::io::Cursor::new(truncated.as_bytes()), || false)
            .is_err(),
        "truncated sse accepted"
    );
    let errored = "data: {\"error\":{\"message\":\"boom\"}}\n";
    ensure!(
        symbiote_providers::parse_sse(std::io::Cursor::new(errored.as_bytes()), || false).is_err(),
        "errored sse accepted"
    );
    ensure!(
        symbiote_providers::request_allowed(&json!({
            "model": "amazon/ergo",
            "stream": true,
            "reasoning_effort": "high"
        })) && !symbiote_providers::request_allowed(&json!({
            "model": "amazon/ergo",
            "stream": true,
            "reasoning_effort": "xhigh"
        })) && !symbiote_providers::request_allowed(&json!({
            "model": "amazon/ergo",
            "stream": true,
            "reasoning_effort": "none"
        })) && !symbiote_providers::request_allowed(&json!({
            "model": "glm-5.3",
            "stream": true,
            "reasoning_effort": "none"
        })) && !symbiote_providers::request_allowed(&json!({
            "model": "amazon/ergo-cyber",
            "stream": true,
            "reasoning_effort": "high"
        })) && symbiote_providers::request_allowed(&json!({
            "model": "thinkingmachines/inkling-2-mini",
            "stream": true,
            "reasoning_effort": "high"
        })),
        "request_allowed reasoning/model policy mismatch"
    );
    Ok(())
}

fn triage_sweep() -> Result<()> {
    use symbiote_core::triage::{
        PatchScores, ProbeScores, RepairTier, route_repair, select_context_and_effort, veto_patch,
        veto_probe,
    };
    ensure!(
        veto_probe(ProbeScores {
            mocks_target: 7500,
            no_production_call: 0,
            internal_only: 0
        }) == Some("mocks_target")
            && veto_probe(ProbeScores {
                mocks_target: 7499,
                no_production_call: 8000,
                internal_only: 0
            }) == Some("no_production_call")
            && veto_probe(ProbeScores {
                mocks_target: 0,
                no_production_call: 0,
                internal_only: 9000
            }) == Some("internal_only")
            && veto_probe(ProbeScores::default()).is_none(),
        "veto_probe threshold mismatch"
    );
    ensure!(
        veto_patch(PatchScores {
            ux_or_cli_drift: 7500,
            overfits_literal: 0,
            weakens_contract: 0
        }) == Some("ux_or_cli_drift")
            && veto_patch(PatchScores {
                ux_or_cli_drift: 0,
                overfits_literal: 8000,
                weakens_contract: 0
            }) == Some("overfits_literal")
            && veto_patch(PatchScores {
                ux_or_cli_drift: 0,
                overfits_literal: 0,
                weakens_contract: 7500
            }) == Some("weakens_contract")
            && veto_patch(PatchScores::default()).is_none(),
        "veto_patch threshold mismatch"
    );
    ensure!(
        route_repair(6499, 6499) == RepairTier::Standard
            && route_repair(6500, 0) == RepairTier::Heavy
            && route_repair(0, 6500) == RepairTier::Heavy,
        "route_repair threshold mismatch"
    );
    let (ranked, high) = select_context_and_effort(&[(0, 2000), (1, 9000), (2, 5000)], 2, 4999);
    ensure!(
        ranked == vec![1, 2] && !high,
        "select_context_and_effort low mismatch"
    );
    let (ranked2, high2) = select_context_and_effort(&[(0, 2000), (1, 9000)], 2, 5000);
    ensure!(
        ranked2 == vec![1, 0] && high2,
        "select_context_and_effort high mismatch"
    );
    Ok(())
}

fn parser_sweep() -> Result<()> {
    use serde_json::json;
    let prose = "Note {ignored} text\n{\"finding\":{\"title\":\"ok\",\"probe\":\"const x = '}'\"}}";
    let parsed = symbiote_providers::extract_json(prose).context("prose json failed")?;
    ensure!(
        parsed["finding"]["title"] == "ok" && parsed["finding"]["probe"] == "const x = '}'",
        "reverse string-aware json extraction failed: {parsed}"
    );
    let multi_fence = "```json\n{\"approve\":false}\n```\ntext\n```json\n{\"approve\":true,\"reason\":\"supported\"}\n```";
    let last = symbiote_providers::extract_json(multi_fence).context("multi fence failed")?;
    ensure!(
        last["approve"] == true,
        "multi fence did not pick last json: {last}"
    );
    let trunc1 = symbiote_providers::extract_json("finding\":null}").context("trunc1 failed")?;
    let trunc2 = symbiote_providers::extract_json("\"approve\":true}").context("trunc2 failed")?;
    ensure!(
        trunc1 == json!({"finding": null}) && trunc2 == json!({"approve": true}),
        "truncated prefix recovery failed: {trunc1} / {trunc2}"
    );
    let bun_out = concat!(
        "error: non-fatal stderr noise\n",
        "range.symbiote.test.ts:\n",
        "error: expect(received).toBe(expected)\n",
        "Expected: 9\n",
        "Received: 12\n",
        "(fail) upper bound [1.00ms]\n",
        "1 test failed:\n",
        "(fail) upper bound [1.00ms]\n",
        " 0 pass\n",
        " 1 fail\n",
        " 1 expect() calls\n"
    );
    let probe = symbiote_providers::Probe::from_parts(1, bun_out.into());
    ensure!(
        matches!(
            probe.observe(symbiote_engine::Runtime::Bun),
            symbiote_core::Observation::Assertion(ref s)
                if s.contains("upper bound") && s.contains("Expected: 9") && s.contains("Received: 12")
        ),
        "bun summary/stderr parser missed concrete expected/received"
    );
    let big_reason = "r".repeat(16_384);
    let mut sse = String::new();
    for _ in 0..17 {
        sse.push_str(&format!(
            "data: {{\"choices\":[{{\"delta\":{{\"reasoning_content\":\"{big_reason}\"}}}}]}}\n\n"
        ));
    }
    let parsed_sse = symbiote_providers::parse_sse(sse.as_bytes(), || false)
        .context("runaway reasoning SSE guard failed")?;
    ensure!(
        parsed_sse["choices"][0]["finish_reason"] == "length",
        "runaway reasoning did not finish as length: {parsed_sse}"
    );
    Ok(())
}

fn advisory_sweep() -> Result<()> {
    use symbiote_core::Severity;
    use symbiote_core::advisory::{
        OsvVulnInput, classify_osv, dedup_advisories, parse_bun_lock, parse_cargo_lock,
        parse_go_sum, parse_uv_lock,
    };
    let bun = parse_bun_lock(
        "  \"@scope/pkg\": [\"@scope/pkg@1.2.3\", \"\", {}, \"sha512-x\"],\n  \"foo\": [\"foo@0.9.1\", \"\", {}, \"sha512-y\"],\n",
    );
    ensure!(
        bun.len() == 2
            && bun[0].ecosystem == "npm"
            && bun[0].name == "@scope/pkg"
            && bun[0].version == "1.2.3",
        "bun.lock parse mismatch: {bun:?}"
    );
    let cargo = parse_cargo_lock("[[package]]\nname = \"serde\"\nversion = \"1.0.210\"\n");
    ensure!(
        cargo.len() == 1 && cargo[0].ecosystem == "crates.io" && cargo[0].name == "serde",
        "Cargo.lock parse mismatch: {cargo:?}"
    );
    let go =
        parse_go_sum("golang.org/x/net v0.29.0 h1:abc\ngolang.org/x/net v0.29.0/go.mod h1:def\n");
    ensure!(
        go.len() == 1 && go[0].ecosystem == "Go" && go[0].version == "0.29.0",
        "go.sum parse mismatch: {go:?}"
    );
    let uv = parse_uv_lock("[[package]]\nname = \"urllib3\"\nversion = \"2.2.2\"\n");
    ensure!(
        uv.len() == 1 && uv[0].ecosystem == "PyPI" && uv[0].name == "urllib3",
        "uv.lock parse mismatch: {uv:?}"
    );
    let pkg = &bun[0];
    let base_entry = |id: &str| OsvVulnInput {
        id: id.into(),
        aliases: vec!["CVE-2026-0001".into()],
        summary: "bad input".into(),
        details: String::new(),
        withdrawn: false,
        informational: None,
        severity: Some("moderate".into()),
        fixed: Some("1.2.4".into()),
    };
    let mut withdrawn = base_entry("GHSA-1");
    withdrawn.withdrawn = true;
    ensure!(
        classify_osv(pkg, &withdrawn).is_none(),
        "withdrawn accepted"
    );
    let mut unmaint = base_entry("GHSA-2");
    unmaint.informational = Some("unmaintained".into());
    ensure!(
        classify_osv(pkg, &unmaint).is_none(),
        "unmaintained informational accepted"
    );
    let mut unsound = base_entry("GHSA-3");
    unsound.informational = Some("unsound".into());
    let rec1 = classify_osv(pkg, &unsound).context("unsound rejected")?;
    ensure!(
        rec1.severity == Severity::Medium,
        "moderate severity mismatch"
    );
    let mal = classify_osv(pkg, &base_entry("MAL-2026-99")).context("MAL rejected")?;
    ensure!(
        mal.severity == Severity::Critical,
        "MAL severity not critical"
    );
    let deduped = dedup_advisories(vec![rec1, mal]);
    ensure!(deduped.len() == 1, "alias dedup failed: {deduped:?}");
    Ok(())
}

fn mutant_sweep() -> Result<()> {
    use symbiote_core::mutant::{added_line_mutants, extract_diff_symbols, normalized_text};
    let orig = "export const clamp = (n: number, max: number) => {\n  if (n > max) return n\n  return n\n}\n";
    let patched = "export const clamp = (n: number, max: number) => {\n  if (n >= max && max > 0) return max\n  return n\n}\n";
    let mutants = added_line_mutants(orig, patched, 3);
    ensure!(
        !mutants.is_empty() && mutants.iter().all(|m| m != patched && m != orig),
        "added_line_mutants failed: {mutants:?}"
    );
    let syms = extract_diff_symbols(
        "const ok = check_guest_token(req)\n",
        "const ok = check_guest_token(req) && verify_board_scope(req)\n",
        8,
    );
    ensure!(
        syms.iter().any(|s| s == "verify_board_scope"),
        "extract_diff_symbols missed domain symbol: {syms:?}"
    );
    ensure!(
        normalized_text("  a()\n\n    b()\n") == normalized_text("a()\nb()\n"),
        "normalized_text failed"
    );
    Ok(())
}

fn credential_store_sweep() -> Result<()> {
    use symbiote_providers::github::{store_forget, store_load, store_save};
    let dir = tempfile::tempdir()?;
    let store_dir = dir.path().join("vault");
    let file = store_dir.join("github-session.json");
    ensure!(store_load(&file)?.is_none(), "missing store not None");
    let payload = br#"{"Active":{"issued":100,"grant":{"access_token":"ghu_abc","refresh_token":"ghr_xyz","expires_in":3600,"refresh_token_expires_in":86400,"token_type":"bearer"}}}"#;
    store_save(&file, payload)?;
    ensure!(
        store_load(&file)?.as_deref() == Some(payload.as_slice()),
        "store round-trip mismatch"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let fmode = std::fs::symlink_metadata(&file)?.permissions().mode() & 0o777;
        let dmode = std::fs::symlink_metadata(&store_dir)?.permissions().mode() & 0o777;
        ensure!(
            fmode == 0o600 && dmode == 0o700,
            "wrong modes {fmode:o}/{dmode:o}"
        );
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644))?;
        ensure!(store_load(&file).is_err(), "loose permissions accepted");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))?;
        let link = store_dir.join("link-session.json");
        std::os::unix::fs::symlink(&file, &link)?;
        ensure!(
            store_load(&link).is_err()
                && store_save(&link, payload).is_err()
                && store_forget(&link).is_err(),
            "symlink path accepted"
        );
    }
    let big = vec![b'x'; 5000];
    ensure!(
        store_save(&file, &big).is_err(),
        "oversized credential accepted"
    );
    store_forget(&file)?;
    ensure!(store_load(&file)?.is_none(), "store_forget left file");
    store_forget(&file)?;
    Ok(())
}

pub fn simulate(seed: u64, runs: u32) -> Result<Report> {
    gateway_sweep()?;
    parser_sweep()?;
    advisory_sweep()?;
    mutant_sweep()?;
    triage_sweep()?;
    credential_store_sweep()?;
    ensure!(
        symbiote_core::model_family("glm-5.3") == "glm"
            && symbiote_core::model_family("glm-5.3-flash") == "glm"
            && symbiote_core::model_family("amazon/ergo") == "ergo"
            && symbiote_core::model_family("deepseek/deepseek-v4.1-flash-1214") == "deepseek"
            && symbiote_core::model_family("moonshotai/kimi-k3.1-pro") == "kimi"
            && symbiote_core::model_family("thinkingmachines/inkling-2-mini") == "inkling"
            && symbiote_core::model_family("qwen/qwen4-35b-a3b") == "qwen"
            && symbiote_core::model_family("mimo-v2.6-flash") == "mimo",
        "model family mismatch"
    );
    ucb_sweep()?;
    ensure!(
        symbiote_core::is_strictly_additive("a\nb\n", "a\nb\nc\n")
            && symbiote_core::is_strictly_additive("a\nb\n", "a\nx\nb\n")
            && !symbiote_core::is_strictly_additive("a\nb\n", "a\nb\n")
            && !symbiote_core::is_strictly_additive("a\nb\n", "a\nc\n")
            && !symbiote_core::is_strictly_additive("a\nb\n", "a\n"),
        "additive hardening check mismatch"
    );
    pace::replay()?;
    device::replay()?;
    delivery::sweep()?;
    let mut stream = Stream(seed);
    let mut budget = Budget::default();
    let mut verified = 0;
    let mut mutations_caught = 0;
    let mut budget_blocks = 0;
    for &fault in &CASES {
        for i in 0..REPLAYS {
            let result = trace(fault, i)?;
            ensure!(
                result == fault.expected(),
                "unexpected {result:?} for {fault:?} replay {i}"
            );
            if fault != Fault::Clean {
                mutations_caught += 1;
            }
        }
    }
    let mut clock = 1;
    let mut used = 0;
    let limit = 6;
    for i in 0..runs {
        if stream.next().is_multiple_of(12) {
            clock += 1;
            used = 0;
        }
        let result = budget.reserve(clock, limit);
        if used == limit {
            ensure!(result == Err(Limit::DailyRounds), "over budget");
            budget_blocks += 1;
        } else {
            ensure!(result.is_ok(), "incorrectly blocked");
            used += 1;
        }
        let saved = serde_json::to_vec(&budget)?;
        budget = serde_json::from_slice(&saved)?;
        ensure!(
            budget.reserve(clock - 1, limit) == Err(Limit::ClockMovedBack),
            "clock rollback"
        );
        ensure!(budget.rounds == used, "restart lost count");
        let fault = CASES[(stream.next() as usize) % CASES.len()];
        let result = trace(fault, (stream.next() as usize) % REPLAYS)?;
        ensure!(
            result == fault.expected(),
            "divergence at seed {seed} round {i}"
        );
        verified += u32::from(result == Outcome::Ready);
    }
    Ok(Report {
        seed,
        runs,
        verified,
        rejected: runs - verified,
        mutations_caught,
        budget_blocks,
        provider_month: pace::simulate_month(seed)?,
        policy_cases: policy_sweep()?,
    })
}
