//! Hidden chat pages on the WebView2 runtime.

#![cfg(windows)]

#[cfg(test)]
mod tests;
mod view;

use gdv_core::error::{CoreError, CoreErrorCode};
use gdv_core::transport::page::{PageEvent, PageFuture, PageHost, PageId, PageSpec};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tao::event::Event;
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::platform::windows::EventLoopBuilderExtWindows;
use tokio::sync::{mpsc, oneshot};
use view::Page;

const TRIM_INTERVAL: Duration = Duration::from_secs(30);

/// Lazily starts the STA worker on first open with an app-owned data directory.
pub struct WebView2Host {
    data_dir: PathBuf,
    worker: Mutex<Option<EventLoopProxy<Command>>>,
}

impl WebView2Host {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            worker: Mutex::new(None),
        }
    }

    fn dispatch<T: Send + 'static>(
        &self,
        start: bool,
        job: impl FnOnce(&mut Worker, &Target, Reply<T>) + Send + 'static,
    ) -> PageFuture<T> {
        let (reply, result) = oneshot::channel();
        let sent = (|| {
            let mut worker = self.worker.lock().map_err(|_| unavailable())?;
            if start && worker.is_none() {
                *worker = Some(Worker::spawn(self.data_dir.clone())?);
            }
            worker
                .as_ref()
                .ok_or_else(missing)?
                .send_event(Command::Run(Box::new(move |worker, target| {
                    if !reply.is_closed() {
                        job(worker, target, reply);
                    }
                })))
                .map_err(|_| unavailable())
        })();
        Box::pin(async move {
            sent?;
            result.await.map_err(|_| unavailable())?
        })
    }
}

impl Drop for WebView2Host {
    fn drop(&mut self) {
        if let Ok(Some(worker)) = self.worker.get_mut() {
            let _ = worker.send_event(Command::Shutdown);
        }
    }
}

impl PageHost for WebView2Host {
    fn open(&self, spec: PageSpec, events: mpsc::UnboundedSender<PageEvent>) -> PageFuture<PageId> {
        self.dispatch(true, move |worker, target, reply| {
            let id = PageId(worker.next_id);
            worker.next_id += 1;
            let result = worker.open(target, id, spec, events).map(|()| id);
            if let Err(Ok(page)) = reply.send(result) {
                worker.pages.remove(&page);
            }
        })
    }

    fn inject(&self, page: PageId, script: String) -> PageFuture<()> {
        self.dispatch(false, move |worker, _, reply| {
            let _ = reply.send(worker.page(page).and_then(|page| page.inject(script)));
        })
    }

    fn devtools(&self, page: PageId, method: String, params: Value) -> PageFuture<Value> {
        self.dispatch(false, move |worker, _, reply| match worker.page(page) {
            Ok(page) => page.devtools(&method, &params, reply),
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        })
    }

    fn close(&self, page: PageId) -> PageFuture<()> {
        self.dispatch(false, move |worker, _, reply| {
            let _ = reply.send(worker.pages.remove(&page).map(drop).ok_or_else(missing));
        })
    }

    fn trim_memory(&self, page: PageId) -> PageFuture<()> {
        self.dispatch(false, move |worker, _, reply| {
            let _ = reply.send(worker.page(page).and_then(|page| page.maintain()));
        })
    }

    fn restart(&self, page: PageId) -> PageFuture<()> {
        self.dispatch(false, move |worker, target, reply| {
            let result = worker.restart(target, page);
            let _ = reply.send(result);
        })
    }
}

type Reply<T> = oneshot::Sender<Result<T, CoreError>>;
type Target = EventLoopWindowTarget<Command>;
type Job = Box<dyn FnOnce(&mut Worker, &Target) + Send>;

enum Command {
    Run(Job),
    Shutdown,
}

struct Worker {
    data_dir: PathBuf,
    next_id: u64,
    pages: HashMap<PageId, Page>,
}

impl Worker {
    fn spawn(data_dir: PathBuf) -> Result<EventLoopProxy<Command>, CoreError> {
        let (ready, started) = std::sync::mpsc::sync_channel(0);
        std::thread::Builder::new()
            .name("gdv-webview2".into())
            .spawn(move || {
                let mut event_loop = EventLoopBuilder::with_user_event()
                    .with_any_thread(true)
                    .build();
                if ready.send(event_loop.create_proxy()).is_err() {
                    return;
                }
                let mut worker = Self {
                    data_dir,
                    next_id: 1,
                    pages: HashMap::new(),
                };
                let mut next_trim = Instant::now() + TRIM_INTERVAL;
                event_loop.run_return(|event, target, flow| {
                    match event {
                        Event::UserEvent(Command::Run(job)) => {
                            let was_empty = worker.pages.is_empty();
                            job(&mut worker, target);
                            if was_empty {
                                next_trim = Instant::now() + TRIM_INTERVAL;
                            }
                        }
                        Event::UserEvent(Command::Shutdown) => {
                            worker.pages.clear();
                            *flow = ControlFlow::Exit;
                            return;
                        }
                        Event::NewEvents(_) if Instant::now() >= next_trim => {
                            for page in worker.pages.values() {
                                let _ = page.maintain();
                            }
                            next_trim = Instant::now() + TRIM_INTERVAL;
                        }
                        _ => {}
                    }
                    *flow = if worker.pages.is_empty() {
                        ControlFlow::Wait
                    } else {
                        ControlFlow::WaitUntil(next_trim)
                    };
                });
            })
            .map_err(|_| unavailable())?;
        started.recv().map_err(|_| unavailable())
    }

    fn open(
        &mut self,
        target: &Target,
        id: PageId,
        spec: PageSpec,
        events: mpsc::UnboundedSender<PageEvent>,
    ) -> Result<(), CoreError> {
        let environment = self.pages.values().next().map(Page::environment);
        let page = Page::open(target, &self.data_dir, environment, id, spec, events)?;
        self.pages.insert(id, page);
        Ok(())
    }

    fn page(&mut self, id: PageId) -> Result<&mut Page, CoreError> {
        self.pages.get_mut(&id).ok_or_else(missing)
    }

    fn restart(&mut self, target: &Target, id: PageId) -> Result<(), CoreError> {
        let page = self.pages.remove(&id).ok_or_else(missing)?;
        let (spec, events) = page.into_restart_spec();
        self.open(target, id, spec, events)
    }
}

fn unavailable() -> CoreError {
    CoreError::new(CoreErrorCode::ConnectFailed)
}

fn missing() -> CoreError {
    CoreError::new(CoreErrorCode::SourceMissing)
}
