//! Adapter registry (`docs/PLATFORMS.md`, Registry).
//!
//! Lookup and the capability check live here. No adapter or platform is known
//! to the hub: it asks the registry for a type, an id, an engine or a
//! capability.

use crate::adapter::{
    AccountRole, Adapter, ApiClientField, Capabilities, Capability, Engine, InputKind,
    SendCapabilities, SigninData, SiteProtocolModule, SourceMode, Support, WebsiteData,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// An adapter's Setup declaration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdapterInfo {
    pub id: String,
    pub support: Support,
    pub input_kind: InputKind,
    pub modes: Vec<AdapterModeInfo>,
    pub api_client_fields: Vec<ApiClientField>,
    pub redirect_address: Option<String>,
    pub setup_choices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdapterModeInfo {
    pub mode: SourceMode,
    pub channel_from_signin: bool,
    pub engines: Vec<AdapterEngineInfo>,
    pub signin_roles: Vec<AccountRole>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdapterEngineInfo {
    pub engine: Engine,
    pub capabilities: Capabilities,
}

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

    pub(crate) fn catalog(&self) -> Vec<AdapterInfo> {
        self.adapters
            .iter()
            .map(|adapter| {
                let signin = adapter.signin();
                let modes = adapter
                    .modes()
                    .iter()
                    .map(|&mode| AdapterModeInfo {
                        mode,
                        channel_from_signin: adapter.channel_from_signin(mode),
                        engines: adapter
                            .engines(mode)
                            .iter()
                            .map(|&engine| AdapterEngineInfo {
                                engine,
                                capabilities: adapter.engine_capabilities(mode, engine),
                            })
                            .collect(),
                        signin_roles: match mode {
                            SourceMode::Api => signin.api_roles(),
                            SourceMode::Website if signin.website.is_some() => {
                                vec![AccountRole::Main]
                            }
                            SourceMode::Website => vec![],
                        },
                    })
                    .collect();
                AdapterInfo {
                    id: adapter.id().into(),
                    support: adapter.support(),
                    input_kind: adapter.input_kind(),
                    modes,
                    api_client_fields: signin
                        .api
                        .map_or_else(Vec::new, |_| adapter.api_client_fields().to_vec()),
                    redirect_address: signin
                        .api
                        .map(|api| api.loopback.redirect_address(api.loopback.port)),
                    setup_choices: adapter
                        .setup_choices()
                        .iter()
                        .map(|key| (*key).into())
                        .collect(),
                }
            })
            .collect()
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

    /// The send data (length limit, split) for one engine of a mode.
    pub fn send_on(&self, id: &str, mode: SourceMode, engine: Engine) -> Option<SendCapabilities> {
        self.capabilities_on(id, mode, engine)
            .and_then(|capabilities| capabilities.send)
    }

    /// `true` when the adapter declares `capability` for the given `mode`, on
    /// its preferred engine. `can_on` asks one engine.
    pub fn can(&self, id: &str, mode: SourceMode, capability: Capability) -> bool {
        let Some(adapter) = self.get(id) else {
            return false;
        };
        match adapter.engines(mode).first() {
            Some(engine) => self.can_on(id, mode, *engine, capability),
            None => false,
        }
    }

    /// `true` when the adapter declares `capability` for one engine of the
    /// mode. An engine the mode does not offer declares nothing.
    pub fn can_on(
        &self,
        id: &str,
        mode: SourceMode,
        engine: Engine,
        capability: Capability,
    ) -> bool {
        let Some(adapter) = self.get(id) else {
            return false;
        };
        if !adapter.engines(mode).contains(&engine) {
            return false;
        }
        declared_for_mode(&adapter.engine_capabilities(mode, engine), capability)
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

/// `true` when `capabilities` declare `capability`. `Modes` is declared by
/// every engine a mode offers.
pub fn declared_for_mode(capabilities: &Capabilities, capability: Capability) -> bool {
    match capability {
        Capability::Modes => true,
        Capability::Send => capabilities.send.is_some(),
        Capability::SendMaxLength => capabilities.max_length().is_some(),
        Capability::CaptureChat => capabilities.capture.chat,
        Capability::CaptureEvents => !capabilities.capture.events.is_empty(),
        Capability::CaptureUserId => !capabilities.capture.user_id.is_empty(),
        Capability::SigninWebsite => capabilities.signin.website,
        Capability::SigninApi => capabilities.signin.api,
        Capability::Stream => capabilities.stream.is_some(),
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
                            split: None,
                        }),
                        signin: SigninCapabilities {
                            website: true,
                            api: false,
                        },
                        stream: None,
                    },
                );
                m.insert(
                    SourceMode::Api,
                    Capabilities {
                        capture: Default::default(),
                        send: Some(SendCapabilities {
                            max_length: Some(500),
                            split: None,
                        }),
                        signin: SigninCapabilities {
                            website: false,
                            api: true,
                        },
                        stream: None,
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
                            split: None,
                        }),
                        signin: SigninCapabilities {
                            website: true,
                            api: false,
                        },
                        stream: None,
                    },
                );
                m.insert(
                    SourceMode::Api,
                    Capabilities {
                        capture: Default::default(),
                        send: Some(SendCapabilities {
                            max_length: Some(200),
                            split: None,
                        }),
                        signin: SigninCapabilities {
                            website: false,
                            api: true,
                        },
                        stream: None,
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
        assert!(registry.can("twitch", SourceMode::Api, Capability::Send));
        assert!(registry.can("twitch", SourceMode::Website, Capability::Send));
        assert!(registry.can("youtube", SourceMode::Api, Capability::Send));
        assert!(registry.can("youtube", SourceMode::Website, Capability::Send));
        assert!(!registry.can("unknown", SourceMode::Api, Capability::Send));
    }

    #[test]
    fn registry_can_checks_modes_per_mode() {
        let registry = make_test_registry();
        assert!(registry.can("twitch", SourceMode::Api, Capability::Modes));
        assert!(registry.can("twitch", SourceMode::Website, Capability::Modes));
        assert!(!registry.can("unknown", SourceMode::Api, Capability::Modes));
    }

    #[test]
    fn registry_can_checks_signin_per_mode() {
        let registry = make_test_registry();
        assert!(registry.can("twitch", SourceMode::Website, Capability::SigninWebsite));
        assert!(!registry.can("twitch", SourceMode::Website, Capability::SigninApi));
        assert!(!registry.can("twitch", SourceMode::Api, Capability::SigninWebsite));
        assert!(registry.can("twitch", SourceMode::Api, Capability::SigninApi));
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

    /// Each capability reads its own field: a declaration with one field set
    /// declares that capability, `modes`, and `send` when the field is the
    /// send length; nothing else.
    #[test]
    fn each_capability_reads_its_field() {
        use crate::adapter::SendCapabilities;
        let only = |capability: Capability| {
            let mut declared = Capabilities::default();
            match capability {
                Capability::Modes => {}
                Capability::Send => declared.send = Some(SendCapabilities::default()),
                Capability::SendMaxLength => {
                    declared.send = Some(SendCapabilities {
                        max_length: Some(500),
                        split: None,
                    })
                }
                Capability::CaptureChat => declared.capture.chat = true,
                Capability::CaptureEvents => declared.capture.events = vec!["follower".into()],
                Capability::CaptureUserId => declared.capture.user_id = vec![SourceMode::Api],
                Capability::SigninWebsite => declared.signin.website = true,
                Capability::SigninApi => declared.signin.api = true,
                Capability::Stream => declared.stream = Some(crate::StreamCapabilities::default()),
            }
            declared
        };
        for &set in Capability::ALL {
            for &asked in Capability::ALL {
                let expected = asked == set
                    || asked == Capability::Modes
                    || (set == Capability::SendMaxLength && asked == Capability::Send);
                assert_eq!(
                    declared_for_mode(&only(set), asked),
                    expected,
                    "{} set, {} asked",
                    set.as_str(),
                    asked.as_str()
                );
            }
        }
    }

    /// A capability name is snake-case field names joined by `.`.
    #[test]
    fn capability_names_are_snake_case_paths() {
        for &capability in Capability::ALL {
            for part in capability.as_str().split('.') {
                assert!(crate::names::is_snake_case(part), "{}", capability.as_str());
            }
        }
    }

    #[test]
    fn capability_check_takes_the_engine() {
        let mut registry = Registry::new();
        registry.register(Arc::new(TestAdapter::default()));
        // The page engine carries no website user id; the site protocol does.
        assert!(!registry.can_on(
            "test",
            SourceMode::Website,
            Engine::Page,
            Capability::CaptureUserId
        ));
        assert!(registry.can_on(
            "test",
            SourceMode::Website,
            Engine::SiteProtocol,
            Capability::CaptureUserId
        ));
        // `can` reads the preferred engine, which is the site protocol here.
        assert!(registry.can("test", SourceMode::Website, Capability::CaptureUserId));
        // An engine the mode does not offer declares nothing.
        assert!(!registry.can_on("test", SourceMode::Api, Engine::Page, Capability::Send));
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
            registry
                .send_on("test", SourceMode::Website, Engine::Page)
                .and_then(|send| send.max_length),
            Some(500)
        );
        assert_eq!(
            registry
                .send_on("test", SourceMode::Api, Engine::Page)
                .and_then(|send| send.max_length),
            None
        );
    }
}
