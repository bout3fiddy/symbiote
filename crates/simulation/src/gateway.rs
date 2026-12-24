use anyhow::{Context, Result};
use serde_json::json;
use symbiote_core::pace::Account;
use symbiote_providers::boundless::{listed, parse_sse, request_allowed};
use symbiote_providers::catalog;

pub(super) fn replay() -> Result<()> {
    events()?;
    parallel_tools()?;
    request_policy();
    context_policy()?;
    parser_sweep()
}

fn context_policy() -> Result<()> {
    use symbiote_providers::boundless::encode;
    use symbiote_providers::catalog::{DEEPSEEK, resolve};
    use symbiote_providers::model::{Message, Request};
    let profile = resolve(DEEPSEEK).context("missing discovery profile")?;
    let request = Request {
        profile,
        messages: &[Message::User("small".into())],
        effort: profile.effort(symbiote_providers::model::Effort::High, false),
        max_tokens: profile.tokens_max,
        can_call: false,
        can_test: false,
    };
    let encoded = encode(request)?;
    assert_eq!(encoded["messages"][0]["content"], "small");
    assert_eq!(encoded["max_tokens"], profile.tokens_max);
    assert_eq!(encoded["tool_choice"], "none");
    assert_eq!(encoded["tools"].as_array().map(Vec::len), Some(2));
    let oversize = Request {
        max_tokens: profile.tokens_max + 1,
        ..request
    };
    assert!(encode(oversize).is_err());
    let escaped = Message::User("\\".repeat(profile.context_bytes_max / 2));
    let full = Request {
        messages: &[escaped],
        ..request
    };
    assert!(encode(full).is_err());
    Ok(())
}

fn request_policy() {
    for (model, effort, allowed) in [
        ("amazon/ergo", "high", true),
        ("amazon/ergo", "xhigh", false),
        ("amazon/ergo", "none", false),
        ("glm-5.3", "none", false),
        ("amazon/ergo-cyber", "high", false),
        ("thinkingmachines/inkling-2-mini", "high", true),
    ] {
        let request = json!({"model":model, "stream":true, "reasoning_effort":effort});
        assert_eq!(request_allowed(&request), allowed, "{model} {effort}");
    }
}

fn events() -> Result<()> {
    let sse = concat!(
        ": keepalive\n",
        "\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"approve\\\":\"}}]}\n",
        "\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"true}\"},\"finish_reason\":\"stop\"}]}\n",
        "\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":100,\
            \"completion_tokens\":20,\
            \"prompt_tokens_details\":{\"cached_tokens\":80},\
            \"output_tokens_details\":{\"reasoning_tokens\":12}}}\n",
        "\n",
        "data: [DONE]\n"
    );
    let parsed = parse_sse(std::io::Cursor::new(sse.as_bytes()), |_| false)?;
    assert!(parsed["choices"][0]["finish_reason"] == "stop");
    assert!(parsed["choices"][0]["message"]["content"] == "{\"approve\":true}");
    assert!(
        parsed["usage"]["output_tokens_details"]["reasoning_tokens"] == 12,
        "sse reconstruction mismatch: {parsed}"
    );
    let mut received = 0;
    let stopped = parse_sse(sse.as_bytes(), |bytes| {
        received = bytes;
        bytes >= 16
    });
    let stopped = stopped.expect_err("kept reading an answer nobody needs");
    assert!(stopped.is::<symbiote_engine::BudgetStop>());
    assert_eq!(received, 16);
    lost_answer()?;
    let truncated = "data: {\"choices\":[{\"delta\":{\"content\":\"{\"}}]}\n";
    let errored = "data: {\"error\":{\"message\":\"boom\"}}\n";
    for body in [truncated, errored] {
        let failure = parse_sse(body.as_bytes(), |_| false).expect_err("invalid stream accepted");
        assert!(failure.is::<symbiote_engine::StreamFailure>());
        assert!(!failure.is::<symbiote_engine::BudgetStop>());
    }

    Ok(())
}

fn lost_answer() -> Result<()> {
    const SENT_MS: u64 = 1_709_251_199_000;
    let profile = catalog::resolve(catalog::GLM).context("missing model")?;
    let mut sent = Account::new(SENT_MS).send(profile.id, SENT_MS);
    let row = |model: &str, output: u32, at: &str, duration_ms: u64| {
        json!({"model":model, "created_at":at, "duration_ms":duration_ms, "input_tokens":1_000,
            "cached_tokens":800, "output_tokens":output, "reasoning_tokens":3, "cost":0})
    };
    let (leap_day, next_day) = ("2024-02-29T23:59:59.200Z", "2024-03-01T00:00:02.200Z");
    let list = json!({"data":[
        row(profile.id, 40, next_day, 9_000),
        row(profile.id, 7, leap_day, 5_100),
        row(profile.id, 9, next_day, 4_800),
        row(catalog::DEEPSEEK, 5, leap_day, 5_300),
    ]});
    for (spent_ms, output) in [(Some(5_500), 7), (Some(8_000), 9), (None, 40)] {
        sent.ended_ms = spent_ms.map(|ms: u64| SENT_MS + ms);
        let found = listed(profile, &list, &sent)?.context("missed its own row")?;
        assert_eq!(found.output_tokens, Some(output), "{spent_ms:?}");
        let price = profile.estimate_nano_usd(1_000, 800, output);
        assert_eq!(found.estimated_nano_usd, price);
        assert!(found.reported_usd.is_none(), "took a flat plan for free");
    }
    let others = json!({"data":[row(catalog::DEEPSEEK, 5, leap_day, 2_000)]});
    assert!(listed(profile, &others, &sent)?.is_none());
    sent.ended_ms = Some(SENT_MS + 60_000);
    assert!(
        listed(profile, &list, &sent)?.is_none(),
        "took another request's row"
    );
    for unreadable in ["", "2024-02-29 23:59", "2024-00-29T23:59:59.200Z"] {
        let list = json!({"data":[row(profile.id, 7, unreadable, 5_100)]});
        assert!(
            listed(profile, &list, &sent).is_err(),
            "misread {unreadable}"
        );
    }
    assert!(listed(profile, &json!({"error":"busy"}), &sent).is_err());
    Ok(())
}

fn parallel_tools() -> Result<()> {
    let tool_sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"inspect caller \"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"and helper\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\
            \"id\":\"call_a\",\"type\":\"function\",\
            \"function\":{\"name\":\"read_page\",\
            \"arguments\":\"{\\\"read\\\":0\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\
            \"function\":{\"arguments\":\",\\\"offset\\\":0}\"}},\
            {\"index\":1,\"id\":\"call_b\",\"type\":\"function\",\
            \"function\":{\"name\":\"search_code\",\
            \"arguments\":\"{\\\"search\\\":\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\
            \"function\":{\"arguments\":\"\\\"clamp\\\"}\"}}]},\
            \"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":40}}\n\n",
        "data: [DONE]\n"
    );
    let parsed_tools = parse_sse(std::io::Cursor::new(tool_sse.as_bytes()), |_| false)?;
    assert!(parsed_tools["choices"][0]["finish_reason"] == "tool_calls");
    assert!(
        parsed_tools["choices"][0]["message"]["reasoning_content"] == "inspect caller and helper"
    );
    assert!(
        parsed_tools["choices"][0]["message"]["tool_calls"]
            .as_array()
            .is_some_and(|calls| calls.len() == 2
                && calls[0]["id"] == "call_a"
                && calls[0]["function"]["name"] == "read_page"
                && calls[0]["function"]["arguments"] == "{\"read\":0,\"offset\":0}"
                && calls[1]["id"] == "call_b"
                && calls[1]["function"]["name"] == "search_code"
                && calls[1]["function"]["arguments"] == "{\"search\":\"clamp\"}")
    );
    assert!(
        parsed_tools["usage"]["completion_tokens"] == 40,
        "sse parallel tool_calls reconstruction mismatch: {parsed_tools}"
    );

    Ok(())
}
fn failed_job() {
    use symbiote_providers::github::symptoms;
    let told = |log: &str| symptoms(log)[0].join("|");
    let tests = |log: &str| symptoms(log)[1].join("|");
    let stamped = |lines: &[&str]| {
        let line = |text| format!("2026-01-02T03:04:05.6Z {text}\n");
        lines.iter().map(line).collect::<String>()
    };
    let unit = stamped(&[
        "error: disk full",
        "(pass) keeps a full disk [1.00ms]",
        "\u{1b}[31m+ \"wide.ts:7 (118)\"\u{1b}[39m",
        "at /ci/work/short.test.ts:4:1",
        "(fail) short lines [2.00ms]",
        "(pass) last",
        "1 tests failed:",
        "(fail) short lines [2.00ms]",
    ]);
    assert_eq!(
        told(&unit),
        "(fail) short lines [2.00ms]|+ \"wide.ts:7 (118)\"|at /ci/work/short.test.ts:4:1"
    );
    assert_eq!(tests(&unit), "(fail) short lines [.ms]");
    let browser = stamped(&[
        "  ✘  2 a.ts:7 › keeps focus",
        "  ✓  3 b.ts:9 › opens",
        "  1) a.ts:7 › keeps focus",
        "    Expected: true",
        "    attachment #1: trace",
    ]);
    assert_eq!(told(&browser), "1) a.ts:7 › keeps focus|Expected: true");
    assert_eq!(tests(&browser), ") a.ts: › keeps focus");
    let retried = stamped(&[
        "  1) [web] › a.ts:7 › keeps focus ─────",
        "    Expected: true",
        "    Retry #1 ─────",
        "  12) [web] › b.ts:9 › opens ────",
        "    Expected: 3",
        "  1 failed",
        "    [web] › a.ts:7 › keeps focus ────────",
        "  1 flaky",
        "    [web] › b.ts:9 › opens ────────",
        "  26 passed (1.3m)",
    ]);
    assert_eq!(
        told(&retried),
        "1) [web] › a.ts:7 › keeps focus ─────|Expected: true|Retry #1 ─────"
    );
    assert_eq!(tests(&retried), ") [web] › a.ts: › keeps focus");
    let both = retried.replace("1 flaky", "1 skipped");
    assert_eq!(tests(&both).split('|').count(), 2, "lost a failed test");
    let other = stamped(&[
        "ok",
        "src/a.ts(3,4): error TS2322: no",
        "##[error]exit code 2",
    ]);
    assert_eq!(
        told(&other),
        "src/a.ts(3,4): error TS2322: no|##[error]exit code 2"
    );
    assert_eq!(tests(&other), "");
    let flood: String = (0..99).map(|n| format!("(fail) {n}\n")).collect();
    assert_eq!(symptoms(&flood).map(|lines| lines.len()), [24, 24]);
    assert_eq!(told(""), "");
}

fn parser_sweep() -> Result<()> {
    failed_job();
    let prose = "Note {ignored} text\n{\"finding\":{\"title\":\"ok\",\"probe\":\"const x = '}'\"}}";
    let parsed = symbiote_providers::extract_json(prose).context("prose json failed")?;
    assert!(parsed["finding"]["title"] == "ok");
    assert!(
        parsed["finding"]["probe"] == "const x = '}'",
        "reverse string-aware json extraction failed: {parsed}"
    );
    let multi_fence = "```json\n{\"approve\":false}\n```\ntext\n```json\n\
        {\"approve\":true,\"reason\":\"supported\"}\n```";
    let last = symbiote_providers::extract_json(multi_fence).context("multi fence failed")?;
    assert!(
        last["approve"] == true,
        "multi fence did not pick last json: {last}"
    );
    let trunc1 = symbiote_providers::extract_json("finding\":null}").context("trunc1 failed")?;
    let trunc2 = symbiote_providers::extract_json("\"approve\":true}").context("trunc2 failed")?;
    assert!(trunc1 == json!({"finding": null}));
    assert!(
        trunc2 == json!({"approve": true}),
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
    let observed = |output: String| {
        symbiote_providers::Probe::from_parts(1, output).observe(symbiote_engine::Runtime::Bun)
    };
    let two = bun_out.replace(" 1 fail\n", " 2 fail\n");
    assert_eq!(observed(two), symbiote_core::Observation::Other);
    assert!(
        matches!(
            observed(bun_out.into()),
            symbiote_core::Observation::Assertion(ref s)
                if s.contains("upper bound")
                    && s.contains("Expected: 9")
                    && s.contains("Received: 12")
        ),
        "bun summary/stderr parser missed concrete expected/received"
    );
    let big_reason = "r".repeat(16_384);
    let mut sse = String::new();
    for _ in 0..31 {
        sse.push_str(&format!(
            "data: {{\"choices\":[{{\"delta\":{{\"reasoning_content\":\"{big_reason}\"}}}}]}}\n\n"
        ));
    }
    sse.push_str("data: [DONE]\n");
    let long = parse_sse(sse.as_bytes(), |_| false)?;
    let thought = long["choices"][0]["message"]["reasoning_content"].as_str();
    assert_eq!(
        thought.map(str::len),
        Some(31 * 16_384),
        "threw a long thought away"
    );
    Ok(())
}
