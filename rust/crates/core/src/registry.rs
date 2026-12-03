//! Adapter registry (`docs/PLATFORMS.md`, Registry).
//!
//! Lookup and the capability check live here. No adapter or platform is known
//! to the hub: it asks the registry for a type, an id or a capability.

use crate::adapter::{Adapter, Capabilities, SourceMode};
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

    /// `true` when the adapter declares the capability at `path` for the given
    /// `mode`, for example `send` or `capture.userId`. An unknown path is not declared.
    pub fn can(&self, id: &str, mode: SourceMode, path: &str) -> bool {
        let Some(adapter) = self.get(id) else {
            return false;
        };
        if path == "modes" {
            return adapter.modes().contains(&mode);
        }
        declared_for_mode(&adapter.capabilities(mode), path)
    }
}

/// Read one dotted path of the declared capabilities for a specific mode.
pub fn declared_for_mode(capabilities: &Capabilities, path: &str) -> bool {
    match path {
        "send" => capabilities.send.is_some(),
        "send.maxLength" => capabilities.max_length().is_some(),
        "capture.chat" => capabilities.capture.chat,
        "capture.events" => !capabilities.capture.events.is_empty(),
        "capture.userId" => !capabilities.capture.user_id.is_empty(),
        "signin.website" => capabilities.signin.website,
        "signin.api" => capabilities.signin.api,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{
        Adapter, Capabilities, InputKind, SendCapabilities, SigninCapabilities, Source,
        SourceInput, SourceMode, SourceSink, Support,
    };
    use crate::error::CoreError;
    use std::collections::HashMap;

    struct TestAdapter {
        id: String,
        types: Vec<&'static str>,
        modes: Vec<SourceMode>,
        capabilities_map: HashMap<SourceMode, Capabilities>,
    }

    impl Adapter for TestAdapter {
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
            _input: SourceInput,
            _sink: SourceSink,
        ) -> Result<Box<dyn Source>, CoreError> {
            unimplemented!("not needed for registry tests")
        }
    }

    fn make_test_registry() -> Arc<Registry> {
        let mut registry = Registry::new();
        let twitch = Arc::new(TestAdapter {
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
        let youtube = Arc::new(TestAdapter {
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
        Arc::new(registry)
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

        let adapter = registry.for_type("unknown");
        assert!(adapter.is_none());
    }

    #[test]
    fn registry_can_checks_send_capability_per_mode() {
        let registry = make_test_registry();
        // Twitch has send in both modes
        assert!(registry.can("twitch", SourceMode::Api, "send"));
        assert!(registry.can("twitch", SourceMode::Website, "send"));
        // YouTube has send in both modes
        assert!(registry.can("youtube", SourceMode::Api, "send"));
        assert!(registry.can("youtube", SourceMode::Website, "send"));
        // Unknown adapter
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
        // Twitch has website signin in Website mode, api signin in Api mode
        assert!(registry.can("twitch", SourceMode::Website, "signin.website"));
        assert!(!registry.can("twitch", SourceMode::Website, "signin.api"));
        assert!(!registry.can("twitch", SourceMode::Api, "signin.website"));
        assert!(registry.can("twitch", SourceMode::Api, "signin.api"));
    }
}
