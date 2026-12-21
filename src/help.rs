pub const ABOUT: &str = "Symbiote CLI for finding and repairing functional bugs in Git projects";
pub const LOGIN: &str = "Check that BOUNDLESS_API_KEY is set and run boat login";
pub const ATTACH: &str =
    "Watch a local working tree or remote Git repository and propose verified local repairs";
pub const STATUS: &str = "Show recent runs, interrupted work, and reserved rounds for today";
pub const LAND: &str = "Fast-forward a clean checkout to the verified local commit for a run";
pub const ACKNOWLEDGE: &str = "Close a specific interrupted run without replay or refund";
pub const SIMULATE: &str = "Replay seeded success and failure traces offline with mutation checks";
pub const PATH: &str = "Local directory path or remote Git URL";
pub const ID: &str = "Specify a positive run number from status";
pub const ONCE: &str = "Stop after one round";
pub const DRY_RUN: &str = "Preview without calling providers, using a temporary clone for Git URLs";
pub const INTERVAL: &str = "Set seconds between rounds with a minimum of 60";
pub const ROUNDS_PER_DAY: &str = "Cap starts in this checkout per UTC day from 1 to 48";
pub const AGENT: &str =
    "Specify an executable that reads verified proposals over JSON stdin and returns a decision";
pub const JSON: &str = "Emit machine-readable JSON with one object per event";
pub const SEED: &str = "Choose a repeatable simulation seed";
pub const RUNS: &str = "Set the number of simulated rounds";
pub const AUTO_LAND: &str = "Allow automatic local fast-forward only on a clean original branch when no agent runs or the agent says land";
pub const FIXTURE: &str =
    "Run an offline disposable replay using the selected runtime, Git, and Python 3";
pub const RUNTIME: &str = "Select a verification runtime for ambiguous projects";
pub const FIXTURE_RUNTIME: &str = "Select the fixture runtime (default python)";
