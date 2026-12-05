//! Adapter registry (`docs/PLATFORMS.md`, Registry).
//!
//! Lookup and the capability check live here. No adapter or platform is known
//! to the hub: it asks the registry for a type, an id, an engine or a
//! capability.

use crate::adapter::{
    Adapter, Capabilities, Engine, SigninData, SiteProtocolModule, SourceMode, WebsiteData,
};
use std::sync::Arc;

/// The registered adapters of one core process.
#[derive(Default)]
pub struct Registry {
    adapters: Vec<Arc<dyn Adapter>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one adapter. A second registration of the same id replaces it.
    pub fn register(&mut self, adapter: Arc<dyn Adapter>) {
        let id = adapter.id().to_string();
        self.adapters.retain(|entry| entry.id() != id);
        self.adapters.push(adapter);
    }

    /// All registered adapters, in registration order.
    pub fn list(&self) -> Vec<Arc<dyn Adapter>> {
        self.adapters.clone()
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Adapter>> {
        self.adapters.iter().find(|entry| entry.id() == id).cloned()
    }

    /// The adapter that owns a payload `type`, for example the YouTube adapter
    /// for `youtubeshorts`.
    pub fn for_type(&self, payload_type: &str) -> Option<Arc<dyn Adapter>> {
        self.adapters
            .iter()
            .find(|entry| entry.types().contains(&payload_type))
            .cloned()
    }

    /// The engines of a mode, in the adapter's order of preference.
    pub fn engines(&self, id: &str, mode: SourceMode) -> Vec<Engine> {
        self.get(id)
            .map(|adapter| adapter.engines(mode).to_vec())
            .unwrap_or_default()
    }

    /// The adapter's capabilities for one engine of a mode.
    pub fn capabilities_on(
        &self,
        id: &str,
        mode: SourceMode,
        engine: Engine,
    ) -> Option<Capabilities> {
        let adapter = self.get(id)?;
        if !adapter.engines(mode).contains(&engine) {
            return None;
        }
        Some(adapter.engine_capabilities(mode, engine))
    }

    /// `send.max_length` for one engine of a mode.
    pub fn max_length_on(&self, id: &str, mode: SourceMode, engine: Engine) -> Option<usize> {
        self.capabilities_on(id, mode, engine)
            .and_then(|capabilities| capabilities.max_length())
    }

    /// `true` when the adapter declares the capability at `path` for the given
    /// `mode`, on its preferred engine. `can_on` asks one engine.
    pub fn can(&self, id: &str, mode: SourceMode, path: &str) -> bool {
        let Some(adapter) = self.get(id) else {
            return false;
        };
        match adapter.engines(mode).first() {
            Some(engine) => self.can_on(id, mode, *engine, path),
            None => false,
        }
    }

    /// `true` when the adapter declares the capability at `path` for one
    /// engine of the mode. An engine the mode does not offer declares nothing.
    pub fn can_on(&self, id: &str, mode: SourceMode, engine: Engine, path: &str) -> bool {
        let Some(adapter) = self.get(id) else {
            return false;
        };
        if !adapter.engines(mode).contains(&engine) {
            return false;
        }
        if path == "modes" {
            return true;
        }
        declared_for_mode(&adapter.engine_capabilities(mode, engine), path)
    }

    /// The Website platform data of a page engine, when the adapter has any.
    pub fn website(&self, id: &str) -> Option<WebsiteData> {
        self.get(id).and_then(|adapter| adapter.website())
    }

    /// Sign-in data per mode.
    pub fn signin(&self, id: &str) -> SigninData {
        self.get(id)
            .map(|adapter| adapter.signin())
            .unwrap_or_default()
    }

    /// The adapter's site-protocol module, when it has one.
    pub fn site_protocol(&self, id: &str) -> Option<Arc<dyn SiteProtocolModule>> {
        self.get(id).and_then(|adapter| adapter.site_protocol())
    }
}

/// Read one capability path for a specific mode: snake-case field names joined
/// by `.` for nesting (`docs/CONTRACT.md`, Names).
pub fn declared_for_mode(capabilities: &Capabilities, path: &str) -> bool {
    match path {
        "send" => capabilities.send.is_some(),
        "send.max_length" => capabilities.max_length().is_some(),
        "capture.chat" => capabilities.capture.chat,
        "capture.events" => !capabilities.capture.events.is_empty(),
        "capture.user_id" => !capabilities.capture.user_id.is_empty(),
        "signin.website" => capabilities.signin.website,
        "signin.api" => capabilities.signin.api,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{
        Adapter, Capabilities, Engine, InputKind, SendCapabilities, SigninCapabilities, Source,
        SourceInput, SourceMode, SourceSink, Support,
    };
    use crate::error::CoreError;
    use crate::testkit::TestAdapter;
    use std::collections::HashMap;

    struct StubAdapter {
        id: String,
        types: Vec<&'static str>,
        modes: Vec<SourceMode>,
        capabilities_map: HashMap<SourceMode, Capabilities>,
    }

    impl Adapter for StubAdapter {
        fn id(&self) -> &str {
            &self.id
        }
        fn support(&self) -> Support {
            Support::Tested
        }
        fn types(&self) -> &[&str] {
            &self.types
        }
        fn input_kind(&self) -> InputKind {
            InputKind::Handle
        }
        fn parse_input(&self, _value: &str) -> Result<SourceInput, CoreError> {
            Ok(SourceInput::Username("test".into()))
        }
        fn modes(&self) -> &[SourceMode] {
            &self.modes
        }
        fn capabilities(&self, mode: SourceMode) -> Capabilities {
            self.capabilities_map
                .get(&mode)
                .cloned()
                .unwrap_or_default()
        }
        fn start(
            &self,
            _mode: SourceMode,
            _engine: Engine,
            _input: SourceInput,
            _sink: SourceSink,
        ) -> Result<Box<dyn Source>, CoreError> {
            unimplemented!("not needed for registry tests")
        }
    }

    fn make_test_registry() -> Registry {
        let mut registry = Registry::new();
        let twitch = Arc::new(StubAdapter {
            id: "twitch".into(),
            types: vec!["twitch"],
            modes: vec![SourceMode::Website, SourceMode::Api],
            capabilities_map: {
                let mut m = HashMap::new();
                m.insert(
                    SourceMode::Website,
                    Capabilities {
                        capture: Default::default(),
                        send: Some(SendCapabilities {
                            max_length: Some(500),
                        }),
                        signin: SigninCapabilities {
                            website: true,
                            api: false,
                        },
                    },
                );
                m.insert(
                    SourceMode::Api,
                    Capabilities {
                        capture: Default::default(),
                        send: Some(SendCapabilities {
                            max_length: Some(500),
                        }),
                        signin: SigninCapabilities {
                            website: false,
                            api: true,
                        },
                    },
                );
                m
            },
        });
        let youtube = Arc::new(StubAdapter {
            id: "youtube".into(),
            types: vec!["youtube", "youtubeshorts"],
            modes: vec![SourceMode::Website, SourceMode::Api],
            capabilities_map: {
                let mut m = HashMap::new();
                m.insert(
                    SourceMode::Website,
                    Capabilities {
                        capture: Default::default(),
                        send: Some(SendCapabilities {
                            max_length: Some(200),
                        }),
                        signin: SigninCapabilities {
                            website: true,
                            api: false,
                        },
                    },
                );
                m.insert(
                    SourceMode::Api,
                    Capabilities {
                        capture: Default::default(),
                        send: Some(SendCapabilities {
                            max_length: Some(200),
                        }),
                        signin: SigninCapabilities {
                            website: false,
                            api: true,
                        },
                    },
                );
                m
            },
        });
        registry.register(twitch);
        registry.register(youtube);
        registry
    }

    #[test]
    fn registry_for_type_maps_youtubeshorts_to_youtube() {
        let registry = make_test_registry();
        let adapter = registry.for_type("youtubeshorts");
        assert!(adapter.is_some());
        assert_eq!(adapter.unwrap().id(), "youtube");

        let adapter = registry.for_type("twitch");
        assert!(adapter.is_some());
        assert_eq!(adapter.unwrap().id(), "twitch");

        assert!(registry.for_type("unknown").is_none());
    }

    #[test]
    fn registry_can_checks_send_capability_per_mode() {
        let registry = make_test_registry();
        assert!(registry.can("twitch", SourceMode::Api, "send"));
        assert!(registry.can("twitch", SourceMode::Website, "send"));
        assert!(registry.can("youtube", SourceMode::Api, "send"));
        assert!(registry.can("youtube", SourceMode::Website, "send"));
        assert!(!registry.can("unknown", SourceMode::Api, "send"));
    }

    #[test]
    fn registry_can_checks_modes_per_mode() {
        let registry = make_test_registry();
        assert!(registry.can("twitch", SourceMode::Api, "modes"));
        assert!(registry.can("twitch", SourceMode::Website, "modes"));
        assert!(!registry.can("unknown", SourceMode::Api, "modes"));
    }

    #[test]
    fn registry_can_checks_signin_per_mode() {
        let registry = make_test_registry();
        assert!(registry.can("twitch", SourceMode::Website, "signin.website"));
        assert!(!registry.can("twitch", SourceMode::Website, "signin.api"));
        assert!(!registry.can("twitch", SourceMode::Api, "signin.website"));
        assert!(registry.can("twitch", SourceMode::Api, "signin.api"));
    }

    #[test]
    fn engine_order_comes_from_the_adapter() {
        let mut registry = Registry::new();
        registry.register(Arc::new(TestAdapter::default()));
        assert_eq!(registry.engines("test", SourceMode::Api), vec![Engine::Api]);
        assert_eq!(
            registry.engines("test", SourceMode::Website),
            vec![Engine::SiteProtocol, Engine::Page]
        );
        assert!(registry.engines("unknown", SourceMode::Website).is_empty());
    }

    #[test]
    fn capability_check_takes_the_engine() {
        let mut registry = Registry::new();
        registry.register(Arc::new(TestAdapter::default()));
        // The page engine carries no website user id; the site protocol does.
        assert!(!registry.can_on("test", SourceMode::Website, Engine::Page, "capture.user_id"));
        assert!(registry.can_on(
            "test",
            SourceMode::Website,
            Engine::SiteProtocol,
            "capture.user_id"
        ));
        // `can` reads the preferred engine, which is the site protocol here.
        assert!(registry.can("test", SourceMode::Website, "capture.user_id"));
        // An engine the mode does not offer declares nothing.
        assert!(!registry.can_on("test", SourceMode::Api, Engine::Page, "send"));
        assert!(registry
            .capabilities_on("test", SourceMode::Api, Engine::Page)
            .is_none());
    }

    #[test]
    fn registry_exposes_website_signin_and_site_protocol_data() {
        let mut registry = Registry::new();
        registry.register(Arc::new(TestAdapter::default()));
        let website = registry.website("test").unwrap();
        assert!(website.chat.address.starts_with("https://"));
        let signin = registry.signin("test");
        assert!(signin.website.is_some());
        assert!(signin.api.is_some());
        assert_eq!(
            registry.site_protocol("test").unwrap().id(),
            "test-protocol"
        );
        assert!(registry.website("unknown").is_none());
        assert!(registry.site_protocol("unknown").is_none());
    }

    #[test]
    fn max_length_is_read_per_engine() {
        let mut registry = Registry::new();
        registry.register(Arc::new(TestAdapter::default()));
        assert_eq!(
            registry.max_length_on("test", SourceMode::Website, Engine::Page),
            Some(500)
        );
        assert_eq!(
            registry.max_length_on("test", SourceMode::Api, Engine::Page),
            None
        );
    }
}
