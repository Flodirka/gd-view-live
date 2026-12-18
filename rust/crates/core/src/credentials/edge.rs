//! Website sign-in in the installed Microsoft Edge (`docs/PLATFORMS.md`,
//! Website transport, Sign-in). Platforms refuse sign-in in an embedded page,
//! so the app never shows one.
//!
//! 1. Edge starts with the app's own profile folder and the sign-in address.
//!    No DevTools port is open while the user signs in, and no other Edge
//!    profile is touched.
//! 2. The user signs in and closes the window; Edge exits.
//! 3. The same profile starts again without a window, with a DevTools port on
//!    127.0.0.1. The flow reads the cookies and closes Edge.
//!
//! The cookies then go to the session store (the vault). Dropping the sign-in
//! future ends the Edge it started.

use super::{website, Cookie, WebsiteSession, WebsiteSigninFlow};
use crate::adapter::WebsiteSignin;
use crate::error::{CoreError, CoreErrorCode};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio_tungstenite::tungstenite::Message;

/// Time allowed for the window-less Edge to open its DevTools port.
const START_TIMEOUT: Duration = Duration::from_secs(20);
/// Time allowed for one DevTools answer, and for Edge to exit after
/// `Browser.close`.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// The file in the profile folder where Edge writes its DevTools port and
/// browser path.
const PORT_FILE: &str = "DevToolsActivePort";

/// The Edge sign-in flow of one app profile. One sign-in runs at a time: the
/// Edge profile folder admits one Edge.
#[derive(Clone)]
pub struct EdgeSignin {
    browser: PathBuf,
    profile: PathBuf,
    busy: Arc<tokio::sync::Mutex<()>>,
}

impl EdgeSignin {
    /// A flow that starts `browser` with the Edge profile folder `profile`.
    pub fn new(browser: PathBuf, profile: PathBuf) -> Self {
        Self {
            browser,
            profile,
            busy: Arc::default(),
        }
    }

    /// The flow of an app profile with the installed Edge, keeping the Edge
    /// profile in `<app profile>/edge`; `None` when Edge is not installed.
    pub fn installed(app_profile: &Path) -> Option<Self> {
        installed_edge().map(|browser| Self::new(browser, app_profile.join("edge")))
    }
}

/// The installed Edge, from its standard install folders.
pub fn installed_edge() -> Option<PathBuf> {
    ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|root| {
            PathBuf::from(root)
                .join("Microsoft")
                .join("Edge")
                .join("Application")
                .join("msedge.exe")
        })
        .find(|path| path.is_file())
}

impl WebsiteSigninFlow for EdgeSignin {
    fn sign_out(
        &self,
        signin: WebsiteSignin,
    ) -> Pin<Box<dyn Future<Output = Result<(), CoreError>> + Send + '_>> {
        Box::pin(async move {
            let _busy = self
                .busy
                .try_lock()
                .map_err(|_| CoreError::new(CoreErrorCode::SigninPending))?;
            if self.profile.is_dir() {
                self.cookies(Some(signin)).await?;
            }
            Ok(())
        })
    }

    fn sign_in(
        &self,
        _adapter_id: &str,
        signin: WebsiteSignin,
    ) -> Pin<Box<dyn Future<Output = Result<WebsiteSession, CoreError>> + Send>> {
        let flow = self.clone();
        Box::pin(async move {
            let _busy = flow
                .busy
                .clone()
                .try_lock_owned()
                .map_err(|_| CoreError::new(CoreErrorCode::SigninPending))?;
            std::fs::create_dir_all(&flow.profile)
                .map_err(|_| CoreError::new(CoreErrorCode::CredentialIo))?;
            let mut window = Edge::start(
                flow.command()
                    .arg("--new-window")
                    .arg(signin.signin_address),
            )?;
            window.exited().await?;
            let cookies = flow.cookies(None).await?;
            website::session_from(signin, cookies).await
        })
    }
}

impl EdgeSignin {
    /// Edge with the app's profile folder.
    fn command(&self) -> Command {
        let mut command = Command::new(&self.browser);
        command
            .arg(format!("--user-data-dir={}", self.profile.display()))
            .args(["--no-first-run", "--no-default-browser-check"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    /// Read cookies or remove one login in the app's windowless Edge.
    async fn cookies(&self, clear: Option<WebsiteSignin>) -> Result<Vec<Cookie>, CoreError> {
        let port_file = self.profile.join(PORT_FILE);
        let _ = std::fs::remove_file(&port_file);
        let mut edge = Edge::start(self.command().args([
            "--headless=new",
            "--remote-debugging-address=127.0.0.1",
            "--remote-debugging-port=0",
            "about:blank",
        ]))?;
        let cookies = read_over_devtools(&port_file, clear).await?;
        // Wait for the browser to flush the profile before reporting success.
        tokio::time::timeout(ANSWER_TIMEOUT, edge.exited())
            .await
            .map_err(|_| CoreError::new(CoreErrorCode::SigninTimeout))??;
        Ok(cookies)
    }
}

/// One started Edge with every process it starts. Dropping it ends them
/// all: on Windows the processes run in a job object that closes with it.
struct Edge {
    child: Child,
    #[cfg(windows)]
    job: Option<job::Job>,
}

impl Edge {
    fn start(command: &mut Command) -> Result<Self, CoreError> {
        let child = command
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| CoreError::new(CoreErrorCode::SigninBrowserMissing))?;
        #[cfg(windows)]
        let job = job::Job::new().filter(|job| job.add(&child));
        Ok(Self {
            child,
            #[cfg(windows)]
            job,
        })
    }

    /// Wait until the started process and every process it started have
    /// exited, so the profile is free and no Edge process remains.
    async fn exited(&mut self) -> Result<(), CoreError> {
        self.child
            .wait()
            .await
            .map_err(|_| CoreError::new(CoreErrorCode::Internal))?;
        #[cfg(windows)]
        if let Some(job) = &self.job {
            while job.active() > 0 {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        Ok(())
    }

    /// The number of running processes of this Edge (tests).
    #[cfg(all(test, windows))]
    fn active(&self) -> u32 {
        self.job.as_ref().map_or(0, job::Job::active)
    }
}

#[cfg(windows)]
mod job {
    use tokio::process::Child;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
        JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    /// A job object that ends its processes when its handle closes.
    pub(super) struct Job(HANDLE);

    // SAFETY: a job handle may be used and closed from any thread.
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    impl Job {
        pub(super) fn new() -> Option<Self> {
            // SAFETY: null attributes and name create an unnamed job; the
            // limit structure lives for the call and has the size given.
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return None;
                }
                let job = Self(handle);
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let set = SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                (set != 0).then_some(job)
            }
        }

        /// Put a started process into the job; its later processes follow.
        pub(super) fn add(&self, child: &Child) -> bool {
            let Some(process) = child.raw_handle() else {
                return false;
            };
            // SAFETY: both handles are open for the call.
            unsafe { AssignProcessToJobObject(self.0, process as HANDLE) != 0 }
        }

        /// The number of processes in the job that still run.
        pub(super) fn active(&self) -> u32 {
            // SAFETY: the structure lives for the call and has the size given.
            unsafe {
                let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
                let read = QueryInformationJobObject(
                    self.0,
                    JobObjectBasicAccountingInformation,
                    (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                    std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    std::ptr::null_mut(),
                );
                if read == 0 {
                    0
                } else {
                    info.ActiveProcesses
                }
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: the handle is open and closed once; closing it ends the
            // processes of the job.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

async fn read_over_devtools(
    port_file: &Path,
    clear: Option<WebsiteSignin>,
) -> Result<Vec<Cookie>, CoreError> {
    let address = tokio::time::timeout(START_TIMEOUT, async {
        loop {
            if let Some(address) = tokio::fs::read_to_string(port_file)
                .await
                .ok()
                .and_then(|text| devtools_address(&text))
            {
                return address;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .map_err(|_| CoreError::new(CoreErrorCode::SigninTimeout))?;
    let mut socket = crate::transport::ws::open(&address, &[]).await?;
    let cookies = devtools(&mut socket, "Storage.getCookies", json!({})).await?;
    let result = if let Some(signin) = clear {
        let expired = expired_cookies(&cookies, signin)?;
        if !expired.is_empty() {
            devtools(
                &mut socket,
                "Storage.setCookies",
                json!({"cookies": expired}),
            )
            .await?;
            let check = devtools(&mut socket, "Storage.getCookies", json!({})).await?;
            if !expired_cookies(&check, signin)?.is_empty() {
                return Err(CoreError::new(CoreErrorCode::CredentialIo));
            }
        }
        Vec::new()
    } else {
        cookies_from(&cookies)?
    };
    let close = json!({ "id": 2, "method": "Browser.close" });
    socket
        .send(Message::text(close.to_string()))
        .await
        .map_err(|_| protocol_error())?;
    Ok(result)
}

/// Expire only this site's cookies and those used by its sign-in provider.
/// Keep the exact key, including path and partition, but never send the value.
fn expired_cookies(answer: &Value, signin: WebsiteSignin) -> Result<Vec<Value>, CoreError> {
    let login = url::Url::parse(signin.signin_address).map_err(|_| protocol_error())?;
    let host = login.host_str().ok_or_else(protocol_error)?;
    let cookies = answer["result"]["cookies"]
        .as_array()
        .ok_or_else(protocol_error)?;
    let mut expired = Vec::new();
    for cookie in cookies {
        let domain = cookie["domain"].as_str().ok_or_else(protocol_error)?;
        if !website::in_domain(domain, signin.cookie_domain) && !website::in_domain(host, domain) {
            continue;
        }
        let mut item = json!({"value": "", "expires": 1});
        for key in [
            "name",
            "domain",
            "path",
            "secure",
            "httpOnly",
            "partitionKey",
        ] {
            if let Some(value) = cookie.get(key) {
                item[key] = value.clone();
            }
        }
        expired.push(item);
    }
    Ok(expired)
}

async fn devtools(
    socket: &mut crate::transport::ws::WsStream,
    method: &str,
    params: Value,
) -> Result<Value, CoreError> {
    tokio::time::timeout(ANSWER_TIMEOUT, async {
        let request = json!({ "id": 1, "method": method, "params": params });
        socket
            .send(Message::text(request.to_string()))
            .await
            .map_err(|_| protocol_error())?;
        while let Some(message) = socket.next().await {
            let Ok(Message::Text(text)) = message else {
                continue;
            };
            let answer: Value = serde_json::from_str(&text).map_err(|_| protocol_error())?;
            if answer["id"] == 1 {
                return if answer.get("result").is_some() {
                    Ok(answer)
                } else {
                    Err(protocol_error())
                };
            }
        }
        Err(protocol_error())
    })
    .await
    .map_err(|_| CoreError::new(CoreErrorCode::SigninTimeout))?
}

fn protocol_error() -> CoreError {
    CoreError::new(CoreErrorCode::ProtocolError)
}

/// The browser address in a complete `DevToolsActivePort` file: the port on
/// the first line, the browser path on the second.
fn devtools_address(text: &str) -> Option<String> {
    let mut lines = text.lines();
    let port: u16 = lines.next()?.trim().parse().ok().filter(|port| *port > 0)?;
    let path = lines.next()?.trim();
    path.starts_with("/devtools/browser/")
        .then(|| format!("ws://127.0.0.1:{port}{path}"))
}

/// The cookies of a `Storage.getCookies` answer.
fn cookies_from(answer: &Value) -> Result<Vec<Cookie>, CoreError> {
    let list = answer["result"]["cookies"]
        .as_array()
        .ok_or_else(protocol_error)?;
    Ok(list
        .iter()
        .filter_map(|cookie| {
            let text = |key: &str| cookie[key].as_str().map(str::to_string);
            let expires = cookie["expires"]
                .as_f64()
                .filter(|expires| *expires > 0.0 && cookie["session"] != true)
                .map(|expires| expires as u64);
            Some(Cookie {
                name: text("name")?,
                value: text("value")?,
                domain: text("domain")?,
                path: text("path").unwrap_or_else(|| "/".into()),
                expires,
                secure: cookie["secure"] == true,
                http_only: cookie["httpOnly"] == true,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_port_file_gives_the_browser_address_once_complete() {
        assert_eq!(
            devtools_address("9222\n/devtools/browser/abc-1\n").as_deref(),
            Some("ws://127.0.0.1:9222/devtools/browser/abc-1")
        );
        assert_eq!(devtools_address(""), None);
        assert_eq!(devtools_address("9222\n"), None);
        assert_eq!(devtools_address("0\n/devtools/browser/abc"), None);
        assert_eq!(devtools_address("x\n/devtools/browser/abc"), None);
        assert_eq!(devtools_address("9222\n/json"), None);
    }

    #[test]
    fn signout_targets_only_the_site_and_its_login_provider() {
        let signin = WebsiteSignin {
            signin_address: "https://accounts.id.invalid/login",
            cookie_domain: "chat.invalid",
            session_cookie: "session",
            account_check: None,
        };
        let answer = json!({"result":{"cookies":[
            {"domain": ".CHAT.invalid", "name": "main", "value": "private", "path": "/"},
            {"domain": "www.chat.invalid", "name": "page", "path": "/chat"},
            {"domain": ".id.invalid", "name": "provider"},
            {"domain": "accounts.id.invalid", "name": "account"},
            {"domain": "otherchat.invalid", "name": "unrelated"},
            {"domain": "chat.invalid.example", "name": "other"}
        ]}});
        let expired = expired_cookies(&answer, signin).unwrap();
        assert_eq!(expired.len(), 4);
        assert!(expired
            .iter()
            .all(|c| c["value"] == "" && c["expires"] == 1));
        assert_eq!(expired[1]["path"], "/chat");
    }

    #[test]
    fn devtools_cookies_become_session_cookies() {
        let answer = json!({ "id": 1, "result": { "cookies": [
            { "name": "session", "value": "v1", "domain": ".test.invalid", "path": "/",
              "expires": 1_900_000_000.5, "session": false, "secure": true, "httpOnly": true },
            { "name": "pref", "value": "v2", "domain": "chat.test.invalid", "path": "/x",
              "expires": -1, "session": true, "secure": false, "httpOnly": false },
            { "name": "broken" }
        ] } });
        let cookies = cookies_from(&answer).unwrap();
        assert_eq!(cookies.len(), 2);
        assert_eq!(cookies[0].expires, Some(1_900_000_000));
        assert!(cookies[0].secure && cookies[0].http_only);
        assert_eq!(cookies[1].expires, None);
        assert_eq!(cookies[1].path, "/x");
        assert_eq!(
            cookies_from(&json!({ "id": 1, "error": {} }))
                .unwrap_err()
                .code,
            CoreErrorCode::ProtocolError
        );
    }

    #[tokio::test]
    async fn a_missing_browser_and_a_second_sign_in_answer_codes() {
        let dir = crate::settings::temp_profile("edge-missing");
        let flow = EdgeSignin::new(dir.join("no-such-browser.exe"), dir.join("edge"));
        let signin = WebsiteSignin {
            signin_address: "http://127.0.0.1:1/signin",
            cookie_domain: "127.0.0.1",
            session_cookie: "session",
            account_check: None,
        };
        let error = flow.sign_in("test", signin).await.unwrap_err();
        assert_eq!(error.code, CoreErrorCode::SigninBrowserMissing);

        let _held = flow.busy.clone().try_lock_owned().unwrap();
        let error = flow.sign_in("test", signin).await.unwrap_err();
        assert_eq!(error.code, CoreErrorCode::SigninPending);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole flow with the installed Edge and a loopback site: the
    /// sign-in page sets the session cookie and closes its window, as a user
    /// would; the flow reads the cookie without a window and names the
    /// account. Opens a short Edge window, so it runs on request:
    /// `cargo test -p gdv-core edge -- --ignored`.
    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "starts the installed Edge"]
    async fn edge_signs_in_on_a_loopback_site_and_leaves_no_process() {
        use tokio::io::AsyncWriteExt;
        let browser = installed_edge().expect("Edge is installed");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let Some(request) = crate::testkit::read_http_request(&mut socket).await else {
                        return;
                    };
                    let answer = match request.path() {
                        "/signin" => "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\n\
                            set-cookie: session=synthetic-session; Path=/; Max-Age=3600; HttpOnly\r\n\
                            set-cookie: pref=1; Path=/\r\nconnection: close\r\n\r\n\
                            <p>signed in</p><script>setTimeout(function(){window.close()},300)</script>"
                            .to_string(),
                        "/stay" => "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\n\
                            connection: close\r\n\r\n<p>waiting</p>"
                            .to_string(),
                        "/api/me"
                            if request.headers.get("authorization").map(String::as_str)
                                == Some("Test synthetic-session") =>
                        {
                            let body = r#"{"id":"7","login":"viewer_one"}"#;
                            format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        }
                        "/api/me" => {
                            "HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n".to_string()
                        }
                        _ => "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n".to_string(),
                    };
                    let _ = socket.write_all(answer.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        let leak = |text: String| -> &'static str { Box::leak(text.into_boxed_str()) };
        let dir = crate::settings::temp_profile("edge-loopback");
        let _ = std::fs::remove_dir_all(&dir);
        let flow = EdgeSignin::new(browser, dir.join("edge"));
        let signin = WebsiteSignin {
            signin_address: leak(format!("http://127.0.0.1:{port}/signin")),
            cookie_domain: "127.0.0.1",
            session_cookie: "session",
            account_check: Some(crate::adapter::AccountCheck {
                address: leak(format!("http://127.0.0.1:{port}/api/me")),
                auth_cookie: "session",
                auth_scheme: "Test",
                id: "/id",
                name: "/login",
            }),
        };
        let session = tokio::time::timeout(Duration::from_secs(60), flow.sign_in("test", signin))
            .await
            .expect("the sign-in ends")
            .unwrap();
        let credentials = super::super::Credentials::open(&dir);
        credentials.set_website_session("test", &session).unwrap();
        credentials
            .sign_out(
                "test",
                crate::adapter::SourceMode::Website,
                crate::adapter::AccountRole::Main,
                Some((&flow, signin)),
            )
            .await
            .unwrap();
        assert!(credentials.website_session("test").unwrap().is_none());
        let remaining = flow.cookies(None).await.unwrap();
        assert!(
            !remaining.iter().any(|c| c.name == "session"),
            "Edge kept the login"
        );

        let account = session.account.unwrap();
        assert_eq!(
            (account.id.as_str(), account.name.as_str()),
            ("7", "viewer_one")
        );
        let cookie = session
            .cookies
            .iter()
            .find(|cookie| cookie.name == "session")
            .unwrap();
        assert_eq!(cookie.value, "synthetic-session");
        assert!(cookie.http_only && cookie.expires.is_some());

        // No Edge of the sign-in holds the profile: a new Edge of the same
        // profile runs on its own instead of handing its address over and
        // exiting. Dropping it ends its whole process tree, as a cancelled
        // sign-in does.
        let mut stay = flow.command();
        stay.arg(format!("http://127.0.0.1:{port}/stay"));
        let edge = Edge::start(&mut stay).unwrap();
        let pid = edge.child.id().unwrap();
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(edge.active() > 1, "Edge runs with its own processes");
        drop(edge);
        for _ in 0..50 {
            if !running(pid) {
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the dropped Edge still runs");
    }

    #[cfg(windows)]
    fn running(pid: u32) -> bool {
        let list = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&list.stdout).contains(&format!(" {pid} "))
    }
}
