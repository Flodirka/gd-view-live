//! Website chat uses the session of the signed-in account. A loaded page
//! alone never counts as a connection.
use super::{PageEvent, PageHost, PageId, PageSpec};
use crate::adapter::{
    Capabilities, CaptureCapabilities, Engine, InsertInto, SendCapabilities, SigninCapabilities,
    Source, SourceHandle, SourceInput, SourceMode, SourceSink, Submit, WebsiteData, WebsiteSignin,
};
use crate::stream::{StreamCapabilities, StreamFields};
use crate::{CoreError, CoreErrorCode as Code, Kit};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{sleep, timeout};

fn channel(value: &str) -> bool {
    (1..=100).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

impl WebsiteData {
    pub fn capabilities(&self, max_length: usize) -> Capabilities {
        Capabilities {
            capture: CaptureCapabilities {
                chat: true,
                ..Default::default()
            },
            send: Some(SendCapabilities {
                max_length: Some(max_length),
                split: None,
            }),
            signin: SigninCapabilities {
                website: true,
                api: false,
            },
            stream: self.stream_script.map(|_| StreamCapabilities {
                read: self.stream_read.to_vec(),
                edit: vec![],
                labels: vec![],
                thumbnail_max_bytes: None,
            }),
        }
    }

    pub fn start(
        &self,
        kit: &Kit,
        id: &'static str,
        signin: WebsiteSignin,
        sink: SourceSink,
    ) -> Result<Box<dyn Source>, CoreError> {
        sink.progress("website_session");
        let host = kit
            .page_host
            .clone()
            .ok_or_else(|| CoreError::new(Code::ConnectFailed))?;
        let vault = kit.credentials.clone();
        let mut session = vault
            .website_session(id)?
            .ok_or_else(|| CoreError::new(Code::SessionMissing))?;
        let valid = move |cookies: &[crate::credentials::Cookie]| {
            cookies.iter().any(|c| {
                c.name == signin.session_cookie
                    && !c.value.is_empty()
                    && (c.domain.trim_start_matches('.') == signin.cookie_domain
                        || c.domain.ends_with(&format!(".{}", signin.cookie_domain)))
            })
        };
        if !valid(&session.cookies) {
            return Err(CoreError::new(Code::SessionExpired));
        }
        let account = session
            .account
            .as_ref()
            .map(|a| a.name.clone())
            .unwrap_or_default();
        let address = self.chat.address;
        if address.contains("{channel}") && !channel(&account) {
            return Err(CoreError::new(Code::SessionExpired));
        }
        let mut spec = PageSpec {
            address: address.replace("{channel}", &account),
            document_start: vec![
                include_str!("chat.js").into(),
                self.chat.capture_script.into(),
            ],
            chrome_shim: false,
            cookies: session.cookies.clone(),
        };
        let (tx, mut sends) = mpsc::unbounded_channel();
        let (refresh, mut reads) = mpsc::unbounded_channel::<oneshot::Sender<_>>();
        let mut source = SourceHandle::new(
            sink.source_id(),
            id.into(),
            SourceMode::Website,
            Engine::Page,
            tx,
        );
        let stream_script = self.stream_script;
        if stream_script.is_some() {
            source.set_page_stream_refresh(refresh);
        }
        let stopped = source.stopped();
        let insert = self.insert;
        let signin_host = url::Url::parse(signin.signin_address)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned));
        let retry_chat = self.retry_chat;
        tokio::spawn(async move {
            tokio::pin!(stopped);
            let mut retry = super::backoff::Backoff::default();
            loop {
                let (events, mut rx) = mpsc::unbounded_channel();
                sink.progress("page_open");
                spec.cookies.clone_from(&session.cookies);
                let result = match host.open(spec.clone(), events).await {
                    Err(error) => {
                        sink.step_failed("page_open", &error);
                        Err(error)
                    }
                    Ok(page) => {
                        let run = async {
                            let mut ready = false;
                            let mut step = "page_opened";
                            sink.progress(step);
                            let mut reported = 0;
                            let mut loads = 0u32;
                            let mut bound_channel = String::new();
                            let mut restarted = false;
                            let deadline = sleep(Duration::from_secs(60));
                            tokio::pin!(deadline);
                            loop {
                                tokio::select! {
                                    _ = &mut deadline, if !ready => {
                                        log::warn!("code=connect_failed source={} part=page_ready_timeout loads={loads} step={step}", sink.source_id().0);
                                        let code = if step == "chat_list" {Code::ChatNotReady} else {Code::ConnectFailed};
                                        return Err(CoreError::new(code));
                                    }
                                    Some((text, flags, reply)) = sends.recv() => {
                                        let outcome = if !ready || flags.bot {
                                            Err(CoreError::new(Code::SendNotDeclared))
                                        } else {
                                            timeout(Duration::from_secs(8), post(&*host, page, insert, text)).await
                                                .unwrap_or_else(|_| Err(CoreError::new(Code::ConnectionLost)))
                                        };
                                        let _ = reply.send(outcome);
                                    }
                                    Some(reply) = reads.recv() => {
                                        if !reply.is_closed() {
                                            let outcome = match stream_script {
                                                Some(script) if ready => {
                                                    timeout(Duration::from_secs(8), read_stream(&*host, page, script, &bound_channel)).await
                                                        .unwrap_or_else(|_| Err(CoreError::new(Code::ConnectionLost)))
                                                }
                                                _ => Err(CoreError::new(Code::NotRunning)),
                                            };
                                            let _ = reply.send(outcome);
                                        }
                                    }
                                    event = rx.recv() => match event {
                                        None => return Err(CoreError::new(Code::ConnectionLost)),
                                        Some(PageEvent::Crashed {..}) => {
                                            if restarted {return Err(CoreError::new(Code::ConnectionLost));}
                                            restarted = true;
                                            ready = false;
                                            step = "page_restart";
                                            sink.progress(step);
                                            reported = 0;
                                            sink.lost(CoreError::new(Code::ConnectionLost));
                                            deadline.as_mut().reset(tokio::time::Instant::now() + Duration::from_secs(60));
                                            host.restart(page).await?;
                                        }
                                        Some(PageEvent::CookiesChanged {cookies, ..}) => {
                                            let active = valid(&cookies);
                                            vault.replace_snapshot(id, &mut session, cookies)?;
                                            if !active {return Err(CoreError::new(Code::SessionExpired));}
                                        }
                                        Some(PageEvent::Loaded {..}) => loads += 1,
                                        Some(PageEvent::Blocked {host, ..}) if !ready => {
                                            // The website sends a refused session to its sign-in page.
                                            if signin_host.as_ref() == Some(&host) {
                                                sink.progress("signin_page");
                                                return Err(CoreError::new(Code::SessionExpired));
                                            }
                                            step = "other_site";
                                            sink.progress(step);
                                        }
                                        Some(PageEvent::Blocked {..}) => {}
                                        Some(PageEvent::Message {data, ..}) => match data["event"].as_str() {
                                            Some("progress") if !ready && reported < 16 => {
                                                if let Some(next) = page_step(&data) {
                                                    if retry_chat && step != next {
                                                        deadline.as_mut().reset(tokio::time::Instant::now() + Duration::from_secs(60));
                                                    }
                                                    step = next;
                                                    sink.progress(step);
                                                    reported += 1;
                                                }
                                            }
                                            Some("ready") if !ready => {
                                                let name = data["channel"].as_str().unwrap_or("");
                                                if !channel(name) || (!account.is_empty() && account != name) {
                                                    return Err(CoreError::new(Code::InputNotAChannel));
                                                }
                                                bound_channel = name.to_owned();
                                                sink.bound(SourceInput::Username(bound_channel.clone()));
                                                retry.reset();
                                                sink.chat_response();
                                                sink.connected();
                                                ready = true;
                                            }
                                            Some("offline") => return Err(CoreError::new(Code::StreamNotLive)),
                                            Some("signedOut") => return Err(CoreError::new(Code::SessionExpired)),
                                            Some("lost") => return Err(CoreError::new(Code::ConnectionLost)),
                                            Some("chat") if ready => {
                                                if let Some(message) = message(id, &data) {
                                                    sink.chat_response();
                                                    sink.push(message);
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                            }
                        };
                        let outcome: Result<(), CoreError> = tokio::select! {
                            biased;
                            _ = &mut stopped => Ok(()),
                            result = run => result,
                        };
                        let _ = host.close(page).await;
                        outcome
                    }
                };
                let Err(error) = result else { return };
                if !retry_chat
                    || !matches!(
                        error.code,
                        Code::StreamNotLive
                            | Code::ChatNotReady
                            | Code::ConnectFailed
                            | Code::ConnectionLost
                    )
                {
                    return sink.failed(error);
                }
                sink.lost(error);
                tokio::select! {
                    biased;
                    _ = &mut stopped => return,
                    _ = sink.wait_to_retry(retry.next_delay()) => {}
                }
            }
        });
        Ok(Box::new(source))
    }
}

// A page can post arbitrary data. Only fixed diagnostic codes may reach the log.
fn page_step(data: &Value) -> Option<&'static str> {
    let step = data["step"].as_str()?;
    [
        "account",
        "advanced",
        "advanced_failed",
        "ambiguous",
        "missing",
        "channel_live",
        "player",
        "chat_list",
        "redirect",
        "unbound",
    ]
    .into_iter()
    .find(|&code| code == step)
}

#[test]
fn page_diagnostics_never_forward_free_text() {
    assert_eq!(
        page_step(&json!({"step":"account","name":"private"})),
        Some("account")
    );
    assert_eq!(page_step(&json!({"step":"account\nprivate"})), None);
    assert_eq!(
        page_step(&json!({"step":"https://example.invalid/private"})),
        None
    );
}

fn metadata_text(value: String) -> Option<String> {
    let text = value.trim();
    (!text.is_empty() && text.len() <= 2048).then(|| text.to_owned())
}

/// A description: YouTube allows 5000 characters.
fn long_text(value: String) -> Option<String> {
    let text = value.trim();
    (!text.is_empty() && text.chars().count() <= 5000).then(|| text.to_owned())
}

async fn read_stream(
    host: &dyn PageHost,
    page: PageId,
    script: &str,
    channel: &str,
) -> Result<StreamFields, CoreError> {
    let expression = format!("({script})({})", json!(channel));
    let result = host
        .devtools(
            page,
            "Runtime.evaluate".into(),
            json!({"expression": expression, "awaitPromise": true, "returnByValue": true}),
        )
        .await?;
    if result.get("exceptionDetails").is_some() {
        return Err(CoreError::new(Code::ProtocolError));
    }
    let value = result
        .pointer("/result/value")
        .ok_or_else(|| CoreError::new(Code::ProtocolError))?;
    let fields = serde_json::from_value::<StreamFields>(value.clone())
        .map_err(|_| CoreError::new(Code::ProtocolError))?;
    Ok(StreamFields {
        live: fields.live,
        title: fields.title.and_then(metadata_text),
        category: fields.category.and_then(metadata_text),
        tags: fields.tags.map(|tags| {
            tags.into_iter()
                .filter_map(metadata_text)
                .take(100)
                .collect()
        }),
        viewers: fields.viewers.filter(|_| fields.live == Some(true)),
        description: fields.description.and_then(long_text),
        thumbnail: fields.thumbnail.filter(|address| {
            address.len() <= 2048
                && url::Url::parse(address).is_ok_and(|url| {
                    url.scheme() == "https" && crate::guard::check_request(&url).is_ok()
                })
        }),
        ..StreamFields::default()
    })
}

// Only forward bounded text. A website cannot supply relay commands, HTML,
// sender metadata or a different adapter's payload type.
fn message(id: &str, data: &Value) -> Option<Value> {
    let name = data["name"].as_str()?.trim();
    let text = data["text"].as_str()?.trim();
    if name.is_empty() || name.len() > 512 || text.is_empty() || text.len() > 8192 {
        return None;
    }
    let escape = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    Some(json!({"type":id,"chatname":escape(name),"chatmessage":escape(text),"textonly":true}))
}

async fn post(
    host: &dyn PageHost,
    page: PageId,
    insert: InsertInto,
    text: String,
) -> Result<(), CoreError> {
    let selector = json!(insert.input_selector);
    let focus = format!("(() => {{const el=document.querySelector({selector}); if(!el || !el.isConnected || el.disabled || el.getAttribute('aria-disabled')==='true' || !(el.isContentEditable || el.tagName==='TEXTAREA') || (el.value || el.innerText || '').trim()) return false; el.focus(); return document.activeElement===el}})()");
    let check = |expression: String| async move {
        let result = host
            .devtools(
                page,
                "Runtime.evaluate".into(),
                json!({"expression":expression, "returnByValue":true}),
            )
            .await?;
        if result.pointer("/result/value") == Some(&Value::Bool(true)) {
            Ok(())
        } else {
            Err(CoreError::new(Code::SendNotDeclared))
        }
    };
    check(focus).await?;
    host.devtools(page, "Input.insertText".into(), json!({"text":text}))
        .await?;
    check(format!(
        "document.activeElement===document.querySelector({selector})"
    ))
    .await?;
    match insert.submit {
        Submit::Key("Enter") => {
            for event in ["keyDown","keyUp"] {
                host.devtools(page, "Input.dispatchKeyEvent".into(),
                    json!({"type":event,"key":"Enter","code":"Enter","windowsVirtualKeyCode":13})).await?;
            }
        }
        Submit::Click(button) => check(format!("(() => {{const b=document.querySelector({}); if(!b || b.disabled)return false; b.click();return true}})()",json!(button))).await?,
        _ => return Err(CoreError::new(Code::SendNotDeclared)),
    }
    Ok(())
}
