//! Values that nobody may see by accident.

use serde::{Deserialize, Deserializer, Serializer, de::Error};
use std::fmt;

/// A password, a key, or a text that contains one. It prints as stars, so that no log, error or
/// crash message can show it, and it cannot be serialized, so that no answer has it by mistake.
///
/// Use it for every such field, and keep `derive(Debug)` on the type around it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret<T = String>(T);

impl<T> Secret<T> {
    pub fn new(value: T) -> Self {
        Secret(value)
    }

    /// The only way to the value. Never print what this returns.
    pub fn expose(&self) -> &T {
        &self.0
    }
}

impl<T> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("***")
    }
}

impl From<String> for Secret {
    fn from(text: String) -> Self {
        Secret(text)
    }
}

impl From<&str> for Secret {
    fn from(text: &str) -> Self {
        Secret(text.to_owned())
    }
}

/// For a field that the user must get back, as in `#[serde(serialize_with = "reveal")]`.
pub fn reveal<S: Serializer>(secret: &Secret, to: S) -> Result<S::Ok, S::Error> {
    to.serialize_str(secret.expose())
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        // The usual message repeats a value of the wrong type.
        String::deserialize(from).map(Secret).map_err(|_| D::Error::custom("expected a text"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_prints_as_stars() {
        assert_eq!(format!("{:?}", Secret::from("hunter2")), "***");
        assert_eq!(format!("{:#?}", Some(Secret::new([7u8; 32]))), "Some(\n    ***,\n)");
    }

    #[test]
    fn a_change_is_noticed() {
        assert_eq!(Secret::from("a"), Secret::from("a"));
        assert_ne!(Secret::from("a"), Secret::from("b"));
    }

    #[test]
    fn a_value_of_the_wrong_type_is_not_repeated() {
        assert_eq!(serde_json::from_str::<Secret>("\"a\"").unwrap().expose(), "a");
        let message = serde_json::from_str::<Secret>("4711").unwrap_err().to_string();
        assert!(message.starts_with("expected a text"), "{message}");
    }
}
