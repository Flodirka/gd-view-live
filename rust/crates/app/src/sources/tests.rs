use super::*;
use gdv_core::runtime::{start_with_adapters, start_with_kit};
use gdv_core::testkit::{TestAdapter, TestSigninFlow};
use gdv_core::{temp_profile, CoreConfig, Engine, Kit};
use std::path::Path;
use std::time::Duration;
use tokio::sync::broadcast;

#[test]
fn chat_status_distinguishes_stopped_waiting_and_access_failures() {
    let locale = Locale::new("ru");
    for (state, tone, key) in [
        (
            SourceState::Stopped,
            ChatTone::Inactive,
            "id.status.chat_stopped",
        ),
        (
            SourceState::Reconnecting {
                code: CoreErrorCode::StreamNotLive,
            },
            ChatTone::Pending,
            "id.status.waiting_for_stream",
        ),
        (
            SourceState::Reconnecting {
                code: CoreErrorCode::ChatNotReady,
            },
            ChatTone::Pending,
            "id.status.waiting_for_chat",
        ),
        (
            SourceState::Reconnecting {
                code: CoreErrorCode::QuotaExceeded,
            },
            ChatTone::Pending,
            "id.status.quota_wait",
        ),
        (
            SourceState::Error {
                code: CoreErrorCode::SessionExpired,
            },
            ChatTone::Login,
            "id.status.sign_in_required",
        ),
        (
            SourceState::Error {
                code: CoreErrorCode::ConnectFailed,
            },
            ChatTone::Failed,
            "id.status.connection_failed",
        ),
        (
            SourceState::Connected,
            ChatTone::Connected,
            "id.status.chat_connected",
        ),
    ] {
        let chat = chat_status(true, &state, &locale);
        assert_eq!(chat.tone, tone);
        assert_eq!(chat.label.as_str(), locale.t(key));
        assert!(!chat.hint.is_empty());
        assert_eq!(chat_status(false, &state, &locale).tone, ChatTone::Inactive);
    }
}

#[test]
fn catalog_provides_the_native_marks_and_preserves_unknown_sources() {
    let catalog: serde_json::Value =
        serde_json::from_str(include_str!("../../../../../app/shared/platforms.json")).unwrap();
    for (id, row) in catalog.as_object().unwrap() {
        let (name, mark) = platform(id);
        assert_eq!(name.as_str(), row["name"]);
        assert_eq!(mark.path.as_str(), row["path"].as_str().unwrap_or_default());
        for (color, key) in [(mark.dark, "color"), (mark.light, "light")] {
            assert_eq!(
                format!("#{:06x}", color.as_argb_encoded() & 0xffffff),
                row[key].as_str().unwrap_or(row["color"].as_str().unwrap())
            );
        }
    }
    let (name, mark) = platform("unknown");
    assert_eq!(name.as_str(), "unknown");
    assert!(mark.path.is_empty());
}

#[tokio::test]
async fn v18_real_adapters_offer_website_first_and_api_with_separate_signin() {
    let dir = temp_profile("app-registered-modes");
    let kit = Kit::open(&dir);
    let core = start_with_kit(
        config(&dir),
        kit.clone(),
        vec![
            Arc::new(gdv_adapter_twitch::Twitch::new(kit.clone())),
            Arc::new(gdv_adapter_youtube::YouTube::new(kit)),
        ],
    )
    .unwrap();
    let view = load(&core, &Locale::new("en")).await.unwrap();
    core.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
    assert_eq!(view.adapters.len(), 2);
    for adapter in view.adapters {
        assert_eq!(adapter.modes.row_count(), 2, "{}", adapter.id);
        let first = adapter
            .modes
            .row_data(adapter.preferred_mode as usize)
            .unwrap();
        assert_eq!(first.id.as_str(), "website");
        assert!(first.sign_in && first.channel_from_signin && first.send);
        assert!(adapter
            .modes
            .iter()
            .any(|mode| mode.id == "api" && mode.sign_in && mode.send));
    }
}

fn config(profile: &Path) -> CoreConfig {
    CoreConfig {
        profile: Some(profile.into()),
        relay_port: Some(0),
        overlay_port: Some(0),
        overlay_root: Some(profile.into()),
        ..CoreConfig::default()
    }
}

fn save(adapter: &str, id: &str, input: &str, enabled: bool, send: bool) -> Action {
    Action::Save {
        id: id.into(),
        label: "".into(),
        adapter: adapter.into(),
        mode: "api".into(),
        input: input.into(),
        channel_from_signin: false,
        enabled,
        send,
        choice: "".into(),
        selected: false,
    }
}

async fn wait_for_state(
    events: &mut broadcast::Receiver<CoreEvent>,
    id: SourceId,
    state: SourceState,
) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let CoreEvent::SourceState { info } = events.recv().await.unwrap() {
                if info.id == id && info.state == state {
                    return;
                }
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("source {} did not reach {state:?}", id.0));
}

async fn row(core: &CoreHandle, locale: &Locale) -> SourceRowView {
    let view = load(core, locale).await.unwrap();
    let [row] = view.rows.try_into().expect("one source row");
    row
}

#[tokio::test]
async fn source_actions_refresh_status_and_recover_after_a_failed_connection() {
    let profile = temp_profile("app-source-actions");
    let adapter = Arc::new(TestAdapter::default());
    let core = start_with_adapters(config(&profile), vec![adapter.clone()]).unwrap();
    let locale = Locale::new("en");
    let invalid = save("test", "", " ", true, true)
        .execute(&core)
        .await
        .unwrap_err();
    assert_eq!(invalid.code, CoreErrorCode::InputNotAChannel);
    assert_eq!(error_key(invalid.code), "sources.invalid_channel");
    assert!(load(&core, &locale).await.unwrap().rows.is_empty());

    assert!(save("test", "", "test_channel", true, true)
        .execute(&core)
        .await
        .unwrap()
        .is_none());
    let ready = row(&core, &locale).await;
    assert_eq!(ready.channel.as_str(), "test_channel");
    assert_eq!(
        ready.chat.label.as_str(),
        locale.t("id.status.chat_stopped")
    );
    assert!(ready.enabled && ready.send && ready.chat.tone != ChatTone::Connected && !ready.retry);
    let id = parse_id(ready.id.as_str()).unwrap();
    let mut events = core.subscribe();
    core.session_start().await.unwrap();
    wait_for_state(&mut events, id, SourceState::Connected).await;
    let connected = row(&core, &locale).await;
    assert_eq!(
        connected.chat.label.as_str(),
        locale.t("id.status.chat_connected")
    );
    assert!(connected.chat.tone == ChatTone::Connected && !connected.retry);

    let code = CoreErrorCode::ConnectionLost;
    adapter.fail(Engine::Api, code).unwrap();
    wait_for_state(&mut events, id, SourceState::Error { code }).await;
    let failed = row(&core, &locale).await;
    assert_eq!(
        failed.chat.label.as_str(),
        locale.t("id.status.connection_failed")
    );
    assert!(failed.retry && failed.chat.tone != ChatTone::Connected);

    Action::Retry(ready.id.clone())
        .execute(&core)
        .await
        .unwrap();
    wait_for_state(&mut events, id, SourceState::Connected).await;
    let code = CoreErrorCode::StreamNotLive;
    adapter.fail(Engine::Api, code).unwrap();
    wait_for_state(&mut events, id, SourceState::Error { code }).await;
    let offline = row(&core, &locale).await;
    assert_eq!(
        offline.chat.label.as_str(),
        locale.t("id.status.stream_not_live")
    );
    assert!(offline.retry && offline.chat.tone != ChatTone::Connected);

    Action::Retry(ready.id.clone())
        .execute(&core)
        .await
        .unwrap();
    wait_for_state(&mut events, id, SourceState::Connected).await;
    assert_eq!(row(&core, &locale).await, connected);

    save("test", ready.id.as_str(), "test_channel", false, false)
        .execute(&core)
        .await
        .unwrap();
    wait_for_state(&mut events, id, SourceState::Stopped).await;
    let disabled = row(&core, &locale).await;
    assert_eq!(disabled.chat.label.as_str(), locale.t("id.status.disabled"));
    assert!(
        !disabled.enabled
            && !disabled.send
            && disabled.chat.tone != ChatTone::Connected
            && !disabled.retry
    );

    Action::Remove(ready.id).execute(&core).await.unwrap();
    assert!(load(&core, &locale).await.unwrap().rows.is_empty());
    core.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(profile);
}

#[tokio::test]
async fn row_name_survives_restart_without_changing_the_channel() {
    let profile = temp_profile("app-source-name");
    let start =
        || start_with_adapters(config(&profile), vec![Arc::new(TestAdapter::default())]).unwrap();
    let locale = Locale::new("en");
    let core = start();
    let named = |id: &str, name: &str| {
        let mut action = save("test", id, "test_channel", true, true);
        if let Action::Save { label, .. } = &mut action {
            *label = name.into();
        }
        action
    };
    named("", "   ").execute(&core).await.unwrap();
    let first = row(&core, &locale).await;
    assert_eq!(first.title, "test_channel");
    let id = parse_id(&first.id).unwrap();
    let mut events = core.subscribe();
    core.session_start().await.unwrap();
    wait_for_state(&mut events, id, SourceState::Connected).await;
    named(&first.id, "  Основной эфир  ")
        .execute(&core)
        .await
        .unwrap();
    let renamed = row(&core, &locale).await;
    assert!(renamed.chat.tone == ChatTone::Connected);
    assert_eq!(renamed.title, "Основной эфир");
    assert_eq!(renamed.channel, first.channel);
    core.shutdown().await.unwrap();
    let core = start();
    let restored = row(&core, &locale).await;
    assert_eq!(restored.id, first.id);
    assert_eq!(restored.title, renamed.title);
    assert_eq!(restored.channel, first.channel);
    named(&first.id, "").execute(&core).await.unwrap();
    assert_eq!(row(&core, &locale).await.title, first.channel);
    core.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(profile);
}

#[tokio::test]
async fn own_channel_requires_a_main_signin_in_the_selected_mode() {
    use gdv_core::credentials::ApiToken;
    let profile = temp_profile("own-channel");
    let kit = Kit::open(&profile);
    let core = start_with_kit(
        config(&profile),
        kit.clone(),
        vec![
            Arc::new(gdv_adapter_twitch::Twitch::new(kit.clone())),
            Arc::new(gdv_adapter_youtube::YouTube::new(kit.clone())),
        ],
    )
    .unwrap();
    let action = |platform: &str, mode: &str, id: &str| Action::Save {
        label: "".into(),
        id: id.into(),
        adapter: platform.into(),
        mode: mode.into(),
        input: "other_channel".into(),
        channel_from_signin: true,
        enabled: true,
        send: false,
        choice: "".into(),
        selected: false,
    };
    for platform in ["twitch", "youtube"] {
        for mode in ["website", "api"] {
            let error = action(platform, mode, "").execute(&core).await.unwrap_err();
            assert_eq!(error.code, CoreErrorCode::SessionMissing);
        }
        kit.credentials
            .set_api_token(
                platform,
                AccountRole::Main,
                &ApiToken {
                    access_token: "test-token".into(),
                    account: Some(gdv_core::credentials::AccountName {
                        id: "1".into(),
                        name: format!("{platform}_account"),
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        action(platform, "api", "").execute(&core).await.unwrap();
        let source = core
            .sources()
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.adapter_id == platform)
            .unwrap();
        assert!(source.input.value().is_empty());
        let view = load(&core, &Locale::new("en")).await.unwrap();
        let saved = view
            .rows
            .iter()
            .find(|row| row.id == source.id.0.to_string())
            .unwrap();
        assert_eq!(saved.title.as_str(), format!("{platform}_account"));
        let error = action(platform, "website", &source.id.0.to_string())
            .execute(&core)
            .await
            .unwrap_err();
        assert_eq!(error.code, CoreErrorCode::SessionMissing);
        assert!(core
            .sources()
            .await
            .unwrap()
            .iter()
            .all(|row| row.mode == SourceMode::Api));
    }
    core.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(profile);
}

#[tokio::test]
async fn send_only_edit_keeps_the_bound_channel() {
    let profile = temp_profile("app-source-bound-channel");
    let kit = Kit::open(&profile);
    kit.credentials
        .set_api_token(
            "youtube",
            AccountRole::Main,
            &gdv_core::credentials::ApiToken {
                access_token: "test-token".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let core = start_with_kit(
        config(&profile),
        kit.clone(),
        vec![Arc::new(gdv_adapter_youtube::YouTube::new(kit))],
    )
    .unwrap();
    let locale = Locale::new("en");
    // Seed a saved source with the channel an earlier sign-in bound to it.
    let id = core
        .source_add("youtube", SourceMode::Api, "test_channel", true, true)
        .await
        .unwrap();
    let before = row(&core, &locale).await;
    assert_eq!(before.channel.as_str(), "test_channel");
    assert!(before.enabled && before.send);

    Action::Save {
        id: before.id.clone(),
        label: "".into(),
        adapter: "youtube".into(),
        mode: "api".into(),
        input: "".into(),
        channel_from_signin: true,
        enabled: true,
        send: false,
        choice: "".into(),
        selected: false,
    }
    .execute(&core)
    .await
    .unwrap();
    let after = row(&core, &locale).await;
    assert_eq!(parse_id(after.id.as_str()).unwrap(), id);
    assert_eq!(after.channel, before.channel);
    assert_eq!(after.mode, before.mode);
    assert!(after.enabled && !after.send);

    core.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(profile);
}

#[tokio::test]
async fn website_is_preferred_and_its_signin_is_separate_from_api() {
    use gdv_core::credentials::{AccountName, ApiToken};

    let profile = temp_profile("app-source-website-mode");
    let mut kit = Kit::open(&profile);
    kit.website_signin = Some(Arc::new(TestSigninFlow::default()));
    kit.credentials
        .set_api_token(
            "test",
            AccountRole::Main,
            &ApiToken {
                access_token: "synthetic-token".into(),
                account: Some(AccountName {
                    id: "2".into(),
                    name: "api_account".into(),
                }),
                ..ApiToken::default()
            },
        )
        .unwrap();
    let core = start_with_kit(
        config(&profile),
        kit,
        vec![Arc::new(TestAdapter::default())],
    )
    .unwrap();
    let locale = Locale::new("en");
    let website_mode = |view: SourcesView| {
        let [adapter] = view.adapters.as_slice() else {
            panic!("expected one adapter");
        };
        assert_eq!(adapter.modes.row_count(), 2);
        let api = adapter.modes.row_data(0).expect("API mode");
        let website = adapter.modes.row_data(1).expect("Website mode");
        assert_eq!(api.id.as_str(), "api");
        assert_eq!(website.id.as_str(), "website");
        assert_eq!(adapter.preferred_mode, 1);
        assert!(api.sign_in && api.signed_in && website.sign_in);
        assert_eq!(api.account.as_str(), "api_account");
        website
    };

    let website = website_mode(load(&core, &locale).await.unwrap());
    assert!(!website.signed_in);
    Action::SignIn("test".into(), website.id.clone())
        .execute(&core)
        .await
        .unwrap();
    let website = website_mode(load(&core, &locale).await.unwrap());
    assert!(website.signed_in);
    assert_eq!(website.account.as_str(), "viewer_one");
    Action::SignOut("test".into(), website.id)
        .execute(&core)
        .await
        .unwrap();
    let website = website_mode(load(&core, &locale).await.unwrap());
    assert!(!website.signed_in && website.account.is_empty());

    core.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(profile);
}

#[tokio::test]
async fn unreadable_account_keeps_saved_sources_editable() {
    let profile = temp_profile("app-source-account-error");
    let record = profile.join("vault/api.test.bin");
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(&record, b"invalid synthetic record").unwrap();
    let core =
        start_with_adapters(config(&profile), vec![Arc::new(TestAdapter::default())]).unwrap();
    save("test", "", "test_channel", true, true)
        .execute(&core)
        .await
        .unwrap();

    let locale = Locale::new("en");
    let view = load(&core, &locale).await.unwrap();
    assert_eq!(view.accounts_error, Some(CoreErrorCode::CredentialIo));
    assert_eq!(view.adapters.len(), 1);
    let [before] = view.rows.try_into().expect("one source row");
    assert_eq!(before.channel.as_str(), "test_channel");
    assert!(before.send);
    save("test", before.id.as_str(), "test_channel", true, false)
        .execute(&core)
        .await
        .unwrap();
    assert!(!row(&core, &locale).await.send);

    Action::SignOut("test".into(), "api".into())
        .execute(&core)
        .await
        .unwrap();
    assert!(!record.exists());
    let recovered = load(&core, &locale).await.unwrap();
    assert_eq!(recovered.accounts_error, None);
    assert_eq!(recovered.rows.len(), 1);
    assert!(!recovered.rows[0].send);

    core.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(profile);
}

#[tokio::test]
async fn api_signin_explains_an_occupied_callback_port() {
    use gdv_core::adapter::Adapter;

    let profile = temp_profile("app-source-signin-port");
    let kit = Kit::open(&profile);
    let adapter = Arc::new(gdv_adapter_twitch::Twitch::new(kit.clone()));
    let adapter_id = adapter.id().to_owned();
    let port = adapter.signin().api.unwrap().loopback.port;
    let _listener =
        std::net::TcpListener::bind(("127.0.0.1", port)).expect("reserve Twitch callback port");
    let core = start_with_kit(config(&profile), kit, vec![adapter]).unwrap();
    core.signin_client_set(&adapter_id, "test-client", None)
        .await
        .unwrap();

    let error = tokio::time::timeout(
        Duration::from_secs(2),
        Action::SignIn(adapter_id.into(), "api".into()).execute(&core),
    )
    .await
    .expect("an occupied callback port fails before opening a browser")
    .unwrap_err();
    assert_eq!(error.code, CoreErrorCode::PortInUse);
    let key = error_key(error.code);
    assert_eq!(key, "sources.signin_port_in_use");
    assert!(!needs_app(error.code));
    let en = Locale::new("en");
    let ru = Locale::new("ru");
    let en_text = en.lookup(key).expect("English callback error explanation");
    let ru_text = ru.lookup(key).expect("Russian callback error explanation");
    assert_ne!(en_text, ru_text);

    core.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(profile);
}

#[tokio::test]
async fn failed_setup_choice_cannot_start_a_new_source_in_a_running_session() {
    verify_setup_choice_write_failure("app-source-choice-opt-in", true).await;
}

#[tokio::test]
async fn failed_setup_opt_out_cannot_start_a_new_source_in_a_running_session() {
    verify_setup_choice_write_failure("app-source-choice-opt-out", false).await;
}

async fn verify_setup_choice_write_failure(profile_tag: &str, new_choice: bool) {
    use gdv_core::settings::SETTINGS_FILE;
    use gdv_core::SessionState;

    let profile = temp_profile(profile_tag);
    let adapter = Arc::new(TestAdapter::default());
    let core = start_with_adapters(config(&profile), vec![adapter.clone()]).unwrap();
    let choice = "youtube_sticker_images";
    let old_choice = !new_choice;
    core.settings_set(choice, old_choice.into()).await.unwrap();
    let existing = core
        .source_add("test", SourceMode::Api, "existing_channel", true, true)
        .await
        .unwrap();
    let mut events = core.subscribe();
    core.session_start().await.unwrap();
    wait_for_state(&mut events, existing, SourceState::Connected).await;

    let add_source = |input: &str, selected: bool| Action::Save {
        label: "".into(),
        id: "".into(),
        adapter: "test".into(),
        mode: "api".into(),
        input: input.into(),
        enabled: true,
        send: false,
        choice: choice.into(),
        selected,
        channel_from_signin: false,
    };

    // Block the settings rename while keeping the saved-source file writable.
    let settings = profile.join(SETTINGS_FILE);
    let backup = settings.with_extension("backup");
    std::fs::rename(&settings, &backup).unwrap();
    std::fs::create_dir(&settings).unwrap();
    let result = add_source("new_channel", new_choice).execute(&core).await;
    std::fs::remove_dir(&settings).unwrap();
    std::fs::rename(backup, settings).unwrap();

    let error = result
        .unwrap_or_else(Some)
        .expect("report the setup choice write error");
    assert_eq!(error.code, CoreErrorCode::SettingsIo);
    assert_eq!(
        core.settings_get(choice).await.unwrap().as_bool(),
        Some(old_choice)
    );
    let status = core.session_state().await.unwrap();
    assert_eq!(status.state, SessionState::Running);
    assert_eq!(status.source_ids, vec![existing]);
    assert!(
        adapter
            .capture_from_start(1, serde_json::Value::Null)
            .is_err(),
        "the failed add must never start an engine"
    );
    let [original]: [_; 1] = core.sources().await.unwrap().try_into().unwrap();
    assert_eq!(original.id, existing);

    assert!(add_source("new_channel", new_choice)
        .execute(&core)
        .await
        .unwrap()
        .is_none());
    let [_, added]: [_; 2] = core.sources().await.unwrap().try_into().unwrap();
    assert_eq!(added.input.value(), "new_channel");
    assert!(added.enabled && !added.send);
    wait_for_state(&mut events, added.id, SourceState::Connected).await;
    let status = core.session_state().await.unwrap();
    assert_eq!(status.state, SessionState::Running);
    assert_eq!(status.source_ids, vec![existing, added.id]);

    let rejected = add_source(" ", old_choice)
        .execute(&core)
        .await
        .unwrap_err();
    assert_eq!(rejected.code, CoreErrorCode::InputNotAChannel);
    assert_eq!(
        core.settings_get(choice).await.unwrap().as_bool(),
        Some(new_choice)
    );

    core.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(profile);
}

#[tokio::test]
async fn retry_cannot_restart_a_failed_source_after_stopping_the_session() {
    use gdv_core::SessionState;

    let profile = temp_profile("app-source-retry-after-stop");
    let adapter = Arc::new(TestAdapter::default());
    let core = start_with_adapters(config(&profile), vec![adapter.clone()]).unwrap();
    let locale = Locale::new("en");
    let id = core
        .source_add("test", SourceMode::Api, "test_channel", true, true)
        .await
        .unwrap();
    let mut events = core.subscribe();
    core.session_start().await.unwrap();
    wait_for_state(&mut events, id, SourceState::Connected).await;
    let code = CoreErrorCode::ConnectionLost;
    adapter.fail(Engine::Api, code).unwrap();
    wait_for_state(&mut events, id, SourceState::Error { code }).await;
    let failed = row(&core, &locale).await;
    assert!(failed.retry);

    assert_eq!(core.session_stop().await.unwrap().state, SessionState::Idle);
    let stopped = row(&core, &locale).await;
    // A click can still arrive from the row rendered before Stop completed.
    let _ = Action::Retry(failed.id).execute(&core).await;
    let status = core.session_state().await.unwrap();
    let restarted = adapter
        .capture_from_start(1, serde_json::Value::Null)
        .is_ok();
    core.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(profile);

    assert_eq!(status.state, SessionState::Idle);
    assert!(!restarted, "Retry must not start an engine while Idle");
    assert!(!stopped.retry, "an idle source row must not offer Retry");
}
