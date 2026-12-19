//! A child browser displays the same local page as OBS, inside a scaled frame.
use super::{widget_url, CoreError, CoreHandle, Url};
use serde_json::json;
use slint::winit_030::winit::window::Window;
use std::path::Path;
use wry::{NewWindowResponse, Rect, WebContext, WebView, WebViewBuilder};

pub async fn address(
    core: &CoreHandle,
    id: &str,
    dimensions: (u32, u32),
    fit: bool,
    samples: &[String],
    adapters: &[String],
) -> Result<Url, CoreError> {
    let mut url = widget_url(core, id).await?;
    url.path_segments_mut()
        .expect("local URL")
        .pop()
        .push("preview.html");
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("width", &dimensions.0.to_string())
            .append_pair("height", &dimensions.1.to_string())
            .append_pair("fit", if fit { "1" } else { "0" });
        for text in samples {
            query.append_pair("sample", text);
        }
        for adapter in adapters {
            query.append_pair("adapter", adapter);
        }
    }
    Ok(url)
}

pub struct Preview {
    view: WebView,
    url: Url,
}

impl Preview {
    /// `on_message` gets each message of the preview page (`preview.html` `post`).
    pub fn open(
        parent: &Window,
        dir: &Path,
        bounds: Rect,
        url: &Url,
        on_message: impl Fn(&str) + 'static,
    ) -> wry::Result<Self> {
        let mut context = WebContext::new(Some(dir.join("overlay-preview")));
        let allowed = url.origin();
        let view = WebViewBuilder::new_with_web_context(&mut context)
            .with_incognito(true)
            .with_focused(false)
            .with_bounds(bounds)
            .with_navigation_handler(move |uri| {
                Url::parse(&uri).is_ok_and(|url| url.origin() == allowed)
            })
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_ipc_handler(move |request| on_message(request.body()))
            .with_url(url.as_str())
            .build_as_child(parent)?;
        Ok(Self {
            view,
            url: url.clone(),
        })
    }

    pub fn set_bounds(&self, bounds: Rect) -> wry::Result<()> {
        self.view.set_bounds(bounds)
    }

    pub fn refresh(&mut self, url: &Url) -> Option<wry::Result<()>> {
        if url.origin() != self.url.origin() {
            return None;
        }
        if url == &self.url {
            return Some(self.view.evaluate_script(
                "if (window.gdvTestMessage) window.gdvTestMessage({overlay_settings_changed:{widget_id:null}})",
            ));
        }
        let result = self.view.load_url(url.as_str());
        if result.is_ok() {
            self.url = url.clone();
        }
        Some(result)
    }

    /// Outline the parts of one editor element in the preview.
    pub fn select(&self, element: &str) -> wry::Result<()> {
        self.view.evaluate_script(&format!(
            "window.gdvSelect && window.gdvSelect({})",
            json!(element)
        ))
    }

    /// Draw the overlay with other settings until the next saved change; `None` draws the saved ones.
    pub fn try_settings(&self, settings: Option<&serde_json::Value>) -> wry::Result<()> {
        self.view.evaluate_script(&format!(
            "window.gdvTry && window.gdvTry({})",
            json!(settings)
        ))
    }

    pub fn test_message(&self, adapter: &str, name: &str, text: &str) -> wry::Result<()> {
        let payload = json!({"type":adapter,"chatname":name,"chatmessage":text,"textonly":true});
        self.view
            .evaluate_script(&format!("window.gdvTestMessage({payload})"))
    }
}
