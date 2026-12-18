//! The GD View Live desktop window.
//!
//! `build.rs` turns `design/tokens.json` into `ui/tokens.slint`, the Lucide files
//! of `design/icons/` into `ui/icons.slint`, and compiles `ui/app.slint`. The
//! shell owns the places of the window; screens register into them.

slint::include_modules!();

pub mod chat_images;
#[cfg(test)]
mod design_tokens;
#[cfg(test)]
mod icons;
pub mod locale;
pub mod obs;
pub mod overlays;
pub mod platform_apps;
pub mod ports;
pub mod preferences;
pub mod preferences_ui;
pub mod session;
pub mod shell;
pub mod sources;
pub mod stream;
pub mod file_pick;
pub mod stream_fields;
pub mod stream_ui;
pub mod theme;

pub fn set_strings(window: &AppWindow, locale: &locale::Locale) {
    use slint::ComponentHandle;
    let strings = window.global::<Strings>();
    strings.set_workspace(locale.t("shell.workspace").into());
    strings.set_tab_stream(locale.t("shell.tab.stream").into());
    strings.set_tab_setup(locale.t("shell.tab.setup").into());
    strings.set_tab_overlays(locale.t("shell.tab.overlays").into());
    strings.set_tab_automation(locale.t("auto.automation").into());
    strings.set_start_session(locale.t("shell.start_session").into());
    strings.set_stop_session(locale.t("shell.stop_session").into());
    strings.set_add_a_platform_first(locale.t("shell.add_a_platform_first").into());
    strings.set_session_options(locale.t("panels.session_options").into());
    strings.set_settings(locale.t("shell.settings").into());
}
