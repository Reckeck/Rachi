//! Which topics a subscription means.

/// What ends a pattern: `pkg.*` is every topic that begins with `pkg.`.
const ANY_BELOW: &str = "*";

/// Whether `wanted`, a topic or a pattern ending in `.*`, means `topic`.
///
/// A `*` anywhere else is a letter like any other, and a lone `*` means
/// nothing: a subscriber names the service it wants to hear.
pub fn matches(wanted: &str, topic: &str) -> bool {
    match wanted.strip_suffix(ANY_BELOW) {
        Some(prefix) if prefix.len() > 1 && prefix.ends_with('.') => {
            topic.len() > prefix.len() && topic.starts_with(prefix)
        }
        _ => wanted == topic,
    }
}
