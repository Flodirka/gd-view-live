use super::*;
use gdv_core::runtime::start_with_kit;
use gdv_core::{temp_profile, CoreConfig, Kit};
use std::path::Path;

fn start(profile: &Path) -> CoreHandle {
    let kit = Kit::open(profile);
    start_with_kit(
        CoreConfig {
            profile: Some(profile.into()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(profile.into()),
            ..CoreConfig::default()
        },
        kit.clone(),
        vec![
            Arc::new(gdv_adapter_twitch::Twitch::new(kit.clone())),
            Arc::new(gdv_adapter_youtube::YouTube::new(kit)),
        ],
    )
    .unwrap()
}

async fn rows(core: &CoreHandle, locale: &Locale) -> [PlatformAppView; 2] {
    load(core)
        .await
        .unwrap()
        .into_iter()
        .map(|app| view(app, locale))
        .collect::<Vec<_>>()
        .try_into()
        .unwrap()
}

#[tokio::test]
async fn editing_clients_changes_only_the_saved_flags_in_the_view() {
    let profile = temp_profile("app-client-edits");
    let core = start(&profile);
    let locale = Locale::new("en");
    let mut expected = rows(&core, &locale).await;
    let [single, pair] = &expected;
    assert!(single.needs_id && !single.needs_secret);
    assert_eq!(
        single.redirect.as_str(),
        "http://localhost:17563/auth/twitch"
    );
    assert!(pair.needs_id && pair.needs_secret && pair.redirect.is_empty());
    assert!(expected
        .iter()
        .all(|row| !row.id_set && !row.secret_set && row.status_error.is_empty()));

    let save_pair =
        |id: &str, secret: &str| Action::Save("youtube".into(), id.into(), secret.into());
    let missing = save_pair("client-one", "")
        .execute(&core)
        .await
        .unwrap_err();
    assert_eq!(missing.code, CoreErrorCode::ClientSecretMissing);
    Action::Save("twitch".into(), "client-other".into(), String::new())
        .execute(&core)
        .await
        .unwrap();
    save_pair("client-one", "test-secret")
        .execute(&core)
        .await
        .unwrap();
    expected[0].id_set = true;
    expected[1].id_set = true;
    expected[1].secret_set = true;
    assert_eq!(rows(&core, &locale).await, expected);

    let missing = save_pair(" ", "replacement")
        .execute(&core)
        .await
        .unwrap_err();
    assert_eq!(missing.code, CoreErrorCode::ClientIdMissing);
    save_pair("client-two", " ").execute(&core).await.unwrap();
    assert_eq!(rows(&core, &locale).await, expected);
    core.shutdown().await.unwrap();

    let core = start(&profile);
    assert_eq!(rows(&core, &locale).await, expected);
    Action::Remove("youtube".into())
        .execute(&core)
        .await
        .unwrap();
    expected[1].id_set = false;
    expected[1].secret_set = false;
    assert_eq!(rows(&core, &locale).await, expected);
    core.shutdown().await.unwrap();

    let core = start(&profile);
    assert_eq!(rows(&core, &locale).await, expected);
    core.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(profile);
}

#[tokio::test]
async fn one_unreadable_client_shows_a_localized_error_only_on_its_row() {
    let profile = temp_profile("app-client-read-error");
    let credentials = profile.join("vault/client.twitch.bin");
    std::fs::create_dir_all(credentials.parent().unwrap()).unwrap();
    std::fs::write(&credentials, b"invalid vault record").unwrap();
    let core = start(&profile);
    Action::Save("youtube".into(), "client-one".into(), "test-secret".into())
        .execute(&core)
        .await
        .unwrap();
    let key = "apps.platform_apps_storage_error";
    let en = Locale::new("en");
    let ru = Locale::new("ru");
    assert_ne!(en.t(key), key);
    assert_ne!(ru.t(key), en.t(key));
    for locale in [&en, &ru] {
        let [failed, other] = rows(&core, locale).await;
        assert_eq!(failed.status_error.as_str(), locale.t(key));
        assert!(failed.unreadable && !failed.id_set);
        assert!(other.status_error.is_empty() && other.id_set && other.secret_set);
    }
    assert!(credentials.is_file());
    Action::Remove("twitch".into())
        .execute(&core)
        .await
        .unwrap();
    let [reset, other] = rows(&core, &en).await;
    assert!(!reset.unreadable && !reset.id_set && reset.status_error.is_empty());
    assert!(other.id_set && other.secret_set);
    core.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(profile);
}

#[test]
fn settings_publishes_to_its_shell_place_and_owns_it() {
    use crate::shell::{Shell, ShellError, TestScreen};
    use crate::Place;

    let (events, _) = tokio::sync::broadcast::channel(8);
    let (core, _commands) = CoreHandle::new(events);
    let locale = Arc::new(Locale::new("ru"));
    let mut shell = Shell::new(core, Arc::clone(&locale), |_, _| {});
    assert!(shell.view(Place::Settings).is_none());
    shell
        .register(
            Place::Settings,
            Box::new(SettingsScreen(Default::default())),
        )
        .unwrap();
    let view = shell.view(Place::Settings).unwrap();
    assert_eq!(view.title, locale.t("id.topic.platform_apps"));
    assert_eq!(view.text, locale.t("apps.platform_apps_help"));
    assert_eq!(
        shell.register(
            Place::Settings,
            Box::new(TestScreen::for_place(Place::Settings)),
        ),
        Err(ShellError::PlaceTaken(Place::Settings))
    );
}
