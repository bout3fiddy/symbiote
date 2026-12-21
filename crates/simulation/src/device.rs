use anyhow::{Result, ensure};
use symbiote_core::device::{Action, Failure, Grant, Session, Waiting};

pub fn replay() -> Result<()> {
    let mut timer = Waiting::new(900, 5).map_err(|_| anyhow::anyhow!("valid timer rejected"))?;
    ensure!(timer.delay(0) == Ok(5));
    ensure!(timer.advance("authorization_pending").is_ok() && timer.delay(5) == Ok(5));
    ensure!(timer.advance("slow_down").is_ok() && timer.delay(10) == Ok(10));
    ensure!(timer.advance("slow_down").is_ok() && timer.delay(20) == Ok(15));
    ensure!(timer.delay(885) == Err(Failure::Expired));
    ensure!(timer.delay(u64::MAX) == Err(Failure::Expired));
    ensure!(Waiting::new(1, 0).is_err() && Waiting::new(901, 5).is_err());
    ensure!(timer.advance("access_denied") == Err(Failure::Denied));
    ensure!(timer.advance("expired_token") == Err(Failure::Expired));
    ensure!(timer.advance("unexpected") == Err(Failure::Unexpected));

    let mut session = Session::Active {
        issued: 1000,
        grant: Grant {
            access_token: "ghu_fixture".into(),
            refresh_token: "ghr_fixture".into(),
            expires_in: 28800,
            refresh_token_expires_in: 15897600,
            token_type: "bearer".into(),
        },
    };
    let stored = serde_json::to_vec(&session)?;
    let saved: Session = serde_json::from_slice(&stored)?;
    ensure!(saved.action(999) == Err(Failure::Invalid));
    ensure!(saved.action(29679) == Ok(Action::Access("ghu_fixture")));
    ensure!(saved.action(29680) == Ok(Action::Refresh("ghr_fixture")));
    let access = saved
        .window(1000, 7)
        .map_err(|_| anyhow::anyhow!("valid access rejected"))?;
    ensure!(access.reusable(1000, 7) && access.reusable(29679, 7));
    ensure!(!access.reusable(999, 7) && !access.reusable(29680, 7));
    ensure!(!access.reusable(1001, 8) && !access.reusable(1001, 6));
    ensure!(saved.window(29680, 7).is_err() && Session::Refreshing.window(1000, 7).is_err());
    ensure!(saved.action(15898600) == Ok(Action::SignIn));
    ensure!(Session::Refreshing.action(1000) == Ok(Action::SignIn));
    if let Session::Active { grant, .. } = &mut session {
        grant.refresh_token.clear();
    }
    ensure!(session.action(1000) == Err(Failure::Invalid));
    Ok(())
}
