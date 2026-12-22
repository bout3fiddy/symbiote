pub const BPS_MAX: u16 = 10_000;
pub const VETO_PROBE_BPS: u16 = 7_500;
pub const VETO_PATCH_BPS: u16 = 7_500;
pub const ESCALATE_BPS: u16 = 6_500;
pub const EFFORT_HIGH_BPS: u16 = 5_000;

const _: () = {
    assert!(VETO_PROBE_BPS <= BPS_MAX);
    assert!(VETO_PATCH_BPS <= BPS_MAX);
    assert!(EFFORT_HIGH_BPS <= ESCALATE_BPS);
    assert!(ESCALATE_BPS <= BPS_MAX);
    assert!(EFFORT_HIGH_BPS > 0);
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ProbeScores {
    pub mocks_target: u16,
    pub no_production_call: u16,
    pub internal_only: u16,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PatchScores {
    pub ux_or_cli_drift: u16,
    pub overfits_literal: u16,
    pub weakens_contract: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RepairTier {
    Standard,
    Heavy,
}

pub fn veto_probe(scores: ProbeScores) -> Option<&'static str> {
    if scores.mocks_target >= VETO_PROBE_BPS {
        Some("mocks_target")
    } else if scores.no_production_call >= VETO_PROBE_BPS {
        Some("no_production_call")
    } else if scores.internal_only >= VETO_PROBE_BPS {
        Some("internal_only")
    } else {
        None
    }
}

pub fn veto_patch(scores: PatchScores) -> Option<&'static str> {
    if scores.ux_or_cli_drift >= VETO_PATCH_BPS {
        Some("ux_or_cli_drift")
    } else if scores.overfits_literal >= VETO_PATCH_BPS {
        Some("overfits_literal")
    } else if scores.weakens_contract >= VETO_PATCH_BPS {
        Some("weakens_contract")
    } else {
        None
    }
}

pub fn route_repair(complexity_bps: u16, shallow_bps: u16) -> RepairTier {
    if complexity_bps >= ESCALATE_BPS || shallow_bps >= ESCALATE_BPS {
        RepairTier::Heavy
    } else {
        RepairTier::Standard
    }
}

pub fn select_context_and_effort(
    companion_scores: &[(usize, u16)],
    limit: usize,
    synthesis_bps: u16,
) -> (Vec<usize>, bool) {
    let mut ranked: Vec<(usize, u16)> = companion_scores
        .iter()
        .copied()
        .filter(|(_, s)| *s <= BPS_MAX)
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked.truncate(limit);
    assert!(ranked.len() <= limit);
    assert!(ranked.len() <= companion_scores.len());
    assert!(ranked.windows(2).all(|pair| pair[0].1 >= pair[1].1));
    for pair in ranked.windows(2) {
        if pair[0].1 == pair[1].1 {
            assert!(pair[0].0 <= pair[1].0);
        }
    }
    let slots = ranked.into_iter().map(|(slot, _)| slot).collect();
    (slots, synthesis_bps >= EFFORT_HIGH_BPS)
}
