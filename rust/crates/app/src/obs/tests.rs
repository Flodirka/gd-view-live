use super::*;

#[test]
fn obs_status_view_distinguishes_saved_settings_from_a_live_connection() {
    let mut status = ObsStatus::default();
    assert_eq!(status_view(&status), ("shell.not_connected", false));

    status.config = Some(ObsConfig::default());
    assert_eq!(status_view(&status), ("id.diag.configured", false));

    status.state = ObsState::Waiting;
    assert_eq!(status_view(&status), ("id.status.connecting", false));
    status.reason = Some(CoreErrorCode::ObsAuthFailed);
    assert_eq!(status_view(&status), ("id.status.wrong_password", false));
    status.reason = Some(CoreErrorCode::ObsUnreachable);
    assert_eq!(
        status_view(&status),
        ("id.status.obs_not_reachable_retrying", false)
    );

    status.state = ObsState::Armed;
    status.reason = None;
    assert_eq!(status_view(&status), ("id.diag.connected", true));
    status.output_active = true;
    assert_eq!(status_view(&status), ("shell.streaming", true));

    // The core can retain the last output state after losing the connection.
    status.state = ObsState::Waiting;
    status.reason = Some(CoreErrorCode::ObsUnreachable);
    assert_eq!(
        status_view(&status),
        ("id.status.obs_not_reachable_retrying", false)
    );
}
