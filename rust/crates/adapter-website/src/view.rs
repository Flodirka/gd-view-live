use crate::{unavailable, Reply, Target};
use gdv_core::credentials::Cookie;
use gdv_core::error::{CoreError, CoreErrorCode};
use gdv_core::guard::{check_request, UPSTREAM_DOMAINS};
use gdv_core::transport::page::{PageEvent, PageId, PageSpec};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use tao::platform::windows::WindowBuilderExtWindows;
use tao::window::{Window, WindowBuilder};
use tokio::sync::mpsc::UnboundedSender;
use url::Url;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    take_pwstr, AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    CallDevToolsProtocolMethodCompletedHandler, GetCookiesCompletedHandler,
    NavigationCompletedEventHandler, ProcessFailedEventHandler, WebMessageReceivedEventHandler,
    WebResourceRequestedEventHandler,
};
use windows_core::{w, Interface, BOOL, HSTRING, PWSTR};
use wry::{
    MemoryUsageLevel, NewWindowResponse, WebContext, WebView, WebViewBuilder,
    WebViewBuilderExtWindows, WebViewExtWindows,
};

// The app window (winit) registers "Window Class", the tao default. A page window
// with that name would get the app's window procedure and crash the process.
pub(crate) const PAGE_WINDOW_CLASS: &str = "GDV Page Window";
const BROWSER_ARGS: &str = "--disable-background-timer-throttling \
    --disable-renderer-backgrounding --disable-backgrounding-occluded-windows \
    --disable-gpu --disable-software-rasterizer";

pub(super) struct Page {
    view: WebView,
    _window: Window,
    spec: PageSpec,
    address: Url,
    session: Session,
}

#[derive(Clone)]
struct Session {
    id: PageId,
    events: UnboundedSender<PageEvent>,
    cookies: Rc<RefCell<Vec<Cookie>>>,
    /// Domains of the seeded session; their cookies stay in every snapshot.
    domains: Rc<[String]>,
    crashed: Rc<Cell<bool>>,
}

impl Page {
    pub(super) fn open(
        target: &Target,
        data_dir: &Path,
        environment: Option<ICoreWebView2Environment>,
        id: PageId,
        spec: PageSpec,
        events: UnboundedSender<PageEvent>,
    ) -> Result<Self, CoreError> {
        let address = Url::parse(&spec.address).map_err(|_| invalid_address())?;
        if !matches!(address.scheme(), "https" | "http") || address.host_str().is_none() {
            return Err(invalid_address());
        }
        check_request(&address)?;
        let window = WindowBuilder::new()
            .with_visible(false)
            .with_focused(false)
            .with_skip_taskbar(true)
            .with_window_classname(PAGE_WINDOW_CLASS)
            .build(target)
            .map_err(|_| unavailable())?;
        let mut context = WebContext::new(Some(data_dir.to_owned()));
        let origin = address.origin();
        let blocked = events.clone();
        let mut builder = WebViewBuilder::new_with_web_context(&mut context)
            // The parent window stays hidden. An invisible controller drops DevTools key events.
            .with_visible(true)
            .with_focused(false)
            .with_incognito(true)
            .with_profile_name(format!("gdv-page-{}", id.0))
            .with_additional_browser_args(BROWSER_ARGS)
            .with_navigation_handler(move |uri| {
                let Ok(url) = Url::parse(&uri) else {
                    return false;
                };
                if url.origin() == origin {
                    return true;
                }
                if let Some(host) = url.host_str() {
                    let _ = blocked.send(PageEvent::Blocked {
                        page: id,
                        host: host.to_owned(),
                    });
                }
                false
            })
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny);
        if let Some(environment) = environment {
            builder = builder.with_environment(environment);
        }
        let mut scripts = String::new();
        if spec.chrome_shim {
            scripts.push_str(include_str!("chrome.js"));
        }
        for script in &spec.document_start {
            scripts.push_str("\n;\n");
            scripts.push_str(script);
        }
        if !scripts.is_empty() {
            builder = builder.with_initialization_script(guarded_script(&address, &scripts));
        }
        let view = builder.build(&window).map_err(|_| unavailable())?;
        #[cfg(test)]
        assert!(!window.is_visible());
        view.set_memory_usage_level(MemoryUsageLevel::Low)
            .map_err(|_| unavailable())?;
        let browser = view.webview();
        restrict_requests(&browser, view.environment()).map_err(|_| unavailable())?;
        let mut cookies = spec.cookies.clone();
        sort_cookies(&mut cookies);
        let mut domains: Vec<_> = cookies.iter().map(|cookie| cookie.domain.clone()).collect();
        domains.dedup();
        let session = Session {
            id,
            events,
            cookies: Rc::new(RefCell::new(cookies)),
            domains: domains.into(),
            crashed: Rc::new(Cell::new(false)),
        };
        let manager = cookie_manager(&browser).map_err(|_| unavailable())?;
        seed_cookies(&manager, &spec.cookies).map_err(|_| unavailable())?;
        add_handlers(&browser, &address, session.clone()).map_err(|_| unavailable())?;
        view.load_url(&spec.address).map_err(|_| unavailable())?;
        Ok(Self {
            view,
            _window: window,
            spec,
            address,
            session,
        })
    }

    pub(super) fn environment(&self) -> ICoreWebView2Environment {
        self.view.environment()
    }

    pub(super) fn into_restart_spec(self) -> (PageSpec, UnboundedSender<PageEvent>) {
        let mut spec = self.spec;
        spec.cookies.clone_from(&self.session.cookies.borrow());
        (spec, self.session.events)
    }

    pub(super) fn inject(&mut self, script: String) -> Result<(), CoreError> {
        let browser = self.view.webview();
        let source = HSTRING::from(guarded_script(&self.address, &script));
        AddScriptToExecuteOnDocumentCreatedCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| {
                unsafe { browser.AddScriptToExecuteOnDocumentCreated(&source, &handler) }?;
                Ok(())
            }),
            Box::new(|result, _| result),
        )
        .map_err(|_| unavailable())?;
        self.spec.document_start.push(script);
        Ok(())
    }

    pub(super) fn devtools(&self, method: &str, params: &Value, reply: Reply<Value>) {
        let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
            move |result, response| {
                let result = result
                    .map_err(|_| protocol_error())
                    .and_then(|_| serde_json::from_str(&response).map_err(|_| protocol_error()));
                let _ = reply.send(result);
                Ok(())
            },
        ));
        unsafe {
            let _ = self.view.webview().CallDevToolsProtocolMethod(
                &HSTRING::from(method),
                &HSTRING::from(params.to_string()),
                &handler,
            );
        }
    }

    pub(super) fn maintain(&self) -> Result<(), CoreError> {
        if self.session.crashed.get() {
            return Err(CoreError::new(CoreErrorCode::ConnectionLost));
        }
        let browser = self.view.webview();
        let handler =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|result, _| result));
        unsafe {
            browser.CallDevToolsProtocolMethod(
                w!("HeapProfiler.collectGarbage"),
                w!("{}"),
                &handler,
            )
        }
        .and_then(|()| refresh_cookies(&browser, &self.address, &self.session))
        .map_err(|_| unavailable())
    }
}

fn invalid_address() -> CoreError {
    CoreError::new(CoreErrorCode::InvalidAddress)
}

fn protocol_error() -> CoreError {
    CoreError::new(CoreErrorCode::ProtocolError)
}

fn guarded_script(address: &Url, script: &str) -> String {
    let origin = Value::String(address.origin().ascii_serialization());
    format!("if (window === window.top && location.origin === {origin}) {{\n{script}\n}}")
}

fn restrict_requests(
    browser: &ICoreWebView2,
    environment: ICoreWebView2Environment,
) -> windows_core::Result<()> {
    let filters = browser.cast::<ICoreWebView2_22>()?;
    let add_filter = |url: &HSTRING, context| unsafe {
        filters.AddWebResourceRequestedFilterWithRequestSourceKinds(
            url,
            context,
            COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
        )
    };
    for domain in UPSTREAM_DOMAINS {
        for host in [domain.to_owned(), format!("*.{domain}")] {
            for suffix in ["", "."] {
                add_filter(
                    &HSTRING::from(format!("*://{host}{suffix}/*")),
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                )?;
            }
        }
    }
    for context in [
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT,
    ] {
        add_filter(&HSTRING::from("*"), context)?;
    }
    let handler = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args {
            unsafe {
                let empty =
                    environment.CreateWebResourceResponse(None, 204, w!("No Content"), w!(""))?;
                args.SetResponse(&empty)?;
            }
        }
        Ok(())
    }));
    unsafe { browser.add_WebResourceRequested(&handler, &mut 0) }
}

fn add_handlers(
    browser: &ICoreWebView2,
    address: &Url,
    session: Session,
) -> windows_core::Result<()> {
    let origin = address.origin();
    let message_session = session.clone();
    let message = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args.filter(|_| !message_session.crashed.get()) {
            let source = read_string(|out| unsafe { args.Source(out) })?;
            if Url::parse(&source).is_ok_and(|source| source.origin() == origin) {
                let data = read_string(|out| unsafe { args.WebMessageAsJson(out) })?;
                if let Ok(Value::Object(data)) = serde_json::from_str(&data) {
                    let _ = message_session.events.send(PageEvent::Message {
                        page: message_session.id,
                        data: Value::Object(data),
                    });
                }
            }
        }
        Ok(())
    }));
    let navigation_session = session.clone();
    let address = address.clone();
    let navigation = NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
        if let (Some(browser), Some(args)) = (sender, args) {
            let mut success = BOOL::default();
            unsafe { args.IsSuccess(&mut success)? };
            if success.as_bool() && !navigation_session.crashed.get() {
                let _ = navigation_session.events.send(PageEvent::Loaded {
                    page: navigation_session.id,
                });
                refresh_cookies(&browser, &address, &navigation_session)?;
            }
        }
        Ok(())
    }));
    let process_failed = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args {
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
            unsafe { args.ProcessFailedKind(&mut kind)? };
            if matches!(
                kind,
                COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                    | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
            ) && !session.crashed.replace(true)
            {
                let _ = session.events.send(PageEvent::Crashed { page: session.id });
            }
        }
        Ok(())
    }));
    unsafe {
        browser.add_WebMessageReceived(&message, &mut 0)?;
        browser.add_NavigationCompleted(&navigation, &mut 0)?;
        browser.add_ProcessFailed(&process_failed, &mut 0)
    }
}

fn cookie_manager(browser: &ICoreWebView2) -> windows_core::Result<ICoreWebView2CookieManager> {
    unsafe { browser.cast::<ICoreWebView2_2>()?.CookieManager() }
}

fn seed_cookies(
    manager: &ICoreWebView2CookieManager,
    cookies: &[Cookie],
) -> windows_core::Result<()> {
    for cookie in cookies {
        unsafe {
            let seeded = manager.CreateCookie(
                &HSTRING::from(&cookie.name),
                &HSTRING::from(&cookie.value),
                &HSTRING::from(&cookie.domain),
                &HSTRING::from(&cookie.path),
            )?;
            seeded.SetIsSecure(cookie.secure)?;
            seeded.SetIsHttpOnly(cookie.http_only)?;
            if let Some(expires) = cookie.expires {
                seeded.SetExpires(expires as f64)?;
            }
            manager.AddOrUpdateCookie(&seeded)?;
        }
    }
    Ok(())
}

fn refresh_cookies(
    browser: &ICoreWebView2,
    address: &Url,
    session: &Session,
) -> windows_core::Result<()> {
    let session = session.clone();
    let domain = address.host_str().unwrap_or_default().to_owned();
    let handler = GetCookiesCompletedHandler::create(Box::new(move |result, cookies| {
        result?;
        if let Some(cookies) = cookies.filter(|_| !session.crashed.get()) {
            let mut count = 0;
            unsafe { cookies.Count(&mut count)? };
            let mut snapshot = Vec::new();
            for index in 0..count {
                let cookie = unsafe { cookies.GetValueAtIndex(index)? };
                let cookie = read_cookie(&cookie)?;
                let suffix = cookie.domain.strip_prefix('.');
                if domain == suffix.unwrap_or(&cookie.domain)
                    || suffix.is_some_and(|suffix| domain.ends_with(&format!(".{suffix}")))
                    || session.domains.contains(&cookie.domain)
                {
                    snapshot.push(cookie);
                }
            }
            sort_cookies(&mut snapshot);
            if *session.cookies.borrow() != snapshot {
                session.cookies.replace(snapshot.clone());
                let _ = session.events.send(PageEvent::CookiesChanged {
                    page: session.id,
                    cookies: snapshot,
                });
            }
        }
        Ok(())
    }));
    unsafe { cookie_manager(browser)?.GetCookies(w!(""), &handler) }
}

fn sort_cookies(cookies: &mut [Cookie]) {
    cookies.sort_by(|a, b| (&a.domain, &a.path, &a.name).cmp(&(&b.domain, &b.path, &b.name)));
}

fn read_cookie(cookie: &ICoreWebView2Cookie) -> windows_core::Result<Cookie> {
    unsafe {
        let mut expires = 0.0;
        let mut session = BOOL::default();
        let mut secure = BOOL::default();
        let mut http_only = BOOL::default();
        cookie.Expires(&mut expires)?;
        cookie.IsSession(&mut session)?;
        cookie.IsSecure(&mut secure)?;
        cookie.IsHttpOnly(&mut http_only)?;
        Ok(Cookie {
            name: read_string(|out| cookie.Name(out))?,
            value: read_string(|out| cookie.Value(out))?,
            domain: read_string(|out| cookie.Domain(out))?,
            path: read_string(|out| cookie.Path(out))?,
            expires: (!session.as_bool()).then_some(expires as u64),
            secure: secure.as_bool(),
            http_only: http_only.as_bool(),
        })
    }
}

fn read_string(
    get: impl FnOnce(*mut PWSTR) -> windows_core::Result<()>,
) -> windows_core::Result<String> {
    let mut value = PWSTR::null();
    get(&mut value)?;
    Ok(take_pwstr(value))
}
