//! Addresses as `0x...` text in answers, the way every tool prints them.

pub fn serialize<S: serde::Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&format!("{value:#x}"))
}

pub fn serialize_option<S: serde::Serializer>(
    value: &Option<u64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match value {
        Some(value) => serializer.serialize_str(&format!("{value:#x}")),
        None => serializer.serialize_none(),
    }
}

/// `0x1f40`, `1f40` or `8000` (decimal when it has no hex letters and no 0x).
pub fn parse(text: &str) -> Result<u64, String> {
    let text = text.trim();
    let parsed = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16),
        None if text
            .chars()
            .any(|c| c.is_ascii_hexdigit() && !c.is_ascii_digit()) =>
        {
            u64::from_str_radix(text, 16)
        }
        None => text.parse(),
    };
    parsed.map_err(|_| format!("not an address: {text}"))
}
