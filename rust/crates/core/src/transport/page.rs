//! Page host contract for the Website page engine (`docs/PLATFORMS.md`,
//! Website transport, Engines).
//!
//! A host runs hidden chat pages: it opens a page with scripts that run at
//! document start and, on request, the `chrome.*` shim that capture scripts
//! call; it sends DevTools commands, closes a page, frees a page's memory and
//! restarts a page. The generic page engine and each platform's data use this
//! contract; no host implementation is named here.

use crate::credentials::Cookie;
use crate::error::CoreError;
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use tokio::sync::mpsc;

/// A page of one host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageId(pub u64);

/// What to open.
#[derive(Debug, Clone, PartialEq)]
pub struct PageSpec {
    pub address: String,
    /// Scripts that run at document start of every load, in this order,
    /// before the page's own scripts.
    pub document_start: Vec<String>,
    /// Install the `chrome.*` shim (`chrome.runtime.sendMessage`,
    /// `chrome.runtime.onMessage`) that capture scripts call. Messages the
    /// scripts send arrive as [`PageEvent::Message`].
    pub chrome_shim: bool,
    /// Cookies set before the first load: the Website session.
    pub cookies: Vec<Cookie>,
}

/// What a host reports about its pages.
#[derive(Debug, Clone, PartialEq)]
pub enum PageEvent {
    Loaded {
        page: PageId,
    },
    /// A script sent a message through the shim.
    Message {
        page: PageId,
        data: Value,
    },
    /// The website set or renewed cookies; the engine writes them back to the
    /// session store.
    CookiesChanged {
        page: PageId,
        cookies: Vec<Cookie>,
    },
    /// The page tried to leave its website for another host; the host refused.
    Blocked {
        page: PageId,
        host: String,
    },
    /// The page process ended.
    Crashed {
        page: PageId,
    },
}

pub type PageFuture<T> = Pin<Box<dyn Future<Output = Result<T, CoreError>> + Send>>;

pub trait PageHost: Send + Sync {
    /// Open a hidden page. The host sends every event of the page on `events`.
    fn open(&self, spec: PageSpec, events: mpsc::UnboundedSender<PageEvent>) -> PageFuture<PageId>;

    /// Add a script that runs at document start of the page's next loads.
    fn inject(&self, page: PageId, script: String) -> PageFuture<()>;

    /// Send one DevTools protocol command and return its result, for example
    /// `Input.insertText` for a send.
    fn devtools(&self, page: PageId, method: String, params: Value) -> PageFuture<Value>;

    fn close(&self, page: PageId) -> PageFuture<()>;

    /// Ask the page process to free memory it does not need now.
    fn trim_memory(&self, page: PageId) -> PageFuture<()>;

    /// Reload the page in a new process with the same spec.
    fn restart(&self, page: PageId) -> PageFuture<()>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::TestPageHost;
    use serde_json::json;

    /// The test host proves the contract: open with the session and the
    /// shim, a message from a script, a DevTools send, inject, trim, restart
    /// and close.
    #[tokio::test]
    async fn the_test_host_runs_every_operation_of_the_contract() {
        let host = TestPageHost::default();
        let (events, mut received) = mpsc::unbounded_channel();
        let spec = PageSpec {
            address: "https://chat.test.invalid/test_channel".into(),
            document_start: vec!["/* capture */".into()],
            chrome_shim: true,
            cookies: vec![],
        };
        let page = host.open(spec.clone(), events).await.unwrap();
        assert_eq!(received.recv().await, Some(PageEvent::Loaded { page }));
        assert_eq!(host.spec(page), Some(spec));

        host.emit(page, json!({ "message": { "chatmessage": "hi" } }));
        assert!(matches!(
            received.recv().await,
            Some(PageEvent::Message { .. })
        ));

        let answer = host
            .devtools(page, "Input.insertText".into(), json!({ "text": "hello" }))
            .await
            .unwrap();
        assert_eq!(answer, json!({}));
        host.inject(page, "/* late */".into()).await.unwrap();
        host.trim_memory(page).await.unwrap();
        host.restart(page).await.unwrap();
        assert_eq!(received.recv().await, Some(PageEvent::Loaded { page }));
        host.close(page).await.unwrap();
        assert_eq!(
            host.calls(),
            vec![
                "open",
                "devtools Input.insertText",
                "inject",
                "trim_memory",
                "restart",
                "close"
            ]
        );
        assert!(host.devtools(page, "x".into(), json!({})).await.is_err());
    }
}
