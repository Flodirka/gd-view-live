//! GD View Live: the core and the main window in one process.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod instance;

use gdv_app::locale::Locale;
use gdv_app::platform_apps::SettingsScreen;
use gdv_app::shell::{place_from_name, place_name, ScreenView, Shell, TestScreen, PLACES};
use gdv_app::sources::SetupScreen;
use gdv_app::theme;
use gdv_app::{AppWindow, Place, PlaceView, Theme};
use gdv_core::credentials::oauth::SigninTexts;
use gdv_core::credentials::PublicClient;
use gdv_core::runtime::start_with_kit;
use gdv_core::{settings, CoreConfig, CoreHandle, Kit};
use serde_json::{json, Value};
use slint::winit_030::{winit, WinitWindowAccessor};
use slint::ComponentHandle;
use std::sync::Arc;

/// The 0.2.7 first-start size, in logical units.
const DEFAULT_SIZE: (f64, f64) = (1280.0, 800.0);

#[cfg(windows)]
fn setup_window_events() {
    use slint::winit_030::SlintEvent;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClassNameA, MSG, WM_CLOSE};
    use winit::platform::windows::EventLoopBuilderExtWindows;

    let mut builder = winit::event_loop::EventLoop::<SlintEvent>::with_user_event();
    builder.with_msg_hook(|message| {
        // SAFETY: winit passes the current Win32 MSG for the duration of this hook.
        let msg = unsafe { &*message.cast::<MSG>() };
        if msg.message != WM_CLOSE {
            return false;
        }
        // When minimized, CloseMainWindow can pick winit's visible event target.
        // Destroying it would discard the queued quit and leave the recorder running.
        let mut class = [0; 64];
        // SAFETY: the writable buffer holds the supplied number of bytes.
        let len = unsafe { GetClassNameA(msg.hwnd, class.as_mut_ptr(), class.len() as i32) };
        if &class[..len as usize] != b"Winit Thread Event Target" {
            return false;
        }
        let _ = slint::quit_event_loop();
        true
    });
    slint::BackendSelector::new()
        .with_winit_event_loop_builder(builder)
        .select()
        .expect("window backend");
}

fn main() {
    let autostart =
        cfg!(windows) && std::env::args_os().any(|arg| arg == gdv_core::os::AUTOSTART_ARG);
    let config = CoreConfig::from_env();
    let profile = config.profile.clone().unwrap_or_else(settings::profile_dir);
    #[cfg(windows)]
    let instance = instance::Instance::acquire(&profile);
    if let Err(error) = gdv_core::logging::init(&profile) {
        eprintln!("log init failed: {error}");
    }
    #[cfg(windows)]
    let instance = match instance {
        Ok(Some(instance)) => instance,
        Ok(None) => {
            log::info!("code=already_running");
            return;
        }
        Err(error) => {
            log::error!(
                "code=single_instance_failed os_error={:?}",
                error.raw_os_error()
            );
            std::process::exit(1);
        }
    };
    log::info!(
        "code=app_start version={} build={}",
        gdv_core::logging::BUILD_VERSION,
        gdv_core::logging::BUILD_ID.unwrap_or("local")
    );
    let mut kit = Kit::open(&profile);
    kit.credentials.set_public_clients(&[
        PublicClient {
            adapter_id: gdv_adapter_twitch::ADAPTER_ID,
            client_id: option_env!("GDV_TWITCH_CLIENT_ID"),
            token_service: None,
        },
        PublicClient {
            adapter_id: gdv_adapter_youtube::ADAPTER_ID,
            client_id: option_env!("GDV_GOOGLE_CLIENT_ID"),
            token_service: option_env!("GDV_GOOGLE_TOKEN_SERVICE"),
        },
    ]);
    #[cfg(windows)]
    {
        kit.page_host = Some(Arc::new(gdv_adapter_website::WebView2Host::new(
            profile.join("website-pages"),
        )));
    }
    kit.website_signin = gdv_core::credentials::EdgeSignin::installed(&profile)
        .map(|flow| Arc::new(flow) as Arc<dyn gdv_core::credentials::WebsiteSigninFlow>);
    let core = match start_with_kit(
        config,
        kit.clone(),
        vec![
            Arc::new(gdv_adapter_twitch::Twitch::new(kit.clone())),
            Arc::new(gdv_adapter_youtube::YouTube::new(kit.clone())),
        ],
    ) {
        Ok(core) => core,
        Err(error) => {
            log::error!("code={} part=core_start", error.code.as_str());
            std::process::exit(1);
        }
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let read = |key: &str| {
        runtime
            .block_on(core.settings_get(key))
            .unwrap_or(Value::Null)
    };
    let saved = read("app_window");
    let locale = Arc::new(Locale::new(read("app_language").as_str().unwrap_or("en")));
    kit.set_signin_texts(SigninTexts {
        done: locale.t("shell.signin_done"),
        failed: locale.t("shell.signin_failed"),
    });
    let dark = theme::dark_theme(read("app_theme").as_str(), theme::system_dark());

    #[cfg(windows)]
    setup_window_events();
    let window = AppWindow::new().expect("window");
    window.global::<Theme>().set_dark(dark);
    gdv_app::set_strings(&window, &locale);
    gdv_app::stream_ui::bind(&window, core.clone(), Arc::clone(&locale));
    gdv_app::obs::bind(&window, core.clone(), Arc::clone(&locale));
    gdv_app::overlays::bind(&window, core.clone(), Arc::clone(&locale), profile.clone());
    gdv_app::ports::bind(&window, core.clone(), Arc::clone(&locale));
    gdv_app::preferences_ui::bind(&window, core.clone(), Arc::clone(&locale));

    // A published view reaches the window on its event loop; the window shows
    // it when its place is the current one.
    let weak = window.as_weak();
    let mut shell = Shell::new(core.clone(), Arc::clone(&locale), move |place, view| {
        let view = view.clone();
        let _ = weak.upgrade_in_event_loop(move |window| {
            if window.get_place() == place {
                window.set_view(place_view(&view));
            }
        });
    });
    for place in PLACES {
        let screen: Box<dyn gdv_app::shell::Screen> = match place {
            Place::Settings => Box::new(SettingsScreen(window.as_weak())),
            Place::Setup => Box::new(SetupScreen(window.as_weak())),
            Place::Stream | Place::Overlays => continue,
            Place::Automation => Box::new(TestScreen::for_place(place)),
        };
        shell.register(place, screen).expect("one screen per place");
    }
    let place = saved
        .get("place")
        .and_then(Value::as_str)
        .and_then(place_from_name)
        .unwrap_or_else(|| {
            if runtime
                .block_on(core.sources())
                .is_ok_and(|sources| sources.is_empty())
            {
                Place::Setup
            } else {
                Place::Stream
            }
        });
    show_place(&window, &shell, place);

    let weak = window.as_weak();
    window.on_place_selected(move |place| {
        if let Some(window) = weak.upgrade() {
            show_place(&window, &shell, place);
        }
    });
    let weak = window.as_weak();
    gdv_app::session::follow(core.clone(), move |button| {
        let _ = weak.upgrade_in_event_loop(move |window| {
            window.set_session_running(button.running);
            window.set_session_ready(button.ready);
        });
    });
    // The core answers on the toggle thread; the window stays responsive.
    match gdv_app::session::Toggle::spawn(core.clone()) {
        Ok(toggle) => window.on_session_clicked(move || {
            toggle.click();
        }),
        Err(error) => log::error!("code=session_toggle reason={:?}", error.kind()),
    }
    let weak = window.as_weak();
    window.on_drag_window(move || {
        if let Some(window) = weak.upgrade() {
            window.window().with_winit_window(|w| w.drag_window());
        }
    });
    let weak = window.as_weak();
    window.on_close_window(move || {
        if let Some(window) = weak.upgrade() {
            let _ = window.hide();
        }
        let _ = slint::quit_event_loop();
    });
    window.window().on_close_requested(|| {
        let _ = slint::quit_event_loop();
        slint::CloseRequestResponse::HideWindow
    });

    // The winit window, and with it the monitor list, exists once the window
    // shows. A start at sign-in waits minimised on the taskbar, as in 0.2.7.
    window.show().expect("show window");
    restore_bounds(&window, &saved);
    if autostart {
        minimise_when_created(window.as_weak());
    }
    #[cfg(windows)]
    let _activation = {
        let weak = window.as_weak();
        match instance.on_activate(move || {
            let _ = weak.upgrade_in_event_loop(move |window| {
                if window.window().is_minimized() {
                    window.window().set_minimized(false);
                }
                window.window().with_winit_window(|w| w.focus_window());
            });
        }) {
            Ok(activation) => activation,
            Err(error) => {
                log::error!("code=instance_activation_failed reason={:?}", error.kind());
                shut_down(&runtime, &core);
                std::process::exit(1);
            }
        }
    };
    slint::run_event_loop_until_quit().expect("event loop");

    let bounds = current_bounds(&window, &saved);
    let _ = runtime.block_on(core.settings_set("app_window", bounds));
    shut_down(&runtime, &core);
}

/// Slint creates the winit window on the running event loop and drops a
/// minimise request made before that, so retry until the window exists.
fn minimise_when_created(weak: slint::Weak<AppWindow>) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    if window
        .window()
        .with_winit_window(|w| w.set_minimized(true))
        .is_none()
    {
        slint::Timer::single_shot(std::time::Duration::from_millis(10), move || {
            minimise_when_created(weak)
        });
    }
}

fn show_place(window: &AppWindow, shell: &Shell, place: Place) {
    if place != Place::Settings {
        window.set_platform_app_editor("".into());
        window.set_workspace_place(place);
    }
    window.set_place(place);
    if let Some(view) = shell.view(place) {
        window.set_view(place_view(&view));
    }
    if place == Place::Settings {
        window.invoke_platform_apps_reload();
    }
}

fn place_view(view: &ScreenView) -> PlaceView {
    PlaceView {
        icon: view.icon,
        title: view.title.as_str().into(),
        text: view.text.as_str().into(),
    }
}

/// Place the window at its saved bounds when they lie on a monitor, else
/// center it on the primary monitor at the saved or first-start size.
fn restore_bounds(window: &AppWindow, saved: &Value) {
    let number = |key: &str| saved.get(key).and_then(Value::as_f64);
    let (width, height) = match (number("width"), number("height")) {
        (Some(width), Some(height)) if width >= 100.0 && height >= 100.0 => (width, height),
        _ => DEFAULT_SIZE,
    };
    let slint_window = window.window();
    slint_window.set_size(slint::LogicalSize::new(width as f32, height as f32));
    let scale = f64::from(slint_window.scale_factor());
    // Monitor rectangles in physical pixels: (x, y, width, height).
    let (monitors, primary) = slint_window
        .with_winit_window(|w| {
            let rect = |m: winit::monitor::MonitorHandle| {
                let (origin, extent) = (m.position(), m.size());
                (
                    origin.x,
                    origin.y,
                    extent.width as i32,
                    extent.height as i32,
                )
            };
            let monitors: Vec<_> = w.available_monitors().map(rect).collect();
            let primary = w
                .primary_monitor()
                .or_else(|| w.current_monitor())
                .map(rect);
            (monitors, primary)
        })
        .unwrap_or_default();
    let saved_position = number("x")
        .zip(number("y"))
        .map(|(x, y)| ((x * scale) as i32, (y * scale) as i32));
    let on_screen = |(x, y): (i32, i32)| {
        monitors.iter().any(|(mx, my, mw, mh)| {
            x + 100 > *mx && y >= *my && x < mx + mw - 100 && y < my + mh - 48
        })
    };
    let position = saved_position
        .filter(|position| on_screen(*position))
        .or_else(|| {
            primary.map(|(mx, my, mw, mh)| {
                (
                    mx + (mw - (width * scale) as i32) / 2,
                    my + (mh - (height * scale) as i32) / 2,
                )
            })
        });
    if let Some((x, y)) = position {
        slint_window.set_position(slint::PhysicalPosition::new(x, y));
    }
    if saved.get("maximized").and_then(Value::as_bool) == Some(true) {
        slint_window.set_maximized(true);
    }
}

/// The bounds to store. A maximized window keeps its last normal bounds.
fn current_bounds(window: &AppWindow, saved: &Value) -> Value {
    let place = place_name(window.get_place());
    let maximized = window.window().is_maximized();
    if maximized || window.window().is_minimized() {
        let mut kept = saved.clone();
        if !kept.is_object() {
            kept = json!({});
        }
        kept["maximized"] = json!(maximized);
        kept["place"] = json!(place);
        return kept;
    }
    let scale = f64::from(window.window().scale_factor());
    let position = window.window().position();
    let size = window.window().size();
    json!({
        "x": (f64::from(position.x) / scale).round(),
        "y": (f64::from(position.y) / scale).round(),
        "width": (f64::from(size.width) / scale).round(),
        "height": (f64::from(size.height) / scale).round(),
        "maximized": false,
        "place": place,
    })
}

fn shut_down(runtime: &tokio::runtime::Runtime, core: &CoreHandle) {
    if let Err(error) = runtime.block_on(core.shutdown()) {
        log::error!("code={} part=shutdown", error.code.as_str());
    }
}
