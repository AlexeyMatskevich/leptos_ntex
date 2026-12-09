//! The public names of the crate root, read from the sources by [`walk`],
//! against the classes of the surface table of `support::surface`.
//!
//! `syn` reads the sources.

mod support;

use leptos_ntex_unofficial as adapter;

use lets_expect::*;
use proc_macro2::{TokenStream, TokenTree};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::ErrorKind,
    path::Path,
};
use support::surface::SURFACE;
use syn::{Attribute, Item, Meta, Token, UseTree, Visibility, punctuated::Punctuated};

/// What [`walk`] reads in the sources of a crate.
#[derive(Debug, Default, PartialEq)]
struct Walk {
    /// The public names of the crate root.
    names: BTreeSet<String>,
    /// What [`walk`] does not read or does not apply, one line each.
    outside: Vec<String>,
}

/// The attributes that [`walk`] interprets where it finds them, by the rule
/// of [`walk`].
const INTERPRETED: [&str; 4] = ["cfg", "cfg_attr", "path", "macro_export"];

/// Whether an item, or a file, is built for an application, by its
/// attributes, as [`walk`] reads them.
enum Built {
    Yes,
    /// Under `#[cfg(test)]` or `#[cfg(doctest)]`, written as the attribute.
    No(String),
    /// Under an attribute that [`walk`] lists in `outside`, written as the
    /// attribute.
    Under(String),
}

/// Reads the public names of the crate root from the sources that `read`
/// gives by their path in the package, or `None` for a missing file: the file
/// `src/lib.rs` and the file of each module that it or such a file declares
/// with `pub mod`, as `support::modules::file_of` finds it.
///
/// A public item is one declared `pub` without a restriction. In these files
/// the walk reads, at the top level, the fn, struct, enum, union, trait,
/// trait alias, type, const and static items and the names that a `pub use`
/// imports, also through groups; the names of `src/lib.rs` are the public
/// names of the crate root. It leaves out private items, items under
/// `#[cfg(test)]` or `#[cfg(doctest)]`, which an application does not build,
/// `impl` blocks, and with them the methods of types, the modules themselves,
/// and item macros without the token `pub`.
///
/// The walk interprets the attributes of [`INTERPRETED`] where an item or a
/// file holds them itself: `cfg` on a public item and as an inner attribute
/// of a file, `path` on a `pub mod`, and `macro_export` on a macro. It reads
/// one level of `cfg_attr`: a `cfg_attr` whose attributes after its
/// predicate hold none of [`INTERPRETED`] is read as not there.
///
/// It lists in `outside` what it does not read or does not apply: a public item
/// under another `cfg`; a public item or a macro with a `cfg_attr` that applies
/// an attribute of [`INTERPRETED`]; the inner `cfg` of a file, or an inner
/// `cfg_attr` of a file that applies an attribute of [`INTERPRETED`] (it reads
/// the items of that file as if the attribute were not there); a glob, `self`
/// or renamed `pub use`; a `pub mod` written inline or with `#[path]`; an
/// exported macro; an item macro with the token `pub`; an item
/// of another kind, public or not, which includes what `syn` does not parse
/// into a kind; and a public name of a module file that `src/lib.rs` does not
/// export, since the surface table names items at the crate root.
///
/// Panics when `read` gives no file for `src/lib.rs` or for a module that it
/// or a module file declares with `pub mod`, when `syn` cannot parse a file, when a public item
/// or a file has a `cfg` attribute without a list, or when `syn` cannot parse
/// the arguments of a `cfg_attr` attribute of a public item, a macro or a
/// file as a list of attributes.
fn walk(read: impl Fn(&str) -> Option<String>) -> Walk {
    let mut walk = Walk::default();
    let mut declared = Vec::new();
    let root = support::modules::ROOT;
    let text = read(root).unwrap_or_else(|| panic!("no file {root}"));
    walk.names = public_names(
        root,
        &items(root, &text, &mut walk.outside),
        &mut declared,
        &mut walk.outside,
    );
    // Each module as the file that declares it, its name there and its path
    // from the crate root.
    let mut modules: Vec<(String, String, String)> = declared
        .into_iter()
        .map(|name| (root.to_owned(), name.clone(), name))
        .collect();
    let mut next = 0;
    while let Some((declaring, name, module)) = modules.get(next).cloned() {
        next += 1;
        let (path, text) = support::modules::file_of(&declaring, &name, &read)
            .unwrap_or_else(|| panic!("no file for the module `{module}` of {declaring}"));
        let items = items(&path, &text, &mut walk.outside);
        let mut declared = Vec::new();
        for name in public_names(&path, &items, &mut declared, &mut walk.outside) {
            if !walk.names.contains(&name) {
                walk.outside.push(format!(
                    "{path}: `{name}` is public only through module `{module}`"
                ));
            }
        }
        modules.extend(
            declared
                .into_iter()
                .map(|name| (path.clone(), name.clone(), format!("{module}::{name}"))),
        );
    }
    walk
}

/// The items of the file `path`, whose text is `text`, after its inner
/// attributes, by the rule of [`walk`].
fn items(path: &str, text: &str, outside: &mut Vec<String>) -> Vec<Item> {
    let file =
        syn::parse_file(text).unwrap_or_else(|error| panic!("syn cannot parse {path}: {error}"));
    match built(&file.attrs) {
        Built::Yes => {}
        Built::No(attribute) | Built::Under(attribute) => {
            outside.push(format!("{path}: the file under #![{attribute}]"));
        }
    }
    file.items
}

/// The public names that the top level of the file `path` declares, by the
/// rule of [`walk`]. `modules` takes the names of the modules that the file
/// declares with `pub mod`.
fn public_names(
    path: &str,
    items: &[Item],
    modules: &mut Vec<String>,
    outside: &mut Vec<String>,
) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for item in items {
        let (attrs, vis, name) = match item {
            Item::Const(item) => (&item.attrs, &item.vis, item.ident.to_string()),
            Item::Enum(item) => (&item.attrs, &item.vis, item.ident.to_string()),
            Item::Fn(item) => (&item.attrs, &item.vis, item.sig.ident.to_string()),
            Item::Static(item) => (&item.attrs, &item.vis, item.ident.to_string()),
            Item::Struct(item) => (&item.attrs, &item.vis, item.ident.to_string()),
            Item::Trait(item) => (&item.attrs, &item.vis, item.ident.to_string()),
            Item::TraitAlias(item) => (&item.attrs, &item.vis, item.ident.to_string()),
            Item::Type(item) => (&item.attrs, &item.vis, item.ident.to_string()),
            Item::Union(item) => (&item.attrs, &item.vis, item.ident.to_string()),
            Item::Use(item) => (&item.attrs, &item.vis, "pub use".to_string()),
            Item::Mod(item) => (&item.attrs, &item.vis, item.ident.to_string()),
            Item::Impl(_) => continue,
            Item::Macro(item) => {
                let invoked = || {
                    let segments: Vec<String> = item
                        .mac
                        .path
                        .segments
                        .iter()
                        .map(|segment| segment.ident.to_string())
                        .collect();
                    format!("{}!", segments.join("::"))
                };
                if let Some(attribute) = applied_by_cfg_attr(&item.attrs) {
                    let name = item
                        .ident
                        .as_ref()
                        .map_or_else(invoked, ToString::to_string);
                    outside.push(format!("{path}: macro `{name}` under #[{attribute}]"));
                } else if has(&item.attrs, "macro_export") {
                    let name = item
                        .ident
                        .as_ref()
                        .map_or_else(String::new, ToString::to_string);
                    outside.push(format!("{path}: exported macro `{name}`"));
                } else if holds_pub(&item.mac.tokens) {
                    outside.push(format!(
                        "{path}: item macro `{}` with the token `pub`",
                        invoked()
                    ));
                }
                continue;
            }
            _ => {
                outside.push(format!(
                    "{path}: an item of a kind that the walk does not read"
                ));
                continue;
            }
        };
        if !matches!(vis, Visibility::Public(_)) {
            continue;
        }
        match built(attrs) {
            Built::Yes => {}
            Built::No(_) => continue,
            Built::Under(attribute) => {
                outside.push(format!("{path}: `{name}` under #[{attribute}]"));
                continue;
            }
        }
        match item {
            Item::Use(item) => imported(path, &item.tree, &mut names, outside),
            Item::Mod(item) if item.content.is_none() && !has(&item.attrs, "path") => {
                modules.push(name);
            }
            Item::Mod(_) => outside.push(format!(
                "{path}: public module `{name}` written inline or with #[path]"
            )),
            _ => {
                names.insert(name);
            }
        }
    }
    names
}

/// Adds to `names` the names that the tree of a `pub use` imports, by the
/// rule of [`walk`].
fn imported(path: &str, tree: &UseTree, names: &mut BTreeSet<String>, outside: &mut Vec<String>) {
    match tree {
        UseTree::Path(tree) => imported(path, &tree.tree, names, outside),
        UseTree::Name(tree) if tree.ident == "self" => {
            outside.push(format!("{path}: a public `self` import"));
        }
        UseTree::Name(tree) => {
            names.insert(tree.ident.to_string());
        }
        UseTree::Rename(tree) => outside.push(format!(
            "{path}: `{}` imported publicly as `{}`",
            tree.ident, tree.rename
        )),
        UseTree::Glob(_) => outside.push(format!("{path}: a public glob import")),
        UseTree::Group(group) => {
            for tree in &group.items {
                imported(path, tree, names, outside);
            }
        }
    }
}

/// Whether `attrs` hold the attribute `name`, which is one of
/// [`INTERPRETED`].
fn has(attrs: &[Attribute], name: &str) -> bool {
    assert!(
        INTERPRETED.contains(&name),
        "`{name}` is not an attribute that the walk interprets"
    );
    attrs.iter().any(|attr| attr.path().is_ident(name))
}

/// Whether the item or the file whose attributes are `attrs` is built, by
/// the rule of [`walk`].
fn built(attrs: &[Attribute]) -> Built {
    let mut built = applied_by_cfg_attr(attrs).map_or(Built::Yes, Built::Under);
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("cfg")) {
        let predicate = match &attr.meta {
            Meta::List(list) => list.tokens.to_string(),
            meta => panic!("a cfg attribute without a list: {meta:?}"),
        };
        if predicate == "test" || predicate == "doctest" {
            return Built::No(format!("cfg({predicate})"));
        }
        built = Built::Under(format!("cfg({predicate})"));
    }
    built
}

/// The last `cfg_attr` attribute of `attrs` that applies an attribute of
/// [`INTERPRETED`], written as the attribute.
fn applied_by_cfg_attr(attrs: &[Attribute]) -> Option<String> {
    attrs
        .iter()
        .filter(|attr| attr.path().is_ident("cfg_attr"))
        .filter(|attr| {
            attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                .unwrap_or_else(|error| panic!("syn cannot parse a cfg_attr attribute: {error}"))
                .iter()
                .skip(1)
                .any(|meta| INTERPRETED.iter().any(|name| meta.path().is_ident(name)))
        })
        .map(|attr| match &attr.meta {
            Meta::List(list) => format!("cfg_attr({})", list.tokens),
            meta => unreachable!("the arguments of the attribute were parsed: {meta:?}"),
        })
        .next_back()
}

fn holds_pub(tokens: &TokenStream) -> bool {
    tokens.clone().into_iter().any(|token| match token {
        TokenTree::Ident(ident) => ident == "pub",
        TokenTree::Group(group) => holds_pub(&group.stream()),
        TokenTree::Punct(_) | TokenTree::Literal(_) => false,
    })
}

/// The files of this package, read from the working tree.
fn this_package(path: &str) -> Option<String> {
    match std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => panic!("{path}: {error}"),
    }
}

/// The names of `names` that the surface table does not classify.
fn without_a_class(names: &BTreeSet<String>) -> Vec<String> {
    names
        .iter()
        .filter(|name| !SURFACE.iter().any(|(classified, _)| classified == name))
        .cloned()
        .collect()
}

/// The names of the surface table that are not in `names`.
fn without_an_item(names: &BTreeSet<String>) -> Vec<String> {
    SURFACE
        .iter()
        .filter(|(classified, _)| !names.contains(*classified))
        .map(|(classified, _)| classified.to_string())
        .collect()
}

/// The walk of a crate whose files are `files`, pairs of a path and a text.
fn walk_of(files: &[(&str, &str)]) -> Walk {
    let files: BTreeMap<String, String> = files
        .iter()
        .map(|(path, text)| (path.to_string(), text.to_string()))
        .collect();
    walk(|path| files.get(path).cloned())
}

fn found(names: &[&str], outside: &[&str]) -> Walk {
    Walk {
        names: names.iter().map(ToString::to_string).collect(),
        outside: outside.iter().map(ToString::to_string).collect(),
    }
}

lets_expect! {
    expect(walk(this_package).outside) as the_public_items_of_this_crate {
        to are_read_by_the_walk { equal(Vec::<String>::new()) }
    }

    expect(without_a_class(&walk(this_package).names)) as the_public_names_of_this_crate {
        to have_each_a_class_in_the_surface_table { equal(Vec::<String>::new()) }
    }

    expect(without_an_item(&walk(this_package).names)) as the_surface_table {
        to classifies_only_public_names_of_this_crate { equal(Vec::<String>::new()) }
    }

    expect(walk_of(&[("src/lib.rs", lib), (module_path, module), (inner_path, inner)])) as the_walk_of_a_crate {
        let lib = "pub mod m;\npub use m::{Alpha, beta};\n";
        let module_path = "src/m.rs";
        let module = "pub struct Alpha;\npub fn beta() {}\n";
        let inner_path = "src/m/inner.rs";
        let inner = "pub struct Gamma;\n";

        to reads_the_names_that_the_root_exports_from_a_public_module {
            equal(found(&["Alpha", "beta"], &[]))
        }

        when the_module_is_a_directory {
            let module_path = "src/m/mod.rs";
            to reads_its_file_in_the_directory { equal(found(&["Alpha", "beta"], &[])) }
        }
        when the_file_of_a_public_module_is_missing {
            let module_path = "src/n.rs";
            to panic
        }
        when the_root_declares_items_of_each_read_kind {
            let lib = "pub fn a() {}\npub struct B;\npub enum C {}\npub union D { e: u8 }\npub trait F {}\npub trait G = F;\npub type H = u8;\npub const I: u8 = 0;\npub static J: u8 = 0;\n";
            to reads_each_name { equal(found(&["B", "C", "D", "F", "G", "H", "I", "J", "a"], &[])) }
        }

        when a_module_item_is_not_public {
            let module = "pub struct Alpha;\npub fn beta() {}\npub(crate) fn gamma() {}\nfn delta() {}\n";
            to leaves_it_out { equal(found(&["Alpha", "beta"], &[])) }
        }
        when a_public_module_item_is_under_cfg {
            when the_predicate_is_test {
                let module = "pub struct Alpha;\npub fn beta() {}\n#[cfg(test)]\npub fn gamma() {}\n";
                to leaves_it_out { equal(found(&["Alpha", "beta"], &[])) }
            }
            when the_predicate_is_doctest {
                let module = "pub struct Alpha;\npub fn beta() {}\n#[cfg(doctest)]\npub struct Gamma;\n";
                to leaves_it_out { equal(found(&["Alpha", "beta"], &[])) }
            }
            when the_predicate_is_another {
                let module = "pub struct Alpha;\npub fn beta() {}\n#[cfg(unix)]\npub fn gamma() {}\n";
                to lists_it_outside_the_walk {
                    equal(found(&["Alpha", "beta"], &["src/m.rs: `gamma` under #[cfg(unix)]"]))
                }
            }
        }
        when a_public_module_item_has_a_cfg_attr {
            when it_applies_a_cfg {
                let module = "pub struct Alpha;\npub fn beta() {}\n#[cfg_attr(all(), cfg(unix))]\npub fn gamma() {}\n";
                to lists_it_outside_the_walk {
                    equal(found(&["Alpha", "beta"], &["src/m.rs: `gamma` under #[cfg_attr(all () , cfg (unix))]"]))
                }
            }
            when it_applies_no_attribute_that_the_walk_interprets {
                let lib = "pub mod m;\npub use m::{Alpha, beta, gamma};\n";
                let module = "pub struct Alpha;\npub fn beta() {}\n#[cfg_attr(all(), doc(cfg(unix)))]\npub fn gamma() {}\n";
                to reads_it { equal(found(&["Alpha", "beta", "gamma"], &[])) }
            }
            when it_applies_another_cfg_attr {
                when that_one_applies_a_cfg {
                    let module = "pub struct Alpha;\npub fn beta() {}\n#[cfg_attr(all(), cfg_attr(all(), cfg(unix)))]\npub fn gamma() {}\n";
                    to lists_it_outside_the_walk {
                        equal(found(&["Alpha", "beta"], &["src/m.rs: `gamma` under #[cfg_attr(all () , cfg_attr (all () , cfg (unix)))]"]))
                    }
                }
                when that_one_applies_no_cfg {
                    let module = "pub struct Alpha;\npub fn beta() {}\n#[cfg_attr(all(), cfg_attr(all(), doc(cfg(unix))))]\npub fn gamma() {}\n";
                    to lists_it_outside_the_walk {
                        equal(found(&["Alpha", "beta"], &["src/m.rs: `gamma` under #[cfg_attr(all () , cfg_attr (all () , doc (cfg (unix))))]"]))
                    }
                }
            }
        }
        when the_file_of_a_public_module_has_an_inner_attribute {
            when it_is_a_cfg_whose_predicate_is_test {
                let module = "#![cfg(test)]\npub struct Alpha;\npub fn beta() {}\n";
                to lists_the_file_outside_the_walk {
                    equal(found(&["Alpha", "beta"], &["src/m.rs: the file under #![cfg(test)]"]))
                }
            }
            when it_is_a_cfg_whose_predicate_is_another {
                let module = "#![cfg(unix)]\npub struct Alpha;\npub fn beta() {}\n";
                to lists_the_file_outside_the_walk {
                    equal(found(&["Alpha", "beta"], &["src/m.rs: the file under #![cfg(unix)]"]))
                }
            }
            when it_is_a_cfg_attr_that_applies_a_cfg {
                let module = "#![cfg_attr(all(), cfg(unix))]\npub struct Alpha;\npub fn beta() {}\n";
                to lists_the_file_outside_the_walk {
                    equal(found(&["Alpha", "beta"], &["src/m.rs: the file under #![cfg_attr(all () , cfg (unix))]"]))
                }
            }
            when it_is_a_cfg_attr_that_applies_no_attribute_that_the_walk_interprets {
                let module = "#![cfg_attr(all(), allow(dead_code))]\npub struct Alpha;\npub fn beta() {}\n";
                to reads_the_file { equal(found(&["Alpha", "beta"], &[])) }
            }
        }
        when a_public_module_item_is_not_exported_by_the_root {
            let module = "pub struct Alpha;\npub fn beta() {}\npub fn gamma() {}\n";
            to lists_it_outside_the_walk {
                equal(found(&["Alpha", "beta"], &["src/m.rs: `gamma` is public only through module `m`"]))
            }
        }

        when the_root_imports_with_a_glob {
            let lib = "pub mod m;\npub use m::*;\n";
            to lists_the_import_and_the_names_it_hides {
                equal(found(&[], &[
                    "src/lib.rs: a public glob import",
                    "src/m.rs: `Alpha` is public only through module `m`",
                    "src/m.rs: `beta` is public only through module `m`",
                ]))
            }
        }
        when the_root_imports_under_another_name {
            let lib = "pub mod m;\npub use m::{Alpha, beta as gamma};\n";
            to lists_the_import_and_the_name_it_hides {
                equal(found(&["Alpha"], &[
                    "src/lib.rs: `beta` imported publicly as `gamma`",
                    "src/m.rs: `beta` is public only through module `m`",
                ]))
            }
        }
        when the_root_imports_a_module_with_self {
            let lib = "pub mod m;\npub use m::{self, Alpha, beta};\n";
            to lists_the_import { equal(found(&["Alpha", "beta"], &["src/lib.rs: a public `self` import"])) }
        }
        when the_root_exports_from_a_private_module {
            let lib = "mod m;\npub use m::{Alpha, beta};\n";
            to reads_the_names_of_the_root { equal(found(&["Alpha", "beta"], &[])) }
        }

        when a_public_module_is_written_inline {
            let lib = "pub mod m;\npub use m::{Alpha, beta};\npub mod n {}\n";
            to lists_it_outside_the_walk {
                equal(found(&["Alpha", "beta"], &["src/lib.rs: public module `n` written inline or with #[path]"]))
            }
        }
        when a_public_module_is_declared_with_a_path {
            let lib = "#[path = \"m.rs\"]\npub mod m;\npub use m::{Alpha, beta};\n";
            to lists_it_outside_the_walk {
                equal(found(&["Alpha", "beta"], &["src/lib.rs: public module `m` written inline or with #[path]"]))
            }
        }
        when a_public_module_is_declared_with_a_path_that_cfg_attr_applies {
            let lib = "#[cfg_attr(all(), path = \"m.rs\")]\npub mod m;\npub use m::{Alpha, beta};\n";
            to lists_it_outside_the_walk {
                equal(found(&["Alpha", "beta"], &["src/lib.rs: `m` under #[cfg_attr(all () , path = \"m.rs\")]"]))
            }
        }
        when a_module_file_declares_a_public_module {
            let module = "pub struct Alpha;\npub fn beta() {}\npub mod inner;\n";

            when the_root_exports_its_names {
                let lib = "pub mod m;\npub use m::{Alpha, beta, inner::Gamma};\n";
                to reads_the_names_of_its_file { equal(found(&["Alpha", "Gamma", "beta"], &[])) }
            }
            when the_root_does_not_export_its_names {
                to lists_them_outside_the_walk {
                    equal(found(&["Alpha", "beta"], &["src/m/inner.rs: `Gamma` is public only through module `m::inner`"]))
                }
            }
            when the_module_file_is_in_a_directory {
                let module_path = "src/m/mod.rs";
                to lists_them_outside_the_walk {
                    equal(found(&["Alpha", "beta"], &["src/m/inner.rs: `Gamma` is public only through module `m::inner`"]))
                }
            }
            when its_file_is_missing {
                let inner_path = "src/inner.rs";
                to panic
            }
        }
        when a_module_file_declares_a_public_module_inline {
            let module = "pub struct Alpha;\npub fn beta() {}\npub mod inner {}\n";
            to lists_it_outside_the_walk {
                equal(found(&["Alpha", "beta"], &["src/m.rs: public module `inner` written inline or with #[path]"]))
            }
        }

        when a_module_declares_a_macro {
            when the_macro_is_exported {
                let module = "pub struct Alpha;\npub fn beta() {}\n#[macro_export]\nmacro_rules! gamma { () => {} }\n";
                to lists_it_outside_the_walk {
                    equal(found(&["Alpha", "beta"], &["src/m.rs: exported macro `gamma`"]))
                }
            }
            when the_export_is_applied_by_cfg_attr {
                let module = "pub struct Alpha;\npub fn beta() {}\n#[cfg_attr(all(), macro_export)]\nmacro_rules! gamma { () => {} }\n";
                to lists_it_outside_the_walk {
                    equal(found(&["Alpha", "beta"], &["src/m.rs: macro `gamma` under #[cfg_attr(all () , macro_export)]"]))
                }
            }
            when the_macro_is_local {
                let module = "pub struct Alpha;\npub fn beta() {}\nmacro_rules! gamma { () => {} }\n";
                to leaves_it_out { equal(found(&["Alpha", "beta"], &[])) }
            }
        }
        when a_module_invokes_an_item_macro {
            when its_tokens_hold_pub {
                let module = "pub struct Alpha;\npub fn beta() {}\nstd::thread_local! { pub static GAMMA: u8 = 0; }\n";
                to lists_it_outside_the_walk {
                    equal(found(&["Alpha", "beta"], &["src/m.rs: item macro `std::thread_local!` with the token `pub`"]))
                }
            }
            when its_tokens_hold_no_pub {
                let module = "pub struct Alpha;\npub fn beta() {}\nthread_local! { static GAMMA: u8 = 0; }\n";
                to leaves_it_out { equal(found(&["Alpha", "beta"], &[])) }
            }
        }
        when a_module_declares_an_item_of_another_kind {
            let module = "pub struct Alpha;\npub fn beta() {}\npub extern crate core;\n";
            to lists_it_outside_the_walk {
                equal(found(&["Alpha", "beta"], &["src/m.rs: an item of a kind that the walk does not read"]))
            }
        }
    }
}
