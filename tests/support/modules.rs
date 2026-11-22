//! Where the file of a module that a source declares with `mod name;` lies.

/// The root file of the library of this package.
pub const ROOT: &str = "src/lib.rs";

/// The path and the text of the file of the module `name` that the file
/// `declaring` declares with `mod name;` and without a `path` attribute, with
/// `read` giving the text of a path of the package: `<name>.rs`, or else
/// `<name>/mod.rs`, in the directory of `declaring` when it is [`ROOT`] or a
/// `mod.rs`, and in the directory of its name otherwise. `None` when `read`
/// gives neither.
pub fn file_of(
    declaring: &str,
    name: &str,
    read: impl Fn(&str) -> Option<String>,
) -> Option<(String, String)> {
    let (directory, base) = declaring
        .rsplit_once('/')
        .expect("a source lies in a directory");
    let modules = if declaring == ROOT || base == "mod.rs" {
        directory.to_owned()
    } else {
        format!(
            "{directory}/{}",
            base.strip_suffix(".rs").expect("a source is .rs")
        )
    };
    [
        format!("{modules}/{name}.rs"),
        format!("{modules}/{name}/mod.rs"),
    ]
    .into_iter()
    .find_map(|path| read(&path).map(|text| (path, text)))
}
