use anyhow::{Result, bail};
use std::path::Path;
use symbiote_engine::{Choice, Meter, Runtime, Workers};
use symbiote_providers::model::{Effort, Finish, Message, Tools, Usage};
use symbiote_providers::{ModelProvider, Request, Response, Sandbox, Team};

pub(super) fn replay() -> Result<()> {
    let mut team = Team {
        model: Local {
            calls: 0,
            failed: None,
        },
        sandbox: Unused,
    };
    let options = [
        Choice {
            runtime: Runtime::Python,
            manifest: "pyproject.toml".into(),
            sources: 2,
        },
        Choice {
            runtime: Runtime::Rust,
            manifest: "Cargo.toml".into(),
            sources: 3,
        },
    ];
    let mut meter = Meter::default();
    let choice = team.choose(&options, &mut meter)?;
    assert_eq!(choice, Runtime::Rust);
    assert_eq!(team.model.calls, 1);
    assert_eq!(meter.input_tokens, Some(12));
    assert_eq!(meter.output_tokens, Some(3));
    assert_eq!(meter.reported_usd, Some(0.0));
    assert_eq!(meter.estimated_nano_usd, None);
    assert_eq!(meter.finish_reason.as_deref(), Some("stop"));
    let out_of_scope = team.choose(&options[..1], &mut Meter::default());
    assert!(out_of_scope.is_err());
    assert_eq!(team.model.calls, 2);

    let mut failed = Meter::default();
    let rejected = team.choose(&options, &mut failed);
    assert!(rejected.is_err());
    assert_eq!(team.model.calls, 3);
    assert_eq!(failed.reason.as_deref(), Some("provider_failure"));
    assert_eq!(failed.input_tokens, Some(40));
    assert_eq!(failed.output_tokens, Some(2));
    assert_eq!(failed.estimated_nano_usd, Some(4_500));
    assert!(failed.reported_usd.is_none());
    assert!(team.model.take_failure_usage().is_none());

    let mut oversized = Meter::default();
    assert!(team.choose(&options, &mut oversized).is_err());
    assert_eq!(oversized.reported_usd, Some(0.125));
    assert_eq!(oversized.input_tokens, Some(40));
    assert_eq!(oversized.reason.as_deref(), Some("provider_failure"));
    assert!(oversized.finish_reason.is_none());
    let mut invalid_cost = Meter::default();
    assert!(team.choose(&options, &mut invalid_cost).is_err());
    assert!(invalid_cost.reported_usd.is_none());
    assert_eq!(invalid_cost.reason.as_deref(), Some("provider_failure"));
    assert_eq!(team.model.calls, 5);
    Ok(())
}

struct Local {
    calls: u32,
    failed: Option<Usage>,
}

impl ModelProvider for Local {
    fn complete(&mut self, request: Request<'_>) -> Result<Response> {
        assert!(request.follow_up);
        assert!(request.profile.allows(request.effort));
        assert_eq!(request.effort, Effort::Low);
        assert_eq!(request.tools, Tools::Unavailable);
        assert!(matches!(
            request.messages,
            [Message::System(_), Message::User(_)]
        ));
        self.calls += 1;
        if self.calls == 3 {
            self.failed = Some(Usage {
                input_tokens: Some(40),
                output_tokens: Some(2),
                estimated_nano_usd: Some(4_500),
                ..Default::default()
            });
            bail!("malformed response after billing")
        }
        if self.calls == 4 {
            return Ok(Response {
                text: "x".repeat(symbiote_providers::model::REPLY_BYTES_MAX as usize + 1),
                finish: Finish::Stop,
                usage: Usage {
                    reported_usd: Some(0.125),
                    input_tokens: Some(40),
                    ..Default::default()
                },
                ..Default::default()
            });
        }
        Ok(Response {
            text: r#"{"runtime":"rust"}"#.into(),
            finish: Finish::Stop,
            usage: Usage {
                input_tokens: Some(12),
                output_tokens: Some(3),
                reported_usd: Some(if self.calls == 5 { f64::NAN } else { 0.0 }),
                ..Default::default()
            },
            ..Default::default()
        })
    }

    fn take_failure_usage(&mut self) -> Option<Usage> {
        self.failed.take()
    }
}

struct Unused;

impl Sandbox for Unused {
    fn run(&mut self, _: &Path) -> Result<Vec<u8>> {
        bail!("runtime selection must not start a sandbox")
    }
}
