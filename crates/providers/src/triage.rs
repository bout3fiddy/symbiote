use symbiote_core::triage::{PatchScores, ProbeScores};

pub trait Triage {
    fn screen_probe(&mut self, _target: &str, _probe: &str) -> Option<ProbeScores> {
        None
    }
    fn screen_patch(&mut self, _target: &str, _diff: &str) -> Option<PatchScores> {
        None
    }
    fn score_repair(
        &mut self,
        _target: &str,
        _title: &str,
        _diff: Option<&str>,
    ) -> Option<(u16, u16)> {
        None
    }
    fn rank_companions(
        &mut self,
        _target: &str,
        _companions: &[(usize, &str)],
    ) -> Option<(Vec<(usize, u16)>, u16)> {
        None
    }
}

#[derive(Default)]
pub struct NoTriage;

impl Triage for NoTriage {}
