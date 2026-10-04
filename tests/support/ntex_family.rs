/// Whether `name` is an ntex crate: `ntex` itself or a name that starts with
/// `ntex-`.
pub fn in_family(name: &str) -> bool {
    name == "ntex" || name.starts_with("ntex-")
}
