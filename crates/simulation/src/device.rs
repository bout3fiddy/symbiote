use anyhow::Result;
use symbiote_core::device::{Action, Failure, Grant, Session, Waiting};

pub fn replay() -> Result<()> {
    let mut timer = Waiting::new(900, 5).map_err(|_| anyhow::anyhow!("valid timer rejected"))?;
    assert!(timer.delay(0) == Ok(5));
    assert!(timer.advance("authorization_pending").is_ok());
    assert!(timer.delay(5) == Ok(5));
    assert!(timer.advance("slow_down").is_ok());
    assert!(timer.delay(10) == Ok(10));
    assert!(timer.advance("slow_down").is_ok());
    assert!(timer.delay(20) == Ok(15));
    assert!(timer.delay(885) == Err(Failure::Expired));
    assert!(timer.delay(u64::MAX) == Err(Failure::Expired));
    assert!(Waiting::new(1, 0).is_err());
    assert!(Waiting::new(901, 5).is_err());
    assert!(timer.advance("access_denied") == Err(Failure::Denied));
    assert!(timer.advance("expired_token") == Err(Failure::Expired));
    assert!(timer.advance("unexpected") == Err(Failure::Unexpected));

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
    assert!(saved.action(999) == Err(Failure::Invalid));
    assert!(saved.action(29679) == Ok(Action::Access("ghu_fixture")));
    assert!(saved.action(29680) == Ok(Action::Refresh("ghr_fixture")));
    let access = saved
        .window(1000, 7)
        .map_err(|_| anyhow::anyhow!("valid access rejected"))?;
    assert!(access.reusable(1000, 7));
    assert!(access.reusable(29679, 7));
    assert!(!access.reusable(999, 7));
    assert!(!access.reusable(29680, 7));
    assert!(!access.reusable(1001, 8));
    assert!(!access.reusable(1001, 6));
    assert!(saved.window(29680, 7).is_err());
    assert!(Session::Refreshing.window(1000, 7).is_err());
    assert!(saved.action(15898600) == Ok(Action::SignIn));
    assert!(Session::Refreshing.action(1000) == Ok(Action::SignIn));
    if let Session::Active { grant, .. } = &mut session {
        grant.refresh_token.clear();
    }
    assert!(session.action(1000) == Err(Failure::Invalid));
    Ok(())
}
