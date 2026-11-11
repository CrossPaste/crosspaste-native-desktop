//! Base64 and content-hash codecs matching the Kotlin `CodecsUtils`.

pub mod murmur3;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

/// Seed of the CrossPaste content hash (`CROSS_PASTE_SEED`).
pub const CROSSPASTE_SEED: u32 = 13_043_025;

pub fn base64_encode(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

pub fn base64_decode(text: &str) -> Result<Vec<u8>, base64::DecodeError> {
    STANDARD.decode(text)
}

/// Content hash: MurmurHash3 x64 128 with the CrossPaste seed, rendered as 32 lowercase
/// hex chars (each half little-endian). Empty input hashes to the empty string.
pub fn hash(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let (h1, h2) = murmur3::hash128_x64(bytes, CROSSPASTE_SEED);
    let mut out = String::with_capacity(32);
    for byte in h1.to_le_bytes().iter().chain(h2.to_le_bytes().iter()) {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub fn hash_str(text: &str) -> String {
    hash(text.as_bytes())
}

/// Hash of the UTF-8 concatenation of `parts` (`CodecsUtils.hashByArray`).
pub fn hash_strings<S: AsRef<str>>(parts: &[S]) -> String {
    match parts {
        [] => String::new(),
        [single] => hash_str(single.as_ref()),
        _ => hash(
            parts
                .iter()
                .map(|p| p.as_ref())
                .collect::<String>()
                .as_bytes(),
        ),
    }
}

/// Serde adapter for `ByteArray` fields encoded with `Base64ByteArraySerializer`.
pub mod base64_bytes {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&super::base64_encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        super::base64_decode(&text).map_err(D::Error::custom)
    }
}

/// Serde adapter for nullable `ByteArray?` fields encoded with `Base64ByteArraySerializer`.
pub mod base64_bytes_opt {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(
        bytes: &Option<Vec<u8>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match bytes {
            Some(bytes) => serializer.serialize_str(&super::base64_encode(bytes)),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        Option::<String>::deserialize(deserializer)?
            .map(|text| super::base64_decode(&text).map_err(D::Error::custom))
            .transpose()
    }
}
