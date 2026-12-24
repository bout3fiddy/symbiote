use super::*;
use std::collections::VecDeque;
use symbiote_core::{Claim, Observation, REPLAYS};
use symbiote_engine::{BudgetStop, Questions, Sheet};

const FAILED: Option<BudgetStop> = Some(BudgetStop("spent"));
const UNPRICED: Option<BudgetStop> = Some(BudgetStop::UNPRICED);
const NO_FIX: &str = "first shown real none none none";
const FIXED: &str = "shown real fix green good";
const OTHER: &str = "gone second shown real fix green good";

type Turn = (&'static str, &'static str, Option<BudgetStop>, &'static str);

pub(super) fn replay() -> Result<()> {
    let answered = || ("one", NO_FIX, None, "one: first");
    let cases: [(&str, Vec<Turn>); 6] = [
        ("answered", vec![answered(), ("two", FIXED, None, "")]),
        (
            "another find",
            vec![answered(), ("two", OTHER, None, "two: second")],
        ),
        (
            "another find, cut off",
            vec![
                answered(),
                ("two", OTHER, FAILED, "two: second"),
                ("one", "", None, "two: second"),
            ],
        ),
        (
            "no price",
            vec![
                ("one", NO_FIX, UNPRICED, "one: first"),
                ("two", FIXED, None, "one: first"),
            ],
        ),
        (
            "still waiting",
            vec![
                ("one", NO_FIX, FAILED, "one: first"),
                ("two", FIXED, None, "one: first"),
                ("two", "", None, ""),
            ],
        ),
        (
            "only the other kind",
            vec![
                ("one", "first shown wrong", None, "one: other kind"),
                ("two", "first shown real fix green good", None, "two: first"),
            ],
        ),
    ];
    for (name, turns) in cases {
        asked(turns).context(name)?;
    }
    Ok(())
}

fn asked(turns: Vec<Turn>) -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    repo.report_bug("it should be 9", Some(case.path), None)?;
    for (nr, (hunter, words, stop, told)) in turns.into_iter().enumerate() {
        let mut state = repo.state()?;
        state.changes = vec![case.path.to_owned()];
        state.changes_break.clone_from(&state.changes);
        let is_over = words.is_empty();
        let asks = state.asks.iter_mut().filter(|_| is_over);
        asks.for_each(|ask| ask.after_ms = 0);
        repo.save(&state)?;
        let mut hand = Hand {
            case,
            hunter,
            stop,
            words: words.split_whitespace().collect(),
            asked: vec![],
        };
        let mut controller = Controller {
            repo: &repo,
            options: options(),
            emit: &mut |_| {},
        };
        controller.round(&mut hand)?.context("missing run")?;
        assert!(hand.words.is_empty(), "left {:?}", hand.words);
        let expected: Vec<_> = Some(told)
            .filter(|told| !told.is_empty())
            .into_iter()
            .collect();
        assert_eq!(hand.asked, expected, "turn {nr}");
    }
    assert!(repo.state()?.asks.is_empty(), "asks for ever");
    Ok(())
}

struct Hand {
    case: Sample,
    hunter: &'static str,
    stop: Option<BudgetStop>,
    words: VecDeque<&'static str>,
    asked: Vec<String>,
}

impl Hand {
    fn reply(&self, word: &str) -> Result<Reply> {
        Ok(match word {
            "first" | "second" => Reply::Hunt(Some(Claim {
                title: word.into(),
                probe: format!("{}\n// {word}", self.case.probe),
                ..Claim::default()
            })),
            "gone" => Reply::Prove([const { Observation::Other }; REPLAYS]),
            "shown" => {
                let limit = |_| Observation::Assertion("limit".into());
                Reply::Prove(std::array::from_fn(limit))
            }
            "real" | "wrong" => Reply::Judge(word == "real"),
            "none" => Reply::Repair(None),
            "fix" => Reply::Repair(Some(serde_json::from_value(self.case.fix())?)),
            "green" => Reply::Verify {
                checks: true,
                probes: [const { Observation::Pass }; REPLAYS],
            },
            "good" => Reply::Review(true),
            other => bail!("unknown word {other}"),
        })
    }
}

impl Workers for Hand {
    fn models(&self) -> &'static [&'static str] {
        &["one", "two"]
    }

    fn execute(&mut self, step: &Step, _: &Plan, _: &Snapshot, sheet: &mut Sheet) -> Result<Reply> {
        sheet.meter.model = Some(self.hunter.into());
        if matches!(step, Step::Hunt) {
            sheet.thread = Some((self.hunter.into(), json!([])));
        }
        let word = self.words.pop_front();
        self.reply(word.with_context(|| format!("nothing to say on {step:?}"))?)
    }

    fn ask_on(
        &mut self,
        _: &Plan,
        _: &Snapshot,
        sheet: &mut Sheet,
        asked: &mut Questions,
    ) -> Result<()> {
        let model = sheet.meter.model.as_ref().context("nobody to ask")?;
        let more = asked.more.as_ref().map(|claim| claim.title.as_str());
        assert!(more.is_some() || asked.other.is_some());
        let about = more.unwrap_or("other kind");
        self.asked.push(format!("{model}: {about}"));
        self.stop.take().map_or(Ok(()), |stop| Err(stop.into()))
    }
}
