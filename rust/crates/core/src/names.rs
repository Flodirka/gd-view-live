//! Names the core puts on a wire or in a log (`docs/CONTRACT.md`, Names).
//!
//! A closed set of names is a unit enum declared with [`string_enum!`]: one
//! table gives each variant its name, and `as_str`, serde and logs read that
//! table. A name is snake case: lowercase ASCII words joined by `_`.

/// Declares a unit enum whose names come from one table. Generates `ALL`,
/// `as_str`, `Serialize` and `Deserialize`.
macro_rules! string_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $( $(#[$variant_meta:meta])* $variant:ident = $text:literal, )*
        }
    ) => {
        $(#[$meta])*
        $vis enum $name {
            $( $(#[$variant_meta])* $variant, )*
        }

        impl $name {
            /// Every variant, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)*];

            /// The variant's name for wire payloads and logs.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)*
                }
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                Self::ALL
                    .iter()
                    .copied()
                    .find(|variant| variant.as_str() == text)
                    .ok_or_else(|| serde::de::Error::unknown_variant(&text, &[$($text,)*]))
            }
        }
    };
}

/// True when `name` follows the naming rule: lowercase ASCII words joined by
/// `_`, starting with a letter.
#[cfg(test)]
pub(crate) fn is_snake_case(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && !name.ends_with('_')
        && !name.contains("__")
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::is_snake_case;

    #[test]
    fn snake_case_check() {
        assert!(is_snake_case("engine_not_declared"));
        assert!(is_snake_case("source_list"));
        assert!(!is_snake_case("engine.not_declared"));
        assert!(!is_snake_case("relayStatus"));
        assert!(!is_snake_case("_x"));
        assert!(!is_snake_case("x_"));
    }
}
