//! The window's places and the screens that fill them.
//!
//! A screen registers into one place. The shell asks the screen of the current
//! place what to show; it holds no screen logic itself.

use crate::locale::Locale;
use crate::{IconName, Place, PlaceView};

/// Every place, in dock order. Settings opens from its button, not from a tab.
pub const PLACES: [Place; 5] = [
    Place::Stream,
    Place::Setup,
    Place::Overlays,
    Place::Automation,
    Place::Settings,
];

/// The stored name of a place (`app_window.place`).
pub fn place_name(place: Place) -> &'static str {
    match place {
        Place::Stream => "stream",
        Place::Setup => "setup",
        Place::Overlays => "overlays",
        Place::Automation => "automation",
        Place::Settings => "settings",
    }
}

pub fn place_from_name(name: &str) -> Option<Place> {
    PLACES.into_iter().find(|place| place_name(*place) == name)
}

/// What a screen shows when it has nothing to show: an icon and two locale keys.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmptyState {
    pub icon: IconName,
    pub title_key: &'static str,
    pub text_key: &'static str,
}

pub trait Screen {
    fn empty_state(&self) -> EmptyState;
}

#[derive(Debug, PartialEq)]
pub enum ShellError {
    /// Another screen already fills the place.
    PlaceTaken(Place),
}

#[derive(Default)]
pub struct Shell {
    screens: Vec<(Place, Box<dyn Screen>)>,
}

impl Shell {
    pub fn register(&mut self, place: Place, screen: Box<dyn Screen>) -> Result<(), ShellError> {
        if self.screens.iter().any(|(taken, _)| *taken == place) {
            return Err(ShellError::PlaceTaken(place));
        }
        self.screens.push((place, screen));
        Ok(())
    }

    /// The view of a place, or `None` when no screen fills it.
    pub fn view(&self, place: Place, locale: &Locale) -> Option<PlaceView> {
        let (_, screen) = self.screens.iter().find(|(taken, _)| *taken == place)?;
        let empty = screen.empty_state();
        Some(PlaceView {
            icon: empty.icon,
            title: locale.t(empty.title_key).into(),
            text: locale.t(empty.text_key).into(),
        })
    }
}

/// Fills a place until its screen moves to the new window. It shows only its
/// empty state.
pub struct TestScreen {
    icon: IconName,
}

impl TestScreen {
    pub fn new(icon: IconName) -> Self {
        Self { icon }
    }

    /// The icon of a place's tab or button.
    pub fn for_place(place: Place) -> Self {
        Self::new(match place {
            Place::Stream => IconName::Radio,
            Place::Setup => IconName::Plug,
            Place::Overlays => IconName::Monitor,
            Place::Automation => IconName::Bot,
            Place::Settings => IconName::Settings,
        })
    }
}

impl Screen for TestScreen {
    fn empty_state(&self) -> EmptyState {
        EmptyState {
            icon: self.icon,
            title_key: "shell.screen_pending",
            text_key: "shell.screen_pending_text",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_test_screen_fills_every_place_once() {
        let locale = Locale::new("en");
        let mut shell = Shell::default();
        for place in PLACES {
            assert!(shell.view(place, &locale).is_none());
            shell
                .register(place, Box::new(TestScreen::for_place(place)))
                .expect("free place");
            let view = shell.view(place, &locale).expect("filled place");
            assert_eq!(view.title, locale.t("shell.screen_pending"));
            assert_ne!(view.title, "shell.screen_pending", "key missing in en.json");
            assert_ne!(
                view.text, "shell.screen_pending_text",
                "key missing in en.json"
            );
        }
        assert_eq!(
            shell.register(Place::Setup, Box::new(TestScreen::new(IconName::Plug))),
            Err(ShellError::PlaceTaken(Place::Setup))
        );
    }

    #[test]
    fn place_names_round_trip() {
        for place in PLACES {
            assert_eq!(place_from_name(place_name(place)), Some(place));
        }
        assert_eq!(place_from_name("chat"), None);
    }
}
