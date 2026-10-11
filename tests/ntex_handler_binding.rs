//! Which functions of `ntex::web` take a handler or a service that answers
//! requests, in the release of `ntex` that Cargo resolves for this package.
//!
//! [`functions_taking`] reads the sources of that release in its src/web
//! directory, which Cargo names (`cargo metadata`), with `syn`. Its area is
//! the functions declared in the files of that directory: at the top level,
//! in inline modules, in impl blocks and in traits. The walk does not expand
//! macros, so the functions that a macro declares there are outside the
//! area; [`item_macros`] names the macros written there as items, and its
//! leaf fails when those names change, since the rule then has to be checked
//! against what a new macro declares.

use lets_expect::*;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
};
use syn::{
    FnArg, GenericArgument, Generics, ImplItem, Item, PathArguments, TraitItem, Type,
    TypeParamBound, WherePredicate,
};

/// The part of the output of `cargo metadata --format-version 1` read here.
#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    manifest_path: PathBuf,
}

/// What a function takes, read from the bounds on its type parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Takes {
    /// A parameter bound by `Handler`.
    Handler,
    /// A parameter bound by `IntoServiceFactory<S, WebRequest<..>, ..>`,
    /// where `S` is bound by `ServiceFactory<.., Response = WebResponse>`.
    AnsweringService,
    /// As [`Takes::AnsweringService`], with `Response = WebRequest<..>`.
    PassingService,
}

/// The src/web directory of the `ntex` package that Cargo resolves.
fn ntex_web() -> PathBuf {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--locked", "--format-version", "1"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo metadata runs");
    assert!(
        output.status.success(),
        "cargo metadata: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Metadata =
        serde_json::from_slice(&output.stdout).expect("cargo metadata prints format 1");
    let mut ntex = metadata
        .packages
        .iter()
        .filter(|package| package.name == "ntex");
    let package = ntex.next().expect("Cargo resolves ntex");
    assert!(
        ntex.next().is_none(),
        "the rule assumes one resolved ntex package; revisit it"
    );
    package
        .manifest_path
        .parent()
        .expect("a manifest lies in a directory")
        .join("src/web")
}

/// The files of `dir` and of its subdirectories whose extension is `rs`,
/// each parsed by `syn`, with its path relative to `base`.
fn sources(dir: &Path, base: &Path, files: &mut Vec<(String, syn::File)>) {
    for entry in std::fs::read_dir(dir).expect("read a directory of ntex") {
        let path = entry.expect("read a directory entry of ntex").path();
        if path.is_dir() {
            sources(&path, base, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let text = std::fs::read_to_string(&path).expect("read a source file of ntex");
            let file = syn::parse_file(&text)
                .unwrap_or_else(|error| panic!("syn parses {}: {error}", path.display()));
            let name = path.strip_prefix(base).expect("under the base");
            files.push((name.to_string_lossy().replace('\\', "/"), file));
        }
    }
}

/// The parsed files of src/web of the resolved `ntex`, by relative path.
fn web_sources() -> Vec<(String, syn::File)> {
    let web = ntex_web();
    let mut files = Vec::new();
    sources(&web, &web, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

/// The name of the last segment of `path`.
fn last(path: &syn::Path) -> String {
    path.segments
        .last()
        .map(|segment| segment.ident.to_string())
        .unwrap_or_default()
}

/// The type arguments of the last segment of `path`.
fn type_arguments(path: &syn::Path) -> Vec<&Type> {
    match path.segments.last().map(|segment| &segment.arguments) {
        Some(PathArguments::AngleBracketed(arguments)) => arguments
            .args
            .iter()
            .filter_map(|argument| match argument {
                GenericArgument::Type(ty) => Some(ty),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The name of the last segment of the path of `ty`; empty for a type that
/// is not a path.
fn type_name(ty: &Type) -> String {
    match ty {
        Type::Path(path) => last(&path.path),
        _ => String::new(),
    }
}

/// The trait bounds on each bounded type of `generics`, keyed by the type as
/// written, plus the bounds of each argument of `inputs` written as
/// `impl Trait`.
fn bounds<'a>(
    generics: impl IntoIterator<Item = &'a Generics>,
    inputs: impl IntoIterator<Item = &'a FnArg>,
) -> BTreeMap<String, Vec<&'a syn::Path>> {
    let mut bounds: BTreeMap<String, Vec<&syn::Path>> = BTreeMap::new();
    let traits = |list: &'a syn::punctuated::Punctuated<TypeParamBound, syn::Token![+]>| {
        list.iter().filter_map(|bound| match bound {
            TypeParamBound::Trait(bound) => Some(&bound.path),
            _ => None,
        })
    };
    for generics in generics {
        for param in generics.type_params() {
            bounds
                .entry(param.ident.to_string())
                .or_default()
                .extend(traits(&param.bounds));
        }
        for predicate in generics.where_clause.iter().flat_map(|w| &w.predicates) {
            if let WherePredicate::Type(predicate) = predicate {
                let ty = &predicate.bounded_ty;
                bounds
                    .entry(quote_type(ty))
                    .or_default()
                    .extend(traits(&predicate.bounds));
            }
        }
    }
    for (index, input) in inputs.into_iter().enumerate() {
        if let FnArg::Typed(input) = input
            && let Type::ImplTrait(ty) = &*input.ty
        {
            bounds
                .entry(format!("impl argument {index}"))
                .or_default()
                .extend(traits(&ty.bounds));
        }
    }
    bounds
}

/// `ty` as a key of [`bounds`]: the name of a single-segment path, which is
/// how a type parameter is written; empty otherwise.
fn quote_type(ty: &Type) -> String {
    match ty {
        Type::Path(path) if path.qself.is_none() && path.path.segments.len() == 1 => {
            last(&path.path)
        }
        _ => String::new(),
    }
}

/// What a function with `bounds` takes.
fn takes(bounds: &BTreeMap<String, Vec<&syn::Path>>) -> Vec<Takes> {
    let mut found = Vec::new();
    for path in bounds.values().flatten() {
        match last(path).as_str() {
            "Handler" => found.push(Takes::Handler),
            "IntoServiceFactory" => {
                let arguments = type_arguments(path);
                if arguments.get(1).map(|ty| type_name(ty)).as_deref() != Some("WebRequest") {
                    continue;
                }
                let service = arguments
                    .first()
                    .map(|ty| quote_type(ty))
                    .unwrap_or_default();
                let response = bounds
                    .get(&service)
                    .into_iter()
                    .flatten()
                    .filter(|bound| last(bound) == "ServiceFactory")
                    .find_map(|bound| match bound.segments.last().map(|s| &s.arguments) {
                        Some(PathArguments::AngleBracketed(arguments)) => {
                            arguments.args.iter().find_map(|argument| match argument {
                                GenericArgument::AssocType(assoc) if assoc.ident == "Response" => {
                                    Some(type_name(&assoc.ty))
                                }
                                _ => None,
                            })
                        }
                        _ => None,
                    });
                found.push(match response.as_deref() {
                    Some("WebResponse") => Takes::AnsweringService,
                    Some("WebRequest") => Takes::PassingService,
                    other => panic!(
                        "the rule assumes that a service of a WebRequest answers with \
                         WebResponse or WebRequest, not {other:?}; revisit it"
                    ),
                });
            }
            _ => {}
        }
    }
    found
}

/// The visibility of an item as written.
fn visibility(vis: &syn::Visibility) -> &'static str {
    match vis {
        syn::Visibility::Public(_) => "pub",
        syn::Visibility::Restricted(_) => "pub(..)",
        syn::Visibility::Inherited => "private",
    }
}

/// Each function of `items` in `file` that takes `kind`, as
/// `<file> <owner>::<name> (<visibility>)`.
fn walk(file: &str, items: &[Item], kind: Takes, found: &mut Vec<String>) {
    for item in items {
        match item {
            Item::Fn(function) => {
                let bounds = bounds([&function.sig.generics], &function.sig.inputs);
                if takes(&bounds).contains(&kind) {
                    found.push(format!(
                        "{file} {} ({})",
                        function.sig.ident,
                        visibility(&function.vis)
                    ));
                }
            }
            Item::Impl(block) => {
                let owner = match &block.trait_ {
                    Some((_, path, _)) => {
                        format!("<{} as {}>", type_name(&block.self_ty), last(path))
                    }
                    None => type_name(&block.self_ty),
                };
                for item in &block.items {
                    if let ImplItem::Fn(function) = item {
                        let bounds = bounds(
                            [&block.generics, &function.sig.generics],
                            &function.sig.inputs,
                        );
                        if takes(&bounds).contains(&kind) {
                            found.push(format!(
                                "{file} {owner}::{} ({})",
                                function.sig.ident,
                                visibility(&function.vis)
                            ));
                        }
                    }
                }
            }
            Item::Trait(definition) => {
                for item in &definition.items {
                    if let TraitItem::Fn(function) = item {
                        let bounds = bounds(
                            [&definition.generics, &function.sig.generics],
                            &function.sig.inputs,
                        );
                        if takes(&bounds).contains(&kind) {
                            found.push(format!(
                                "{file} {}::{} (trait)",
                                definition.ident, function.sig.ident
                            ));
                        }
                    }
                }
            }
            Item::Mod(module) => {
                if let Some((_, items)) = &module.content {
                    walk(file, items, kind, found);
                }
            }
            _ => {}
        }
    }
}

/// Each function declared in src/web of the resolved `ntex` that takes
/// `kind`, as `<file> <owner>::<name> (<visibility>)`, in the order of the
/// files and of the declarations. The area of the walk is in the module
/// documentation.
fn functions_taking(kind: Takes) -> Vec<String> {
    let mut found = Vec::new();
    for (file, source) in web_sources() {
        walk(&file, &source.items, kind, &mut found);
    }
    found
}

/// The macros written as items in `items` and in the impl blocks, traits and
/// inline modules among them: `macro_rules! <name>` for a definition,
/// `<name>!` for an invocation.
fn macros_in(items: &[Item], found: &mut BTreeSet<String>) {
    for item in items {
        match item {
            Item::Macro(item) => {
                found.insert(match &item.ident {
                    Some(ident) => format!("macro_rules! {ident}"),
                    None => format!("{}!", last(&item.mac.path)),
                });
            }
            Item::Impl(block) => {
                for item in &block.items {
                    if let ImplItem::Macro(item) = item {
                        found.insert(format!("{}!", last(&item.mac.path)));
                    }
                }
            }
            Item::Trait(definition) => {
                for item in &definition.items {
                    if let TraitItem::Macro(item) = item {
                        found.insert(format!("{}!", last(&item.mac.path)));
                    }
                }
            }
            Item::Mod(module) => {
                if let Some((_, items)) = &module.content {
                    macros_in(items, found);
                }
            }
            _ => {}
        }
    }
}

/// The names of the macros written as items in src/web of the resolved
/// `ntex`, which the walk of [`functions_taking`] does not expand, in
/// sorted order.
fn item_macros() -> Vec<String> {
    let mut found = BTreeSet::new();
    for (_, source) in web_sources() {
        macros_in(&source.items, &mut found);
    }
    found.into_iter().collect()
}

lets_expect! {
    expect(functions_taking(kind)) as the_functions_of_ntex_web {
        let kind = Takes::Handler;

        to are_three_public_ones_and_the_private_wrapper_that_calls_a_handler {
            equal(vec![
                "handler.rs <HandlerWrapper as HandlerFn>::call (private)".to_owned(),
                "resource.rs Resource::to (pub)".to_owned(),
                "route.rs Route::to (pub)".to_owned(),
                "util.rs to (pub)".to_owned(),
            ])
        }

        when they_take_a_service_that_answers_requests {
            let kind = Takes::AnsweringService;

            to are_three_default_services_finish_and_register_service {
                equal(vec![
                    "app.rs App::default_service (pub)".to_owned(),
                    "resource.rs Resource::default_service (pub)".to_owned(),
                    "scope.rs Scope::default_service (pub)".to_owned(),
                    "service.rs WebServiceConfig::register_service (pub)".to_owned(),
                    "service.rs WebServiceAdapter::finish (pub)".to_owned(),
                ])
            }
        }

        when they_take_a_service_that_passes_the_request_on {
            let kind = Takes::PassingService;

            to are_the_three_filters {
                equal(vec![
                    "app.rs App::filter (pub)".to_owned(),
                    "resource.rs Resource::filter (pub)".to_owned(),
                    "scope.rs Scope::filter (pub)".to_owned(),
                ])
            }
        }
    }

    expect(item_macros()) as the_macros_written_as_items_in_ntex_web {
        to are_the_twelve_known_names {
            equal(vec![
                "all_tuples!".to_owned(),
                "all_tuples_enumerated!".to_owned(),
                "assert_handler!".to_owned(),
                "forward_poll!".to_owned(),
                "forward_ready!".to_owned(),
                "forward_shutdown!".to_owned(),
                "macro_rules! assert_handler".to_owned(),
                "macro_rules! factory_tuple".to_owned(),
                "macro_rules! tuple_from_req".to_owned(),
                "macro_rules! tuple_routes".to_owned(),
                "macro_rules! tuple_web_service".to_owned(),
                "thread_local!".to_owned(),
            ])
        }
    }
}
