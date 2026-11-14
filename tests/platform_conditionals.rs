//! What the library sources compile conditionally, and where they name an
//! output function.
//!
//! The area of these specifications is the `.rs` files under src/
//! ([`library_sources`]), read as tokens with `proc-macro2`, so the walk
//! also reaches the bodies of macro calls. In that area it reads the
//! predicate of each `cfg` attribute, of each `cfg_attr` attribute,
//! including a `cfg` or `cfg_attr` among the attributes that a `cfg_attr`
//! applies, and of each `cfg!` call ([`walk`]); [`allowed`] states which of
//! them may stand outside src/platform.rs,
//! [`allowed_outside_the_diagnostics_module`] which may stand outside
//! src/diag.rs, and [`attribute_allowed_in`] which attributes a file may
//! carry. It also reads each identifier outside the body of a test module,
//! and [`output_functions`] names those that only src/diag.rs and test code
//! may carry.
//!
//! Outside the area, and reported by [`Walk::outside`] so that a leaf fails
//! when one appears: a predicate that `syn` does not parse as a meta item,
//! such as one that a macro builds from its arguments, a `cfg_attr` without
//! arguments, a `cfg_attr` whose arguments `syn` does not parse, a `path`
//! attribute without a string value, and an `include!` call. A module file that a `#[path]` attribute names outside src/ is not
//! walked; [`Walk::modules_outside`] lists them.

use lets_expect::*;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use syn::{Meta, MetaList, MetaNameValue, Token, parse::ParseStream, punctuated::Punctuated};

/// The atoms of a predicate, besides `feature = ".."`, that name how the
/// library is built rather than the target it is built for.
const BUILD_ATOMS: [&str; 4] = ["test", "doctest", "debug_assertions", "docsrs"];

/// The only file of src/ whose predicates may name the target.
const PLATFORM_MODULE: &str = "src/platform.rs";

/// The only file of src/ whose predicates may name the `tracing` feature
/// outside test code.
const DIAGNOSTICS_MODULE: &str = "src/diag.rs";

/// The atoms of a predicate that hold in no build of the library for an
/// application.
const NON_PRODUCTION_ATOMS: [&str; 3] = ["test", "doctest", "docsrs"];

/// Where a predicate stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Site {
    /// A `cfg` or `cfg_attr` attribute, which removes code from the build.
    Attribute,
    /// A `cfg!` call, whose branches are both compiled.
    Call,
}

/// What the walk of the library sources found.
#[derive(Default)]
struct Walk {
    /// The identifiers that the walk looks for outside test code.
    output_functions: Vec<String>,
    /// Each predicate as `<file>:<line> <predicate>`, with the whitespace of
    /// the predicate removed, and whether [`allowed`] allows it.
    conditionals: Vec<(String, bool)>,
    /// Each predicate that names the `tracing` feature and holds outside test
    /// builds, as `<file>:<line> <predicate>`.
    on_the_tracing_feature: Vec<String>,
    /// Each attribute predicate that [`attribute_allowed_in`] refuses, as
    /// `<file>:<line> <predicate>`.
    refused_attributes: Vec<String>,
    /// Each identifier of [`Walk::output_functions`] outside test code, in
    /// the order of the walk, as `(<file>, <identifier>)`.
    named_outputs: Vec<(String, String)>,
    /// Each token shape outside the area, as `<file>:<line> <shape>`.
    outside: Vec<String>,
    /// Each module file named by `#[path]` outside src/, as
    /// `<file> <value of the attribute>`.
    modules_outside: Vec<String>,
}

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// The `.rs` files under src/, as paths relative to the package root, in
/// sorted order.
fn library_sources() -> Vec<String> {
    fn collect(directory: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(directory).expect("src/ is readable") {
            let path = entry.expect("src/ lists its entries").path();
            if path.is_dir() {
                collect(&path, found);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    collect(&root().join("src"), &mut found);
    let mut sources: Vec<String> = found
        .iter()
        .map(|path| {
            path.strip_prefix(root())
                .expect("a source lies under the package root")
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    sources.sort();
    sources
}

/// Walks every file of [`library_sources`].
fn walk_library() -> Walk {
    let mut walk = Walk {
        output_functions: output_functions(),
        ..Walk::default()
    };
    for file in library_sources() {
        let text = std::fs::read_to_string(root().join(&file)).expect("a source is UTF-8");
        walk.text(&file, &text);
    }
    walk
}

/// The part of ci/clippy-production/clippy.toml read here.
#[derive(Deserialize)]
struct ClippyConfig {
    #[serde(rename = "disallowed-methods")]
    disallowed_methods: Vec<Disallowed>,
}

#[derive(Deserialize)]
struct Disallowed {
    path: String,
    reason: String,
}

/// The last segments, sorted and without repeats, of the
/// `disallowed-methods` of ci/clippy-production/clippy.toml whose reason
/// ends with `in src/diag.rs` and whose path does not start with `tracing`.
fn output_functions() -> Vec<String> {
    let text = std::fs::read_to_string(root().join("ci/clippy-production/clippy.toml"))
        .expect("read the clippy configuration");
    let config: ClippyConfig = toml::from_str(&text).expect("the clippy configuration is TOML");
    let mut names: Vec<String> = config
        .disallowed_methods
        .into_iter()
        .filter(|entry| {
            entry.reason.ends_with(&format!("in {DIAGNOSTICS_MODULE}"))
                && entry.path.split("::").next() != Some("tracing")
        })
        .map(|entry| {
            entry
                .path
                .rsplit("::")
                .next()
                .expect("a path has a last segment")
                .to_owned()
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Whether `predicate` may stand outside [`PLATFORM_MODULE`]: it is made of
/// [`BUILD_ATOMS`] and `feature = ".."` alone, joined by `all`, `any` and
/// `not`, or it is an `all` that has `test` among its own arguments, so that
/// it holds only in test builds.
fn allowed(predicate: &Meta) -> bool {
    names_only_the_build(predicate) || restricts_test_code(predicate)
}

fn names_only_the_build(predicate: &Meta) -> bool {
    match predicate {
        Meta::Path(path) => BUILD_ATOMS.iter().any(|atom| path.is_ident(atom)),
        Meta::NameValue(pair) => pair.path.is_ident("feature"),
        Meta::List(list) => {
            ["all", "any", "not"]
                .iter()
                .any(|connective| list.path.is_ident(connective))
                && arguments(list)
                    .is_some_and(|arguments| arguments.iter().all(names_only_the_build))
        }
    }
}

fn restricts_test_code(predicate: &Meta) -> bool {
    match predicate {
        Meta::List(list) if list.path.is_ident("all") => arguments(list).is_some_and(|arguments| {
            arguments
                .iter()
                .any(|argument| matches!(argument, Meta::Path(path) if path.is_ident("test")))
        }),
        _ => false,
    }
}

/// Whether `predicate` names the `tracing` feature, or has a list whose
/// arguments `syn` does not parse as meta items.
fn names_the_tracing_feature(predicate: &Meta) -> bool {
    match predicate {
        Meta::Path(_) => false,
        Meta::NameValue(pair) => {
            pair.path.is_ident("feature")
                && matches!(
                    &pair.value,
                    syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(value), .. })
                        if value.value() == "tracing"
                )
        }
        Meta::List(list) => {
            arguments(list).is_none_or(|arguments| arguments.iter().any(names_the_tracing_feature))
        }
    }
}

/// Whether `predicate` may stand outside [`DIAGNOSTICS_MODULE`]: it does not
/// name the `tracing` feature, or it holds only in test builds.
fn allowed_outside_the_diagnostics_module(predicate: &Meta) -> bool {
    !names_the_tracing_feature(predicate) || restricts_test_code(predicate)
}

/// Whether `predicate` holds in no build of the library for an application:
/// it is one of [`NON_PRODUCTION_ATOMS`], or an `all` that has one of them
/// among its own arguments.
fn excludes_production(predicate: &Meta) -> bool {
    match predicate {
        Meta::List(list) if list.path.is_ident("all") => {
            arguments(list).is_some_and(|arguments| arguments.iter().any(is_non_production_atom))
        }
        _ => is_non_production_atom(predicate),
    }
}

fn is_non_production_atom(predicate: &Meta) -> bool {
    match predicate {
        Meta::Path(path) => NON_PRODUCTION_ATOMS.iter().any(|atom| path.is_ident(atom)),
        _ => false,
    }
}

/// Whether `predicate` is `feature = "tracing"`.
fn is_the_tracing_feature(predicate: &Meta) -> bool {
    matches!(predicate, Meta::NameValue(_)) && names_the_tracing_feature(predicate)
}

/// Whether `predicate` is `not(feature = "tracing")`.
fn is_not_the_tracing_feature(predicate: &Meta) -> bool {
    match predicate {
        Meta::List(list) if list.path.is_ident("not") => arguments(list).is_some_and(
            |arguments| matches!(arguments.as_slice(), [only] if is_the_tracing_feature(only)),
        ),
        _ => false,
    }
}

/// Whether `predicate` is made of `unix`, `windows` and `target_.. = ..`
/// alone, joined by `all`, `any` and `not`.
fn names_only_the_target(predicate: &Meta) -> bool {
    match predicate {
        Meta::Path(path) => path.is_ident("unix") || path.is_ident("windows"),
        Meta::NameValue(pair) => pair
            .path
            .get_ident()
            .is_some_and(|name| name.to_string().starts_with("target_")),
        Meta::List(list) => {
            ["all", "any", "not"]
                .iter()
                .any(|connective| list.path.is_ident(connective))
                && arguments(list)
                    .is_some_and(|arguments| arguments.iter().all(names_only_the_target))
        }
    }
}

/// Whether a `cfg` or `cfg_attr` attribute with `predicate` may stand in
/// `file`: the predicate [`excludes_production`], or the file is
/// [`DIAGNOSTICS_MODULE`] and the predicate is `feature = "tracing"` or
/// `not(feature = "tracing")`, or the file is [`PLATFORM_MODULE`] and the
/// predicate [`names_only_the_target`]. Every other production code of src/
/// is then compiled in each build.
fn attribute_allowed_in(file: &str, predicate: &Meta) -> bool {
    excludes_production(predicate)
        || match file {
            DIAGNOSTICS_MODULE => {
                is_the_tracing_feature(predicate) || is_not_the_tracing_feature(predicate)
            }
            PLATFORM_MODULE => names_only_the_target(predicate),
            _ => false,
        }
}

fn arguments(list: &MetaList) -> Option<Vec<Meta>> {
    list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
        .ok()
        .map(|arguments| arguments.into_iter().collect())
}

/// The tokens of one attribute applied by a `cfg_attr`: the token trees up
/// to the next `,` at its level.
fn attribute_tokens(input: ParseStream) -> syn::Result<TokenStream> {
    let mut tokens = TokenStream::new();
    while !input.is_empty() && !input.peek(Token![,]) {
        tokens.extend([input.parse::<TokenTree>()?]);
    }
    Ok(tokens)
}

/// The arguments of a `cfg_attr`: its predicate, then the attributes that
/// it applies.
fn cfg_attr_arguments(input: ParseStream) -> syn::Result<Vec<TokenStream>> {
    let mut arguments = Vec::new();
    while !input.is_empty() {
        arguments.push(attribute_tokens(input)?);
        if !input.is_empty() {
            input.parse::<Token![,]>()?;
        }
    }
    Ok(arguments)
}

/// The body of the module that the outer attribute `group` at `trees[start]`
/// declares, when the attribute is a `cfg` whose predicate
/// [`excludes_production`]: other attributes, an optional `pub` with an
/// optional parenthesized group, `mod`, a name, then the braced body.
fn test_module_body(
    trees: &[TokenTree],
    group: &proc_macro2::Group,
    start: usize,
) -> Option<usize> {
    let attribute: Vec<TokenTree> = group.stream().into_iter().collect();
    let [TokenTree::Ident(name), TokenTree::Group(predicate)] = attribute.as_slice() else {
        return None;
    };
    if name != "cfg"
        || predicate.delimiter() != Delimiter::Parenthesis
        || !syn::parse2::<Meta>(predicate.stream()).is_ok_and(|meta| excludes_production(&meta))
    {
        return None;
    }
    let mut index = start;
    while let (Some(TokenTree::Punct(hash)), Some(TokenTree::Group(next))) =
        (trees.get(index), trees.get(index + 1))
        && hash.as_char() == '#'
        && next.delimiter() == Delimiter::Bracket
    {
        index += 2;
    }
    if let Some(TokenTree::Ident(word)) = trees.get(index)
        && word == "pub"
    {
        index += 1;
        if let Some(TokenTree::Group(scope)) = trees.get(index)
            && scope.delimiter() == Delimiter::Parenthesis
        {
            index += 1;
        }
    }
    match (trees.get(index), trees.get(index + 1), trees.get(index + 2)) {
        (Some(TokenTree::Ident(word)), Some(TokenTree::Ident(_)), Some(TokenTree::Group(body)))
            if word == "mod" && body.delimiter() == Delimiter::Brace =>
        {
            Some(index + 2)
        }
        _ => None,
    }
}

impl Walk {
    /// Walks the source text of `file`.
    fn text(&mut self, file: &str, text: &str) {
        let tokens: TokenStream = text
            .parse()
            .unwrap_or_else(|error| panic!("{file} is not a token stream: {error}"));
        self.tokens(file, tokens, false);
    }

    /// Walks `tokens`; `test_code` holds inside the body of a module that is
    /// compiled only in test builds.
    fn tokens(&mut self, file: &str, tokens: TokenStream, test_code: bool) {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        let mut test_body = None;
        let mut index = 0;
        while index < trees.len() {
            let tree = &trees[index];
            let line = tree.span().start().line;
            if let TokenTree::Ident(ident) = tree
                && !test_code
            {
                let name = ident.to_string();
                let name = name.strip_prefix("r#").unwrap_or(&name);
                if self.output_functions.iter().any(|output| output == name) {
                    self.named_outputs.push((file.to_owned(), name.to_owned()));
                }
            }
            match tree {
                TokenTree::Punct(punct) if punct.as_char() == '#' => {
                    let mut next = index + 1;
                    let mut inner = false;
                    if let Some(TokenTree::Punct(bang)) = trees.get(next)
                        && bang.as_char() == '!'
                    {
                        next += 1;
                        inner = true;
                    }
                    if let Some(TokenTree::Group(group)) = trees.get(next)
                        && group.delimiter() == Delimiter::Bracket
                    {
                        if !inner && test_body.is_none() {
                            test_body = test_module_body(&trees, group, next + 1);
                        }
                        self.attribute(file, line, group.stream(), test_code);
                        index = next + 1;
                        continue;
                    }
                }
                TokenTree::Ident(ident) if ident == "cfg" => {
                    if let (Some(TokenTree::Punct(bang)), Some(TokenTree::Group(group))) =
                        (trees.get(index + 1), trees.get(index + 2))
                        && bang.as_char() == '!'
                    {
                        self.predicate(file, line, group.stream(), Site::Call);
                        index += 3;
                        continue;
                    }
                }
                TokenTree::Ident(ident) if ident == "include" => {
                    if let Some(TokenTree::Punct(bang)) = trees.get(index + 1)
                        && bang.as_char() == '!'
                    {
                        self.outside.push(format!("{file}:{line} `include!`"));
                    }
                }
                TokenTree::Group(group) => {
                    let body = test_body == Some(index);
                    if body {
                        test_body = None;
                    }
                    self.tokens(file, group.stream(), test_code || body);
                }
                _ => {}
            }
            index += 1;
        }
    }

    /// The content of `#[..]` or `#![..]`.
    fn attribute(&mut self, file: &str, line: usize, tokens: TokenStream, test_code: bool) {
        let trees: Vec<TokenTree> = tokens.clone().into_iter().collect();
        match trees.as_slice() {
            [TokenTree::Ident(name), TokenTree::Group(group)]
                if name == "cfg" && group.delimiter() == Delimiter::Parenthesis =>
            {
                self.predicate(file, line, group.stream(), Site::Attribute);
            }
            [TokenTree::Ident(name), TokenTree::Group(group)]
                if name == "cfg_attr" && group.delimiter() == Delimiter::Parenthesis =>
            {
                match syn::parse::Parser::parse2(cfg_attr_arguments, group.stream()) {
                    Ok(arguments) if !arguments.is_empty() => {
                        let mut arguments = arguments.into_iter();
                        let predicate = arguments.next().expect("not empty");
                        self.predicate(file, line, predicate, Site::Attribute);
                        for attribute in arguments {
                            self.attribute(file, line, attribute, test_code);
                        }
                    }
                    Ok(_) => self
                        .outside
                        .push(format!("{file}:{line} `cfg_attr` without arguments")),
                    Err(error) => self.outside.push(format!(
                        "{file}:{line} `cfg_attr` that syn does not parse: {error}"
                    )),
                }
            }
            [TokenTree::Ident(name), ..] if name == "path" => {
                self.module_path(file, line, tokens);
            }
            _ => self.tokens(file, tokens, test_code),
        }
    }

    fn predicate(&mut self, file: &str, line: usize, tokens: TokenStream, site: Site) {
        match syn::parse2::<Meta>(tokens.clone()) {
            Ok(predicate) => self.record(file, line, &predicate, tokens, site),
            Err(error) => self.outside.push(format!(
                "{file}:{line} predicate that syn does not parse: {error}"
            )),
        }
    }

    fn record(
        &mut self,
        file: &str,
        line: usize,
        predicate: &Meta,
        tokens: TokenStream,
        site: Site,
    ) {
        let text: String = tokens.to_string().split_whitespace().collect();
        let place = format!("{file}:{line} {text}");
        if !allowed_outside_the_diagnostics_module(predicate) {
            self.on_the_tracing_feature.push(place.clone());
        }
        if site == Site::Attribute && !attribute_allowed_in(file, predicate) {
            self.refused_attributes.push(place.clone());
        }
        self.conditionals.push((place, allowed(predicate)));
    }

    fn module_path(&mut self, file: &str, line: usize, tokens: TokenStream) {
        let value = syn::parse2::<MetaNameValue>(tokens)
            .ok()
            .and_then(|pair| match pair.value {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(value),
                    ..
                }) => Some(value.value()),
                _ => None,
            });
        let Some(value) = value else {
            self.outside.push(format!(
                "{file}:{line} `path` attribute without a string value"
            ));
            return;
        };
        let directory = root().join(file);
        let directory = directory.parent().expect("a source has a directory");
        let target = directory
            .join(&value)
            .canonicalize()
            .unwrap_or_else(|error| panic!("{file}:{line} `path = {value:?}`: {error}"));
        let src = root().join("src").canonicalize().expect("src/ resolves");
        if !target.starts_with(&src) {
            self.modules_outside.push(format!("{file} {value}"));
        }
    }
}

/// The predicates outside [`PLATFORM_MODULE`] that [`allowed`] refuses.
fn refused_conditionals() -> Vec<String> {
    walk_library()
        .conditionals
        .into_iter()
        .filter(|(place, allowed)| !allowed && !place.starts_with(&format!("{PLATFORM_MODULE}:")))
        .map(|(place, _)| place)
        .collect()
}

/// The predicates outside [`DIAGNOSTICS_MODULE`] that
/// [`allowed_outside_the_diagnostics_module`] refuses.
fn tracing_conditionals_outside_the_diagnostics_module() -> Vec<String> {
    walk_library()
        .on_the_tracing_feature
        .into_iter()
        .filter(|place| !place.starts_with(&format!("{DIAGNOSTICS_MODULE}:")))
        .collect()
}

fn shapes_outside_the_area() -> Vec<String> {
    walk_library().outside
}

fn modules_outside_src() -> Vec<String> {
    walk_library().modules_outside
}

/// The members of `predicates` that [`allowed`] refuses, in their order.
fn refused<'a>(predicates: &[&'a str]) -> Vec<&'a str> {
    refused_by(allowed, predicates)
}

/// The members of `predicates` that
/// [`allowed_outside_the_diagnostics_module`] refuses, in their order.
fn refused_outside_the_diagnostics_module<'a>(predicates: &[&'a str]) -> Vec<&'a str> {
    refused_by(allowed_outside_the_diagnostics_module, predicates)
}

/// The members of `predicates` that [`attribute_allowed_in`] refuses in
/// `file`, in their order.
fn refused_attributes_in<'a>(file: &str, predicates: &[&'a str]) -> Vec<&'a str> {
    refused_by(
        |predicate| attribute_allowed_in(file, predicate),
        predicates,
    )
}

/// The attribute predicates of src/ that [`attribute_allowed_in`] refuses.
fn refused_attributes() -> Vec<String> {
    walk_library().refused_attributes
}

/// The files of src/ that name a member of [`output_functions`] outside the
/// body of a test module, once each, in sorted order.
fn files_naming_an_output_function() -> Vec<String> {
    let mut files: Vec<String> = walk_library()
        .named_outputs
        .into_iter()
        .map(|(file, _)| file)
        .collect();
    files.dedup();
    files
}

/// For each of `texts`, the members of [`output_functions`] that the walk
/// finds in it, joined by spaces.
fn output_functions_in(texts: &[&str]) -> Vec<String> {
    texts
        .iter()
        .map(|text| {
            let mut walk = Walk {
                output_functions: output_functions(),
                ..Walk::default()
            };
            walk.text("src/example.rs", text);
            let names: Vec<String> = walk
                .named_outputs
                .into_iter()
                .map(|(_, name)| name)
                .collect();
            names.join(" ")
        })
        .collect()
}

fn refused_by<'a>(rule: impl Fn(&Meta) -> bool, predicates: &[&'a str]) -> Vec<&'a str> {
    predicates
        .iter()
        .copied()
        .filter(|predicate| {
            !rule(
                &syn::parse_str::<Meta>(predicate)
                    .unwrap_or_else(|error| panic!("{predicate}: {error}")),
            )
        })
        .collect()
}

lets_expect! {
    expect(refused_conditionals()) as the_conditionals_of_the_library_sources {
        to are_confined_to_the_platform_module { equal(Vec::<String>::new()) }
    }

    expect(tracing_conditionals_outside_the_diagnostics_module()) as the_conditionals_on_the_tracing_feature {
        to are_confined_to_the_diagnostics_module_and_test_code { equal(Vec::<String>::new()) }
    }

    expect(refused_attributes()) as the_attributes_that_compile_production_code_conditionally {
        to stand_in_the_diagnostics_and_platform_modules_alone { equal(Vec::<String>::new()) }
    }

    expect(output_functions()) as the_output_functions_of_the_production_lint {
        to are_the_standard_streams_and_the_output_functions_of_leptos {
            equal(
                [
                    "console_debug_error",
                    "console_debug_log",
                    "console_debug_warn",
                    "console_error",
                    "console_log",
                    "console_warn",
                    "log_warning",
                    "stderr",
                    "stdout",
                ]
                .map(String::from)
                .to_vec(),
            )
        }
    }

    expect(files_naming_an_output_function()) as the_files_that_name_an_output_function {
        to are_the_diagnostics_module_and_test_code {
            equal(
                [
                    "src/diag.rs",
                    "src/owner_specs.rs",
                    "src/static_routes/work_cell_specs.rs",
                    "src/static_routes/work_specs.rs",
                    "src/tests/diagnostic_sites.rs",
                    "src/tests/static_routes.rs",
                ]
                .map(String::from)
                .to_vec(),
            )
        }
    }

    expect(output_functions_in(&texts)) as an_output_function_in_a_source {
        let texts: [&str; 0] = [];

        when it_is_an_identifier_of_production_code {
            let texts = [
                "fn f() { let _ = std::io::stderr(); }",
                "use std::io::stdout as sink;",
                "macro_rules! sink { () => { std::io::stderr() } }",
                "fn f() { r#stderr(); }",
                "fn f() { leptos::leptos_dom::logging::console_warn(\"x\"); }",
                "#[cfg(feature = \"tracing\")] mod m { fn f() { stdout(); } }",
                "#[cfg(test)] fn f() { stdout(); }",
                "mod specs { fn f() { stdout(); } }",
                "mod specs { #![cfg(test)] fn f() { stdout(); } }",
            ];
            to is_found {
                equal(
                    ["stderr", "stdout", "stderr", "stderr", "console_warn", "stdout", "stdout", "stdout", "stdout"]
                        .map(String::from)
                        .to_vec(),
                )
            }
        }

        when it_is_not_an_identifier {
            let texts = ["/// written to stderr\nfn f() { let _ = \"stderr\"; }"];
            to is_not_found { equal(vec![String::new()]) }
        }

        when it_is_in_the_body_of_a_test_module {
            let texts = [
                "#[cfg(test)] mod specs { fn f() { std::io::stdout(); } }",
                "#[cfg(all(test, unix))] #[allow(dead_code)] pub(crate) mod specs { fn f() { stdout(); } }",
            ];
            to is_not_found { equal(vec![String::new(), String::new()]) }
        }
    }

    expect(refused_attributes_in(file, &predicates)) as a_conditional_attribute {
        let file = "src/render.rs";
        let predicates: [&str; 0] = [];

        when it_stands_in_another_file {
            when it_holds_only_outside_production_builds {
                let predicates = [
                    "test",
                    "doctest",
                    "docsrs",
                    "all(test, unix)",
                    "all(test, feature = \"tracing\")",
                    "all(not(debug_assertions), test)",
                ];
                to is_allowed { equal(Vec::<&str>::new()) }
            }

            when it_holds_in_a_production_build {
                let predicates = [
                    "debug_assertions",
                    "not(debug_assertions)",
                    "feature = \"cookie\"",
                    "not(feature = \"tracing\")",
                    "all(feature = \"cookie\", not(feature = \"islands-router\"))",
                    "any(test, debug_assertions)",
                    "not(test)",
                    "custom",
                ];
                to is_refused {
                    equal(vec![
                        "debug_assertions",
                        "not(debug_assertions)",
                        "feature = \"cookie\"",
                        "not(feature = \"tracing\")",
                        "all(feature = \"cookie\", not(feature = \"islands-router\"))",
                        "any(test, debug_assertions)",
                        "not(test)",
                        "custom",
                    ])
                }
            }
        }

        when it_stands_in_the_diagnostics_module {
            let file = "src/diag.rs";

            when it_is_the_tracing_feature_or_its_negation_or_holds_only_in_test_builds {
                let predicates = [
                    "feature = \"tracing\"",
                    "not(feature = \"tracing\")",
                    "all(test, feature = \"tracing\")",
                ];
                to is_allowed { equal(Vec::<&str>::new()) }
            }

            when it_names_anything_else {
                let predicates = [
                    "all(feature = \"tracing\", not(debug_assertions))",
                    "not(debug_assertions)",
                    "feature = \"cookie\"",
                    "unix",
                ];
                to is_refused {
                    equal(vec![
                        "all(feature = \"tracing\", not(debug_assertions))",
                        "not(debug_assertions)",
                        "feature = \"cookie\"",
                        "unix",
                    ])
                }
            }
        }

        when it_stands_in_the_platform_module {
            let file = "src/platform.rs";

            when it_names_only_the_target_or_holds_only_in_test_builds {
                let predicates = [
                    "unix",
                    "not(unix)",
                    "target_os = \"macos\"",
                    "any(target_os = \"linux\", windows)",
                    "all(test, unix)",
                ];
                to is_allowed { equal(Vec::<&str>::new()) }
            }

            when it_names_anything_else {
                let predicates = [
                    "all(unix, not(debug_assertions))",
                    "debug_assertions",
                    "feature = \"tracing\"",
                    "panic = \"abort\"",
                ];
                to is_refused {
                    equal(vec![
                        "all(unix, not(debug_assertions))",
                        "debug_assertions",
                        "feature = \"tracing\"",
                        "panic = \"abort\"",
                    ])
                }
            }
        }
    }

    expect(shapes_outside_the_area()) as the_walk_of_the_library_sources {
        to meets_no_conditional_outside_its_area { equal(Vec::<String>::new()) }
    }

    expect(modules_outside_src()) as the_module_files_outside_src {
        to are_the_test_support_alone {
            equal(vec!["src/tests.rs ../tests/support/mod.rs".to_owned()])
        }
    }

    expect(refused(&predicates)) as a_conditional_outside_the_platform_module {
        let predicates: [&str; 0] = [];

        when it_names_only_the_build_and_its_features {
            let predicates = [
                "test",
                "doctest",
                "debug_assertions",
                "docsrs",
                "feature = \"tracing\"",
                "not(feature = \"tracing\")",
                "all(feature = \"tracing\", not(test))",
                "any(test, docsrs)",
            ];
            to is_allowed { equal(Vec::<&str>::new()) }
        }

        when it_holds_only_in_test_builds {
            let predicates = [
                "all(test, unix)",
                "all(unix, test)",
                "all(test, not(unix))",
                "all(test, target_os = \"macos\")",
            ];
            to is_allowed { equal(Vec::<&str>::new()) }
        }

        when it_names_the_target {
            let predicates = [
                "unix",
                "not(unix)",
                "windows",
                "target_os = \"macos\"",
                "any(unix, test)",
                "all(feature = \"tracing\", unix)",
                "not(all(test, unix))",
            ];
            to is_refused {
                equal(vec![
                    "unix",
                    "not(unix)",
                    "windows",
                    "target_os = \"macos\"",
                    "any(unix, test)",
                    "all(feature = \"tracing\", unix)",
                    "not(all(test, unix))",
                ])
            }
        }

        when it_names_an_atom_outside_the_build_atoms {
            let predicates = ["custom", "panic = \"unwind\"", "all(test(unix))"];
            to is_refused { equal(vec!["custom", "panic = \"unwind\"", "all(test(unix))"]) }
        }
    }

    expect(refused_outside_the_diagnostics_module(&predicates)) as a_conditional_outside_the_diagnostics_module {
        let predicates: [&str; 0] = [];

        when it_names_another_feature_or_none {
            let predicates = ["feature = \"cookie\"", "test", "all(unix, not(docsrs))"];
            to is_allowed { equal(Vec::<&str>::new()) }
        }

        when it_names_the_tracing_feature_only_in_test_builds {
            let predicates = [
                "all(test, feature = \"tracing\")",
                "all(test, not(feature = \"tracing\"))",
                "all(feature = \"tracing\", test)",
            ];
            to is_allowed { equal(Vec::<&str>::new()) }
        }

        when it_names_the_tracing_feature_outside_test_builds {
            let predicates = [
                "feature = \"tracing\"",
                "not(feature = \"tracing\")",
                "all(feature = \"tracing\", not(test))",
                "any(test, feature = \"tracing\")",
                "not(all(test, feature = \"tracing\"))",
            ];
            to is_refused {
                equal(vec![
                    "feature = \"tracing\"",
                    "not(feature = \"tracing\")",
                    "all(feature = \"tracing\", not(test))",
                    "any(test, feature = \"tracing\")",
                    "not(all(test, feature = \"tracing\"))",
                ])
            }
        }

        when its_arguments_are_not_meta_items {
            let predicates = ["not(\"tracing\")"];
            to is_refused { equal(vec!["not(\"tracing\")"]) }
        }
    }
}
