#![cfg(windows)]

use gdv_adapter_website::WebView2Host;
use gdv_core::adapter::{Adapter, Engine, SourceId, SourceSignal, SourceSink, WebsiteSignin};
use gdv_core::credentials::{Cookie, WebsiteSession};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn signed_in_youtube_website_finds_its_channel_and_receives_chat() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/account", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut offline = true;
        for incoming in listener.incoming() {
            let mut socket = incoming.unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut lines = BufReader::new(&socket).lines().map_while(Result::ok);
            let Some(request) = lines.next() else {
                continue;
            };
            let signed_in = lines.take_while(|line| !line.is_empty()).any(|line| {
                line.to_lowercase().starts_with("cookie:") && line.contains("session=fixture")
            });
            let path = request.split_whitespace().nth(1).unwrap();
            let page = match path {
                "/account" if signed_in => {
                    r#"<script>window.ytcfg={get:key=>key==="LOGGED_IN"?true:undefined}</script>"#
                }
                "/account_advanced" if signed_in => {
                    r#"{"url":"/channel/UCAAAAAAAAAAAAAAAAAAAAAA"}"#
                }
                "/channel/UCAAAAAAAAAAAAAAAAAAAAAA/live" if offline => {
                    offline = false;
                    "<p>No current broadcast</p>"
                }
                "/channel/UCAAAAAAAAAAAAAAAAAAAAAA/live" => {
                    r#"<script>location.replace('/watch?v=aaaaaaaaaaa')</script>"#
                }
                "/watch?v=aaaaaaaaaaa" => {
                    r#"<script>window.ytInitialPlayerResponse={videoDetails:{channelId:"UCAAAAAAAAAAAAAAAAAAAAAA",videoId:"aaaaaaaaaaa",isLiveContent:true,isLive:true}}</script>"#
                }
                "/live_chat?is_popout=1&v=aaaaaaaaaaa" => {
                    r#"<yt-live-chat-app><div id="items" class="yt-live-chat-item-list-renderer"></div></yt-live-chat-app>
                    <script>setTimeout(()=>{for(let i=1;i<=5;i++)document.getElementById('items').insertAdjacentHTML('beforeend','<yt-live-chat-text-message-renderer><span id="author-name">Fixture</span><span id="message">Line '+i+'</span></yt-live-chat-text-message-renderer>')},1800)</script>"#
                }
                _ => "",
            };
            let _ = write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                page.len()
            );
            if path.starts_with("/live_chat?") {
                break;
            }
        }
    });
    let profile = gdv_core::temp_profile(&format!("youtube-website-chat-{}", std::process::id()));
    gdv_core::logging::init(&profile).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut kit = gdv_core::Kit::open(&profile);
        kit.page_host = Some(Arc::new(WebView2Host::new(profile.join("pages"))));
        let adapter = gdv_adapter_youtube::YouTube::new(kit.clone());
        let mut data = adapter.website().unwrap();
        data.chat.address = Box::leak(address.into_boxed_str());
        let signin = WebsiteSignin {
            signin_address: "http://127.0.0.1",
            cookie_domain: "127.0.0.1",
            session_cookie: "session",
            account_check: None,
        };
        let session = WebsiteSession {
            account: None,
            cookies: vec![Cookie {
                name: "session".into(),
                domain: "127.0.0.1".into(),
                value: "fixture".into(),
                path: "/".into(),
                expires: None,
                http_only: true,
                secure: false,
            }],
        };
        kit.credentials
            .set_website_session("youtube", &session)
            .unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = SourceSink::new(SourceId(123), Engine::Page, 1, tx);
        let source = data.start(&kit, "youtube", signin, sink).unwrap();
        tokio::time::timeout(Duration::from_secs(30), async {
            let mut waiting = false;
            let mut connected = false;
            let mut received = 0;
            while received < 5 {
                match rx.recv().await.unwrap().signal {
                    SourceSignal::Lost(e) if e.code == gdv_core::CoreErrorCode::StreamNotLive => {
                        waiting = true
                    }
                    SourceSignal::Connected => {
                        assert!(waiting);
                        connected = true;
                    }
                    SourceSignal::Payload(value) => {
                        assert!(connected);
                        received += 1;
                        assert_eq!(value["chatmessage"], format!("Line {received}"));
                        assert_eq!(value["type"], "youtube");
                    }
                    SourceSignal::Failed(e) => panic!("source failed: {:?}", e.code),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        source.stop();
    });
    drop(runtime);
    let trace = std::fs::read_to_string(profile.join("gdv-core.log")).unwrap();
    for step in [
        "page_opened",
        "account",
        "advanced",
        "channel_live",
        "player",
        "chat_list",
    ] {
        assert!(trace.contains(&format!("step={step} ")), "{step}");
    }
    for private in [
        "Fixture",
        "Line 1",
        "UCAAAAAAAAAAAAAAAAAAAAAA",
        "aaaaaaaaaaa",
        "127.0.0.1",
    ] {
        assert!(!trace.contains(private));
    }
    let _ = std::fs::remove_dir_all(profile);
}

/// YouTube answers `/account` with a redirect to the Google sign-in when it no
/// longer accepts the session. The source must ask for a new sign-in at once.
#[test]
fn a_session_the_site_refuses_ends_as_expired() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for incoming in listener.incoming() {
            let mut socket = incoming.unwrap();
            let _ = BufReader::new(&socket).lines().next();
            // `localhost` is another origin than the page's 127.0.0.1.
            let _ = write!(
                socket,
                "HTTP/1.1 303 See Other\r\nLocation: http://localhost:{port}/ServiceLogin\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
    });
    let profile =
        gdv_core::temp_profile(&format!("youtube-website-expired-{}", std::process::id()));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut kit = gdv_core::Kit::open(&profile);
        kit.page_host = Some(Arc::new(WebView2Host::new(profile.join("pages"))));
        let mut data = gdv_adapter_youtube::YouTube::new(kit.clone())
            .website()
            .unwrap();
        data.chat.address = Box::leak(format!("http://127.0.0.1:{port}/account").into_boxed_str());
        let signin = WebsiteSignin {
            signin_address: "http://localhost/signin",
            cookie_domain: "127.0.0.1",
            session_cookie: "session",
            account_check: None,
        };
        let session = WebsiteSession {
            account: None,
            cookies: vec![Cookie {
                name: "session".into(),
                domain: "127.0.0.1".into(),
                value: "refused".into(),
                path: "/".into(),
                expires: None,
                http_only: true,
                secure: false,
            }],
        };
        kit.credentials
            .set_website_session("youtube", &session)
            .unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = SourceSink::new(SourceId(124), Engine::Page, 1, tx);
        let source = data.start(&kit, "youtube", signin, sink).unwrap();
        let error = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let SourceSignal::Failed(error) = rx.recv().await.unwrap().signal {
                    return error;
                }
            }
        })
        .await
        .expect("the source kept waiting for a page it cannot open");
        assert_eq!(error.code, gdv_core::CoreErrorCode::SessionExpired);
        source.stop();
    });
    drop(runtime);
    let _ = std::fs::remove_dir_all(profile);
}
