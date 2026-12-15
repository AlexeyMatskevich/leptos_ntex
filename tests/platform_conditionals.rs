//! What the library sources compile conditionally, where they name an
//! output function, which state they keep for a process or a thread, which
//! code they set apart for test builds, and which clock reads, timers and
//! permission setters the test lints disallow.
//!
//! The area of the rules on conditionals and output functions is the `.rs`
//! files under src/ ([`library_sources`]), read as tokens with
//! `proc-macro2`, so the walk also reaches the bodies of macro calls. In
//! that area it reads the
//! predicate of each `cfg` attribute, of each `cfg_attr` attribute,
//! including a `cfg` or `cfg_attr` among the attributes that a `cfg_attr`
//! applies, and of each `cfg!` call ([`walk`]); [`allowed`] states which of
//! them may stand outside src/platform.rs,
//! [`allowed_outside_the_diagnostics_module`] which may stand outside
//! src/diag.rs, and [`attribute_allowed_in`] which attributes a file may
//! carry. It also reads each identifier outside the body of a test module,
//! and [`output_functions`] names those that only src/diag.rs and test code
//! may carry. A test module is a `mod NAME { .. }` with an outer `cfg`
//! attribute whose predicate [`excludes_production`], outside the input of a macro: a call,
//! a `macro_rules!` definition or the arguments of an attribute. The walk
//! reads an item under an attribute as it is written; an attribute macro,
//! which may rewrite its item, is outside what the text tells.
//!
//! Outside the area, and reported by [`Walk::outside`] so that a leaf fails
//! when one appears: a predicate that `syn` does not parse as a meta item,
//! such as one that a macro builds from its arguments, a `cfg_attr` without
//! arguments, a `cfg_attr` whose arguments `syn` does not parse, a `path`
//! attribute without a string value, an `include!` call and the name
//! `cfg_select`. A module file that a `#[path]` attribute names outside
//! src/ is not walked; [`Walk::modules_outside`] lists them.
//!
//! The area of the rule on state is the files that [`production_files`]
//! reaches from src/lib.rs. In them the walk reads each `static` outside the
//! body of a test module, including those of a `thread_local!` call, and
//! [`disagreements`] names each that has no row in [`PROCESS_WIDE`], each
//! row without its declaration and each row whose unit does not suit its
//! declaration. Outside the area, and reported by [`Reach::outside`]: a
//! module declaration that an application builds whose file is absent, or
//! with a `path` attribute or a `cfg_attr` that the application applies.
//! Reported by [`state::Statics::outside`]: a `mod NAME;` below the top of
//! a file, a `mod` of another shape there, a `static` not of the form
//! `static NAME:`, a `static` in the body of a macro other than at the
//! level of the body of a `thread_local!` call, the name `thread_local`
//! outside a call, and a raw identifier.
//!
//! The rule on code for test builds reads the same files outside the body
//! of a test module; the body of another item under a `cfg` of test builds
//! is read, and a file under such an inner `cfg` is not reached. There
//! [`test_only::of_attribute`] and [`test_only::of_call`] name each outer
//! `cfg` whose predicate [`excludes_production`] over code that is not a
//! module, an import or a statement that is one call of
//! `crate::checkpoint`, with `.await` or `?` and nothing else after its
//! arguments, which are not read, each such inner `cfg`, each `cfg_attr`
//! that holds only in test builds or applies such a `cfg`, and each `cfg!`
//! call that names `test` or `doctest`; [`unlisted`] names each that has
//! no row in [`TEST_ONLY`] and each row without its form. A row names its
//! form by file and head, so the table tells two forms with one head in a
//! file apart only by their count.
//!
//! The rule on time reads the clippy.toml of ci/clippy-library-tests and of
//! ci/clippy-integration-tests: [`clock_reads_and_timers`] names the
//! entries of `disallowed-methods` whose reason ends with
//! [`CLOCK_AND_TIMER_REASON_ENDING`]. In the same files,
//! [`permission_setters`] names those whose reason starts with
//! [`PERMISSION_SETTER_REASON_START`].

#[path = "platform_conditionals/state.rs"]
mod state;
mod support;
#[path = "platform_conditionals/test_only.rs"]
mod test_only;

use leptos_ntex_unofficial as adapter;

use lets_expect::*;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use serde::Deserialize;
use state::{Declared, Isolation, Reach, Width, disagreements, production_files};
use std::path::{Path, PathBuf};
use syn::{Meta, MetaList, MetaNameValue, Token, parse::ParseStream, punctuated::Punctuated};
use test_only::{Found, TEST_ONLY, unlisted};

/// The atoms of a predicate, besides `feature = ".."`, that name how the
/// library is built rather than the target it is built for.
const BUILD_ATOMS: [&str; 3] = ["test", "doctest", "debug_assertions"];

/// The only file of src/ whose predicates may name the target.
const PLATFORM_MODULE: &str = "src/platform.rs";

/// The only file of src/ whose predicates may name the `tracing` feature
/// outside test code.
const DIAGNOSTICS_MODULE: &str = "src/diag.rs";

/// The atoms of a predicate that hold in no build of the library for an
/// application.
const NON_PRODUCTION_ATOMS: [&str; 2] = ["test", "doctest"];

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
    /// What the rule on state reads outside test code.
    statics: state::Statics,
    /// The code set apart for test builds outside test code, in the order of
    /// the text.
    test_only: Vec<Found>,
}

/// Each `static` of the production files of src/, as `(<file>, <name>,
/// <unit of isolation>)`; a name declared twice in a file has two rows.
const PROCESS_WIDE: &[(&str, &str, Isolation)] = &[
    // One installation attempt for the process.
    (
        "src/entry.rs",
        "EXECUTOR",
        Isolation::Process("tests/executor_clean_start.rs"),
    ),
    // The reports below are written once for the process.
    (
        "src/entry.rs",
        "INFORMATIONAL",
        Isolation::Process("tests/transport_field_report.rs"),
    ),
    (
        "src/entry.rs",
        "MISSING",
        Isolation::Process("tests/leptos_options_state.rs"),
    ),
    (
        "src/entry.rs",
        "REPORT",
        Isolation::Process("tests/request_runtime_absent.rs"),
    ),
    (
        "src/entry/fields.rs",
        "PROTOCOL_FIELD",
        Isolation::Process("tests/transport_field_report.rs"),
    ),
    (
        "src/entry/reply.rs",
        "INFORMATIONAL",
        Isolation::Process("tests/transport_field_report.rs"),
    ),
    // By the configured path and the identity of the directory.
    ("src/fs_boundary.rs", "ROOTS", Isolation::Key),
    ("src/fs_boundary.rs", "HELD", Isolation::Thread),
    // The keys of lives.
    ("src/owner.rs", "NEXT_LIFE", Isolation::Identities),
    ("src/owner.rs", "LIVES", Isolation::Thread),
    ("src/owner.rs", "ENDING", Isolation::Thread),
    ("src/owner.rs", "RUNNING", Isolation::Thread),
    ("src/request.rs", "SCOPES", Isolation::Thread),
    // The identities of request scopes.
    ("src/request.rs", "NEXT_SCOPE", Isolation::Identities),
    ("src/request.rs", "LAZY", Isolation::Thread),
    (
        "src/response.rs",
        "STATUS",
        Isolation::Process("tests/response_options_late_write.rs"),
    ),
    (
        "src/response.rs",
        "HEADER",
        Isolation::Process("tests/response_options_late_write.rs"),
    ),
    (
        "src/response.rs",
        "OVERWRITE",
        Isolation::Process("tests/response_options_late_write.rs"),
    ),
    // A walk waits for the application code running on the threads of other
    // leaves and holds back their runs until it ends; each wait ends with
    // the leaf that made it, and no leaf reads who holds the lock.
    ("src/routes/walk_gate.rs", "GATES", Isolation::Waits),
    ("src/routes/walk_gate.rs", "LOCAL", Isolation::Thread),
    // The exact listings are specified there; in other binaries a leaf
    // registers a path that no other specification registers.
    (
        "src/server_fn/registry.rs",
        "COLLECTED",
        Isolation::Process("tests/explicit_registration.rs"),
    ),
    // Works and policies by the site root.
    ("src/static_routes.rs", "SHARED", Isolation::Key),
    // By the path of the page.
    ("src/static_routes.rs", "MEMO", Isolation::Key),
    // By the key of the site root.
    ("src/static_routes/policy.rs", "ROOT_USES", Isolation::Key),
    ("src/static_routes/work.rs", "TASK_SLOTS", Isolation::Thread),
];

/// Sources whose `static`s stand in the body of a macro, except `A` of the
/// last, which stands at the level of the body of a `thread_local!` call.
const TEXTS_WITH_A_STATIC_IN_THE_BODY_OF_A_MACRO: [&str; 8] = [
    "m! { static A: u8 = 0; }",
    "macro_rules! m { () => { static A: u8 = 0; } }",
    "m! { fn f() { static A: u8 = 0; } }",
    "m! { thread_local! { static A: u8 = 0; } }",
    "other::thread_local! { static A: u8 = 0; }",
    "fn f() {\n    local! { static A: u8 = 0; }\n}",
    "#[m(static A: u8 = 0)] fn f() {}",
    "thread_local! { static A: u8 = { static B: u8 = 0; B }; }",
];

/// Sources whose `static` stands in the body of a test module that is
/// itself in the input of a macro: a call, a `macro_rules!` definition, the
/// arguments of an attribute, an attribute that a `cfg_attr` applies, the
/// body of a `thread_local!` call, and an item below the input of a call.
const TEXTS_WITH_A_TEST_MODULE_IN_THE_INPUT_OF_A_MACRO: [&str; 6] = [
    "m! { #[cfg(test)] mod t { static A: u8 = 0; } }",
    "macro_rules! m { () => { #[cfg(test)] mod t { static A: u8 = 0; } } }",
    "#[m(#[cfg(test)] mod t { static A: u8 = 0; })] fn f() {}",
    "#[cfg_attr(unix, m(#[cfg(test)] mod t { static A: u8 = 0; }))] fn f() {}",
    "thread_local! { #[cfg(test)] mod t { static A: u8 = 0; } }",
    "m! { fn f() { #[cfg(all(test, unix))] mod t { static A: u8 = 0; } } }",
];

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

/// The part of a clippy configuration under ci/ read here.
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

/// The clippy.toml of the directory `lint`, relative to the package root.
fn clippy_config(lint: &str) -> ClippyConfig {
    let text = std::fs::read_to_string(root().join(lint).join("clippy.toml"))
        .expect("read the clippy configuration");
    toml::from_str(&text).expect("the clippy configuration is TOML")
}

/// The ending of the reason of each entry of a test lint that disallows a
/// function which reads a clock or waits for a duration.
const CLOCK_AND_TIMER_REASON_ENDING: &str = "allow the call and name why";

/// The paths, sorted, of the `disallowed-methods` of the clippy
/// configuration in the directory `lint` whose reason ends with
/// [`CLOCK_AND_TIMER_REASON_ENDING`].
fn clock_reads_and_timers(lint: &str) -> Vec<String> {
    let mut paths: Vec<String> = clippy_config(lint)
        .disallowed_methods
        .into_iter()
        .filter(|entry| entry.reason.ends_with(CLOCK_AND_TIMER_REASON_ENDING))
        .map(|entry| entry.path)
        .collect();
    paths.sort();
    paths
}

/// The start of the reason of each entry of a test lint that disallows a
/// function which changes the permission bits of an existing entry.
const PERMISSION_SETTER_REASON_START: &str = "a fixture sets the permission bits of an entry \
                                              with support::mode::set in tests/support/mode.rs";

/// The paths, sorted, of the `disallowed-methods` of the clippy
/// configuration in the directory `lint` whose reason starts with
/// [`PERMISSION_SETTER_REASON_START`].
fn permission_setters(lint: &str) -> Vec<String> {
    let mut paths: Vec<String> = clippy_config(lint)
        .disallowed_methods
        .into_iter()
        .filter(|entry| entry.reason.starts_with(PERMISSION_SETTER_REASON_START))
        .map(|entry| entry.path)
        .collect();
    paths.sort();
    paths
}

/// The last segments, sorted and without repeats, of the
/// `disallowed-methods` of ci/clippy-production/clippy.toml whose reason
/// ends with `in src/diag.rs` and whose path does not start with `tracing`.
fn output_functions() -> Vec<String> {
    let mut names: Vec<String> = clippy_config("ci/clippy-production")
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

/// The tokens of `text`, the text of `file`.
fn tokens_of(file: &str, text: &str) -> TokenStream {
    text.parse()
        .unwrap_or_else(|error| panic!("{file} is not a token stream: {error}"))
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
/// declares, when [`is_test_cfg`] takes the attribute: from
/// [`item_start`], `mod`, a name, then the braced body.
fn test_module_body(
    trees: &[TokenTree],
    group: &proc_macro2::Group,
    start: usize,
) -> Option<usize> {
    let attribute: Vec<TokenTree> = group.stream().into_iter().collect();
    if !is_test_cfg(&attribute) {
        return None;
    }
    let index = item_start(trees, start);
    match (trees.get(index), trees.get(index + 1), trees.get(index + 2)) {
        (Some(TokenTree::Ident(word)), Some(TokenTree::Ident(_)), Some(TokenTree::Group(body)))
            if word == "mod" && body.delimiter() == Delimiter::Brace =>
        {
            Some(index + 2)
        }
        _ => None,
    }
}

/// Whether the content of an attribute is `cfg(..)` whose predicate
/// [`excludes_production`].
fn is_test_cfg(content: &[TokenTree]) -> bool {
    matches!(
        content,
        [TokenTree::Ident(name), TokenTree::Group(predicate)]
            if name == "cfg"
                && predicate.delimiter() == Delimiter::Parenthesis
                && syn::parse2::<Meta>(predicate.stream())
                    .is_ok_and(|meta| excludes_production(&meta))
    )
}

/// The index of the item that starts at `trees[start]` or after the outer
/// attributes `#[..]` there, past `pub` with an optional parenthesized
/// group.
fn item_start(trees: &[TokenTree], start: usize) -> usize {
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
    index
}

impl Walk {
    /// Walks the source text of `file`.
    fn text(&mut self, file: &str, text: &str) {
        self.tokens(file, tokens_of(file, text), state::Level::file());
    }

    /// Walks `tokens`, whose level `level` tells whether they are test code
    /// and reads the `static`s and the module declarations at it.
    fn tokens(&mut self, file: &str, tokens: TokenStream, level: state::Level) {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        let mut test_body = None;
        let mut index = 0;
        while index < trees.len() {
            let tree = &trees[index];
            let line = tree.span().start().line;
            level.read(file, &trees, index, &mut self.statics);
            if let TokenTree::Ident(ident) = tree
                && !level.test_code()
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
                        if !level.test_code()
                            && let Some(found) = test_only::of_attribute(file, &trees, index, next)
                        {
                            self.test_only.push(found);
                        }
                        self.attribute(file, line, group.stream(), &level);
                        index = next + 1;
                        continue;
                    }
                }
                TokenTree::Ident(ident) if ident == "cfg" => {
                    if let (Some(TokenTree::Punct(bang)), Some(TokenTree::Group(group))) =
                        (trees.get(index + 1), trees.get(index + 2))
                        && bang.as_char() == '!'
                    {
                        if !level.test_code()
                            && let Some(found) = test_only::of_call(file, &trees, index)
                        {
                            self.test_only.push(found);
                        }
                        self.predicate(file, line, group.stream(), Site::Call);
                        index += 3;
                        continue;
                    }
                }
                TokenTree::Ident(ident) if ident == "cfg_select" => {
                    self.outside
                        .push(format!("{file}:{line} the name `cfg_select`"));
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
                    self.tokens(file, group.stream(), level.group(&trees, index, body));
                }
                _ => {}
            }
            index += 1;
        }
    }

    /// The content of `#[..]` or `#![..]`.
    fn attribute(&mut self, file: &str, line: usize, tokens: TokenStream, level: &state::Level) {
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
                            self.attribute(file, line, attribute, level);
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
            _ => self.tokens(file, tokens, level.attribute()),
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

/// The text of `path` under the package root; `None` when there is no file.
fn read_from_disk(path: &str) -> Option<String> {
    match std::fs::read_to_string(root().join(path)) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("{path}: {error}"),
    }
}

/// Walks each of the production files of src/.
fn walk_production_files() -> (Reach, Walk) {
    let reach = production_files(read_from_disk);
    let mut walk = Walk::default();
    for file in &reach.files {
        walk.text(
            file,
            &read_from_disk(file).expect("a production file is readable"),
        );
    }
    (reach, walk)
}

fn disagreements_of_this_crate() -> Vec<String> {
    disagreements(
        &walk_production_files().1.statics.declared,
        PROCESS_WIDE,
        read_from_disk,
    )
}

fn test_only_code_of_this_crate() -> Vec<String> {
    unlisted(&walk_production_files().1.test_only, TEST_ONLY)
}

/// For each of `texts`, its code set apart for test builds as
/// ``line <line>: `<head>` ``, joined by `, `.
fn test_only_code_in(texts: &[&str]) -> Vec<String> {
    texts
        .iter()
        .map(|text| {
            let forms: Vec<String> = walk_of(text)
                .test_only
                .iter()
                .map(|form| format!("line {}: `{}`", form.line, form.head))
                .collect();
            forms.join(", ")
        })
        .collect()
}

/// A form with `head` in `file` at `line`.
fn found_at(file: &str, line: usize, head: &str) -> Found {
    Found {
        file: file.to_owned(),
        line,
        head: head.to_owned(),
    }
}

fn state_shapes_outside_the_area() -> Vec<String> {
    let (reach, walk) = walk_production_files();
    let mut found = reach.outside;
    found.extend(walk.statics.outside);
    found
}

/// [`Walk::outside`] of each of `texts`, one after another, each as
/// `line <line>: <shape>`.
fn outside_in(texts: &[&str]) -> Vec<String> {
    texts
        .iter()
        .flat_map(|text| walk_of(text).outside)
        .map(|place| {
            let (line, shape) = place
                .strip_prefix("src/example.rs:")
                .and_then(|rest| rest.split_once(' '))
                .expect("a place in src/example.rs");
            format!("line {line}: {shape}")
        })
        .collect()
}

/// The walk of `text` as src/example.rs.
fn walk_of(text: &str) -> Walk {
    let mut walk = Walk::default();
    walk.text("src/example.rs", text);
    walk
}

/// For each of `texts`, its statics as `<name> <width>`, joined by spaces.
fn states_in(texts: &[&str]) -> Vec<String> {
    texts
        .iter()
        .map(|text| {
            let states: Vec<String> = walk_of(text)
                .statics
                .declared
                .iter()
                .map(|state| format!("{} {}", state.name, state.width.word()))
                .collect();
            states.join(" ")
        })
        .collect()
}

/// The statics of `text` as `<file>, line <line>: <name> <width>`.
fn places_of_the_states_in(text: &str) -> Vec<String> {
    walk_of(text)
        .statics
        .declared
        .iter()
        .map(|state| {
            let Declared {
                file,
                line,
                name,
                width,
            } = state;
            format!("{file}, line {line}: {name} {}", width.word())
        })
        .collect()
}

/// [`state::Statics::outside`] of each of `texts`, one after another.
fn statics_outside_in(texts: &[&str]) -> Vec<String> {
    texts
        .iter()
        .flat_map(|text| walk_of(text).statics.outside)
        .collect()
}

/// Reads the texts of `set` by their paths.
fn reader<'a>(set: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |path| {
        set.iter()
            .find(|(name, _)| *name == path)
            .map(|(_, text)| (*text).to_owned())
    }
}

/// A `static` named `name` declared in `file` at `line`.
fn declared_at(file: &str, line: usize, name: &str, width: Width) -> Declared {
    Declared {
        file: file.to_owned(),
        line,
        name: name.to_owned(),
        width,
    }
}

/// The members of `texts` that [`disagreements`] takes, as the text of the
/// target of an [`Isolation::Process`] row, for one that starts no fresh
/// process, in their order.
fn texts_taken_for_no_fresh_process<'a>(texts: &[&'a str]) -> Vec<&'a str> {
    texts
        .iter()
        .copied()
        .filter(|text| {
            !disagreements(
                &[declared_at("src/a.rs", 3, "A", Width::Process)],
                &[("src/a.rs", "A", Isolation::Process("tests/target.rs"))],
                reader(&[("tests/target.rs", *text)]),
            )
            .is_empty()
        })
        .collect()
}

fn owned(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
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

    expect(clock_reads_and_timers(lint)) as the_clock_reads_and_timers_that_a_test_lint_disallows {
        let lint = "ci/clippy-library-tests";

        to are_those_of_std_and_ntex {
            equal(
                [
                    "ntex::rt::Handle::busy_duration",
                    "ntex::rt::Handle::current_turn",
                    "ntex::rt::Runtime::busy_duration",
                    "ntex::rt::Runtime::current_turn",
                    "ntex::rt::Runtime::now",
                    "ntex::rt::now",
                    "ntex::rt::time::CallbackHandle::new",
                    "ntex::time::CallbackTimer::new",
                    "ntex::time::Deadline::new",
                    "ntex::time::Interval::new",
                    "ntex::time::Sleep::new",
                    "ntex::time::TimerHandle::new",
                    "ntex::time::deadline",
                    "ntex::time::interval",
                    "ntex::time::now",
                    "ntex::time::sleep",
                    "ntex::time::system_time",
                    "std::thread::sleep",
                    "std::thread::sleep_ms",
                    "std::time::Instant::elapsed",
                    "std::time::Instant::now",
                    "std::time::SystemTime::elapsed",
                    "std::time::SystemTime::now",
                ]
                .map(String::from)
                .to_vec(),
            )
        }

        // Only the build of the integration tests turns on ntex/tokio,
        // which brings tokio in; under it ntex::rt::now and ntex::rt::Handle
        // are those of tokio, and those of the native runtime stay at
        // ntex::rt::rt.
        when it_is_the_lint_of_the_integration_tests {
            let lint = "ci/clippy-integration-tests";

            to are_those_of_std_ntex_and_tokio {
                equal(
                    [
                        "ntex::rt::Handle::busy_duration",
                        "ntex::rt::Handle::current_turn",
                        "ntex::rt::Runtime::busy_duration",
                        "ntex::rt::Runtime::current_turn",
                        "ntex::rt::Runtime::now",
                        "ntex::rt::now",
                        "ntex::rt::rt::Handle::busy_duration",
                        "ntex::rt::rt::Handle::current_turn",
                        "ntex::rt::rt::now",
                        "ntex::rt::time::CallbackHandle::new",
                        "ntex::time::CallbackTimer::new",
                        "ntex::time::Deadline::new",
                        "ntex::time::Interval::new",
                        "ntex::time::Sleep::new",
                        "ntex::time::TimerHandle::new",
                        "ntex::time::deadline",
                        "ntex::time::interval",
                        "ntex::time::now",
                        "ntex::time::sleep",
                        "ntex::time::system_time",
                        "std::thread::sleep",
                        "std::thread::sleep_ms",
                        "std::time::Instant::elapsed",
                        "std::time::Instant::now",
                        "std::time::SystemTime::elapsed",
                        "std::time::SystemTime::now",
                        "tokio::runtime::RuntimeMetrics::worker_total_busy_duration",
                        "tokio::time::Instant::elapsed",
                        "tokio::time::Instant::now",
                        "tokio::time::interval",
                        "tokio::time::interval_at",
                        "tokio::time::sleep",
                        "tokio::time::sleep_until",
                    ]
                    .map(String::from)
                    .to_vec(),
                )
            }
        }
    }

    expect(permission_setters(lint)) as the_permission_setters_that_a_test_lint_disallows {
        let lint = "ci/clippy-library-tests";
        let setters = [
            "cap_std::fs::Dir::set_permissions",
            "cap_std::fs::File::set_permissions",
            "rustix::fs::chmod",
            "rustix::fs::chmodat",
            "rustix::fs::fchmod",
            "std::fs::File::set_permissions",
            "std::fs::set_permissions",
        ]
        .map(String::from)
        .to_vec();

        to are_those_of_std_rustix_and_cap_std { equal(setters) }

        when it_is_the_lint_of_the_integration_tests {
            let lint = "ci/clippy-integration-tests";

            to are_the_same { equal(setters) }
        }
    }

    expect(files_naming_an_output_function()) as the_files_that_name_an_output_function {
        to are_the_diagnostics_module_and_test_code {
            equal(
                ["src/diag.rs", "src/tests/diagnostic_sites.rs"]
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

        // A macro may drop the attribute of a module in its input.
        when it_is_in_a_test_module_in_the_input_of_a_macro {
            let texts = [
                "m! { #[cfg(test)] mod t { fn f() { stdout(); } } }",
                "macro_rules! m { () => { #[cfg(test)] mod t { fn f() { stdout(); } } } }",
                "#[m(#[cfg(test)] mod t { fn f() { stdout(); } })] fn f() {}",
                "#[cfg_attr(unix, m(#[cfg(test)] mod t { fn f() { stdout(); } }))] fn f() {}",
                "thread_local! { #[cfg(test)] mod t { fn f() { stdout(); } } }",
                "m! { fn f() { #[cfg(all(test, unix))] mod t { fn f() { stdout(); } } } }",
            ];
            to is_found { equal(vec!["stdout".to_owned(); 6]) }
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
                    "not(test)",
                    "all(feature = \"tracing\", not(test))",
                ];
                to is_refused {
                    equal(vec![
                        "all(feature = \"tracing\", not(debug_assertions))",
                        "not(debug_assertions)",
                        "feature = \"cookie\"",
                        "unix",
                        "not(test)",
                        "all(feature = \"tracing\", not(test))",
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
                    "not(test)",
                    "all(unix, not(test))",
                    "any(test, unix)",
                ];
                to is_refused {
                    equal(vec![
                        "all(unix, not(debug_assertions))",
                        "debug_assertions",
                        "feature = \"tracing\"",
                        "panic = \"abort\"",
                        "not(test)",
                        "all(unix, not(test))",
                        "any(test, unix)",
                    ])
                }
            }
        }
    }

    expect(shapes_outside_the_area()) as the_walk_of_the_library_sources {
        to meets_no_conditional_outside_its_area { equal(Vec::<String>::new()) }
    }

    expect(outside_in(&texts)) as the_name_cfg_select {
        let texts = [
            "const A: u8 = cfg_select! { test => 1, _ => 2 };",
            "fn f() {\n    core::cfg_select! { unix => { a() } _ => { b() } }\n}",
            "use core::cfg_select as pick;",
        ];
        to is_reported_with_its_line {
            equal(owned(&[
                "line 1: the name `cfg_select`",
                "line 2: the name `cfg_select`",
                "line 1: the name `cfg_select`",
            ]))
        }

        when it_is_another_name {
            let texts = ["fn f() { cfg_selected!() }", "fn f() { select!() }"];
            to is_not_reported { equal(Vec::<String>::new()) }
        }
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
                "feature = \"tracing\"",
                "not(feature = \"tracing\")",
                "all(feature = \"tracing\", not(test))",
                "any(test, doctest)",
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
            let predicates = ["custom", "docsrs", "panic = \"unwind\"", "all(test(unix))"];
            to is_refused {
                equal(vec!["custom", "docsrs", "panic = \"unwind\"", "all(test(unix))"])
            }
        }
    }

    expect(refused_outside_the_diagnostics_module(&predicates)) as a_conditional_outside_the_diagnostics_module {
        let predicates: [&str; 0] = [];

        when it_names_another_feature_or_none {
            let predicates = ["feature = \"cookie\"", "test", "all(unix, not(doctest))"];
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

    // For a contributor who adds, removes or moves state that outlives a
    // call: every `static` that the production files of src/ build into an
    // application has a row of PROCESS_WIDE with its unit of isolation, and
    // every row its declaration.
    expect(disagreements_of_this_crate()) as the_state_that_this_crate_keeps_for_a_process_or_a_thread {
        to is_listed_with_its_unit_of_isolation { equal(Vec::<String>::new()) }
    }

    expect(state_shapes_outside_the_area()) as the_walk_of_the_state_of_this_crate {
        to meets_no_shape_outside_its_area { equal(Vec::<String>::new()) }
    }

    expect(states_in(&texts)) as a_static_in_a_source {
        let texts: [&str; 0] = [];

        when it_is_declared_outside_a_thread_local_call {
            let texts = [
                "static A: u8 = 0;",
                "pub(crate) static A: u8 = 0;",
                "static mut A: u8 = 0;",
                "/// doc\n#[allow(dead_code)]\nstatic A: u8 = 0;",
                "unsafe extern \"C\" { static A: u8; }",
                "fn f() { static A: u8 = 0; }",
                "impl S { fn f() { static A: u8 = 0; } }",
            ];
            to is_one_for_the_process { equal(vec!["A process".to_owned(); 7]) }
        }

        when it_is_declared_by_a_thread_local_call {
            let texts = [
                "thread_local! { static A: u8 = 0; }",
                "std::thread_local! { static A: u8 = const { 0 }; }",
                "thread_local!(static A: u8 = 0;);",
                "thread_local! { pub(crate) static A: u8 = 0; /// doc\n static B: u8 = 0; }",
                "fn f() { thread_local! { static A: u8 = 0; } }",
                "::std::thread_local! { static A: u8 = 0; }",
            ];
            to is_one_for_each_thread {
                equal(owned(&[
                    "A thread",
                    "A thread",
                    "A thread",
                    "A thread B thread",
                    "A thread",
                    "A thread",
                ]))
            }
        }

        when it_stands_in_the_body_of_a_macro {
            let texts = TEXTS_WITH_A_STATIC_IN_THE_BODY_OF_A_MACRO;
            to is_not_found {
                equal(owned(&["", "", "", "", "", "", "", "A thread"]))
            }
        }

        when the_text_only_names_the_word {
            let texts = [
                "fn f(x: &'static str) -> &'static str { x }",
                "fn f<T: 'static>() {}",
                "macro_rules! m { () => { const ALL: &'static [u8] = &[]; } }",
                "/// a static page\nfn f() { let _ = \"static A: u8\"; }",
                "const A: u8 = 0;",
                "fn r#static() {}",
                "fn f() { HeaderName::from_static(\"a\"); }",
            ];
            to is_not_found { equal(vec![String::new(); 7]) }
        }

        when it_stands_under_a_predicate_that_holds_in_an_application {
            let texts = [
                "#[cfg(feature = \"tracing\")] static A: u8 = 0;",
                "#[cfg(unix)] mod m { static A: u8 = 0; }",
                "#[cfg(not(test))] mod m { static A: u8 = 0; }",
                "#[cfg(any(test, unix))] mod m { static A: u8 = 0; }",
                "#[cfg_attr(test, allow(dead_code))] mod m { static A: u8 = 0; }",
                "#[cfg(unix)] thread_local! { static A: u8 = 0; }",
            ];
            to is_found {
                equal(owned(&[
                    "A process",
                    "A process",
                    "A process",
                    "A process",
                    "A process",
                    "A thread",
                ]))
            }
        }

        when it_stands_in_the_body_of_a_test_module {
            let texts = [
                "#[cfg(test)] mod m { static A: u8 = 0; }",
                "#[cfg(all(test, unix))] #[allow(dead_code)] pub(crate) mod m { fn f() { static A: u8 = 0; } }",
                "#[cfg(doctest)] mod m { thread_local! { static A: u8 = 0; } }",
                "#[cfg(test)] mod m { m! { static A: u8 = 0; } }",
            ];
            to is_not_found { equal(vec![String::new(); 4]) }
        }

        // The test code of this crate is the body of a module under such a
        // predicate and the files of such declarations; elsewhere the
        // predicate does not make a `static` test code.
        when a_predicate_of_test_builds_stands_elsewhere_than_on_a_module_body {
            let texts = [
                "#[cfg(test)] static A: u8 = 0;",
                "#[cfg(test)] fn f() { static A: u8 = 0; }",
                "mod m { #![cfg(test)] static A: u8 = 0; }",
                "thread_local! { #[cfg(test)] static A: u8 = 0; }",
                "#[cfg(test)] thread_local! { static A: u8 = 0; }",
                "unsafe extern \"C\" { #[cfg(test)] static A: u8; }",
            ];
            to is_found {
                equal(owned(&[
                    "A process",
                    "A process",
                    "A process",
                    "A thread",
                    "A thread",
                    "A process",
                ]))
            }
        }
    }

    expect(places_of_the_states_in(text)) as the_place_of_a_static_in_a_source {
        let text = "/// doc\n#[allow(dead_code)]\nstatic L: u8 = 0;\nthread_local! {\n    static T: u8 = 0;\n}";
        to is_the_line_of_its_name {
            equal(owned(&["src/example.rs, line 3: L process", "src/example.rs, line 5: T thread"]))
        }
    }

    expect(statics_outside_in(&texts)) as a_static_that_is_not_a_declaration {
        let texts = [
            "macro_rules! m { ($n:ident) => { static $n: u8 = 0; } }",
            "lazy_static! { static ref A: u8 = 0; }",
            "fn f() {\n    thread_local! { static ref A: u8 = 0; }\n}",
        ];
        to is_reported_with_its_line {
            equal(owned(&[
                "src/example.rs, line 1: a `static` that is not of the form `static NAME:`",
                "src/example.rs, line 1: a `static` that is not of the form `static NAME:`",
                "src/example.rs, line 2: a `static` that is not of the form `static NAME:`",
            ]))
        }

        when it_stands_in_the_body_of_a_test_module {
            let texts = ["#[cfg(test)] mod m { lazy_static! { static ref A: u8 = 0; } }"];
            to is_not_reported { equal(Vec::<String>::new()) }
        }

        when the_text_only_names_the_word {
            let texts = ["fn f(x: &'static str) {}", "static A: u8 = 0;"];
            to is_not_reported { equal(Vec::<String>::new()) }
        }
    }

    expect(statics_outside_in(&texts)) as a_static_in_the_body_of_a_macro {
        let texts = TEXTS_WITH_A_STATIC_IN_THE_BODY_OF_A_MACRO;
        to is_reported_with_its_name_and_line {
            equal(owned(&[
                "src/example.rs, line 1: `A` is declared in the body of a macro",
                "src/example.rs, line 1: `A` is declared in the body of a macro",
                "src/example.rs, line 1: `A` is declared in the body of a macro",
                "src/example.rs, line 1: `A` is declared in the body of a macro",
                "src/example.rs, line 1: `A` is declared in the body of a macro",
                "src/example.rs, line 2: `A` is declared in the body of a macro",
                "src/example.rs, line 1: `A` is declared in the body of a macro",
                "src/example.rs, line 1: `B` is declared in the body of a macro",
            ]))
        }

        when it_stands_in_the_body_of_a_test_module {
            let texts = [
                "#[cfg(test)] mod m { m! { static A: u8 = 0; } }",
                "#[cfg(test)] mod m { #[m(static A: u8 = 0;)] fn f() {} }",
                "#[cfg(test)] mod m { #[cfg_attr(unix, m(static A: u8 = 0;))] fn f() {} }",
            ];
            to is_not_reported { equal(Vec::<String>::new()) }
        }

        // A macro may drop the attribute of a module in its input.
        when it_stands_in_a_test_module_in_that_body {
            let texts = TEXTS_WITH_A_TEST_MODULE_IN_THE_INPUT_OF_A_MACRO;
            to is_reported_with_its_name_and_line {
                equal(vec![
                    "src/example.rs, line 1: `A` is declared in the body of a macro".to_owned();
                    6
                ])
            }
        }
    }

    expect(statics_outside_in(&texts)) as the_name_thread_local_outside_a_call {
        let texts = [
            "use std::thread_local as local;",
            "use other::thread_local;",
            "macro_rules! thread_local { () => {} }",
        ];
        to is_reported_with_its_line {
            equal(owned(&[
                "src/example.rs, line 1: the name `thread_local` outside a call",
                "src/example.rs, line 1: the name `thread_local` outside a call",
                "src/example.rs, line 1: the name `thread_local` outside a call",
            ]))
        }

        when it_is_a_call {
            let texts = [
                "thread_local! { static A: u8 = 0; }",
                "std::thread_local! { static A: u8 = 0; }",
            ];
            to is_not_reported { equal(Vec::<String>::new()) }
        }

        when it_stands_in_the_body_of_a_test_module {
            let texts = ["#[cfg(test)] mod m { use std::thread_local as local; }"];
            to is_not_reported { equal(Vec::<String>::new()) }
        }
    }

    expect(statics_outside_in(&texts)) as a_raw_identifier {
        let texts = [
            "use other::r#thread_local;",
            "macro_rules! r#thread_local { () => {} }",
            "#[r#path = \"x.rs\"] mod a;",
            "#[r#cfg_attr(unix, path = \"x.rs\")] mod a;",
            "#[r#cfg(test)] mod m {}",
            "fn f() {\n    r#include!(\"x.rs\");\n}",
            "struct S { r#type: u8 }",
            "fn r#static() {}",
        ];
        to is_reported_with_its_line {
            equal(owned(&[
                "src/example.rs, line 1: the raw identifier `r#thread_local`",
                "src/example.rs, line 1: the raw identifier `r#thread_local`",
                "src/example.rs, line 1: the raw identifier `r#path`",
                "src/example.rs, line 1: the raw identifier `r#cfg_attr`",
                "src/example.rs, line 1: the raw identifier `r#cfg`",
                "src/example.rs, line 2: the raw identifier `r#include`",
                "src/example.rs, line 1: the raw identifier `r#type`",
                "src/example.rs, line 1: the raw identifier `r#static`",
            ]))
        }

        when it_names_the_macro_of_a_call {
            let texts = [
                "r#thread_local! { static A: u8 = 0; }",
                "r#std::thread_local! { static A: u8 = 0; }",
            ];
            to is_reported_beside_the_static_of_the_call {
                equal(owned(&[
                    "src/example.rs, line 1: the raw identifier `r#thread_local`",
                    "src/example.rs, line 1: `A` is declared in the body of a macro",
                    "src/example.rs, line 1: the raw identifier `r#std`",
                    "src/example.rs, line 1: `A` is declared in the body of a macro",
                ]))
            }
        }

        when it_stands_in_the_body_of_a_test_module {
            let texts = ["#[cfg(test)] mod m { use other::r#thread_local; struct S { r#type: u8 } }"];
            to is_not_reported { equal(Vec::<String>::new()) }
        }
    }

    expect(statics_outside_in(&texts)) as a_module_file_declared_inside_an_item {
        let texts = [
            "mod a { mod b; }",
            "fn f() { mod b; }",
            "m! { mod b; }",
            "mod m { #![cfg(test)] mod b; }",
            "macro_rules! m { ($n:ident) => { mod $n; } }",
        ];
        to is_reported_with_its_line {
            equal(owned(&[
                "src/example.rs, line 1: module `b` declared inside an item",
                "src/example.rs, line 1: module `b` declared inside an item",
                "src/example.rs, line 1: module `b` declared inside an item",
                "src/example.rs, line 1: module `b` declared inside an item",
                "src/example.rs, line 1: a `mod` that is not of the form `mod NAME { .. }`",
            ]))
        }

        when it_stands_in_the_body_of_a_test_module {
            let texts = [
                "#[cfg(test)] mod a { mod b; }",
                "#[cfg(all(test, unix))] mod a { fn f() { mod b; } }",
            ];
            to is_not_reported { equal(Vec::<String>::new()) }
        }

        when it_stands_at_the_top_of_the_file {
            let texts = ["mod a;"];
            to is_not_reported { equal(Vec::<String>::new()) }
        }

        when the_module_is_written_inline {
            let texts = ["mod a { mod b { fn f() {} } }"];
            to is_not_reported { equal(Vec::<String>::new()) }
        }
    }

    expect(production_files(reader(set))) as the_files_that_an_application_is_built_from {
        let set: &[(&str, &str)] = &[("src/lib.rs", "")];

        to are_the_crate_root {
            equal(Reach { files: owned(&["src/lib.rs"]), outside: Vec::new() })
        }

        when a_module_has_a_file_of_its_name {
            let set: &[(&str, &str)] = &[("src/lib.rs", "mod a;"), ("src/a.rs", "")];
            to are_the_crate_root_and_that_file {
                equal(Reach { files: owned(&["src/lib.rs", "src/a.rs"]), outside: Vec::new() })
            }

            when that_file_declares_a_module {
                let set: &[(&str, &str)] = &[
                    ("src/lib.rs", "mod a;"),
                    ("src/a.rs", "mod b;"),
                    ("src/a/b.rs", ""),
                    ("src/b.rs", ""),
                ];
                to are_read_from_the_directory_of_its_name {
                    equal(Reach {
                        files: owned(&["src/lib.rs", "src/a.rs", "src/a/b.rs"]),
                        outside: Vec::new(),
                    })
                }

                when the_module_has_a_directory {
                    let set: &[(&str, &str)] = &[
                        ("src/lib.rs", "mod a;"),
                        ("src/a.rs", "mod b;"),
                        ("src/a/b/mod.rs", ""),
                        ("src/b.rs", ""),
                    ];
                    to are_read_from_its_directory_file {
                        equal(Reach {
                            files: owned(&["src/lib.rs", "src/a.rs", "src/a/b/mod.rs"]),
                            outside: Vec::new(),
                        })
                    }
                }
            }
        }

        when a_module_has_a_directory_of_its_name {
            let set: &[(&str, &str)] = &[("src/lib.rs", "mod a;"), ("src/a/mod.rs", "")];
            to are_the_crate_root_and_its_directory_file {
                equal(Reach { files: owned(&["src/lib.rs", "src/a/mod.rs"]), outside: Vec::new() })
            }

            when its_directory_file_declares_a_module {
                let set: &[(&str, &str)] = &[
                    ("src/lib.rs", "mod a;"),
                    ("src/a/mod.rs", "mod b;"),
                    ("src/a/b.rs", ""),
                ];
                to are_read_from_that_directory {
                    equal(Reach {
                        files: owned(&["src/lib.rs", "src/a/mod.rs", "src/a/b.rs"]),
                        outside: Vec::new(),
                    })
                }
            }
        }

        when a_module_is_written_inline {
            let set: &[(&str, &str)] = &[("src/lib.rs", "mod a { fn f() {} }"), ("src/a.rs", "")];
            to are_the_crate_root {
                equal(Reach { files: owned(&["src/lib.rs"]), outside: Vec::new() })
            }
        }

        when its_declaration_holds_in_some_applications {
            let set: &[(&str, &str)] = &[
                (
                    "src/lib.rs",
                    "#[cfg(unix)] mod a;\n#[cfg(not(test))] mod b;\n#[cfg(any(test, unix))] mod c;\n#[cfg_attr(test, allow(dead_code))] mod d;\n#[cfg_attr(test, path = \"x.rs\")] mod e;",
                ),
                ("src/a.rs", ""),
                ("src/b.rs", ""),
                ("src/c.rs", ""),
                ("src/d.rs", ""),
                ("src/e.rs", ""),
                ("src/x.rs", ""),
            ];
            to are_read {
                equal(Reach {
                    files: owned(&["src/lib.rs", "src/a.rs", "src/b.rs", "src/c.rs", "src/d.rs", "src/e.rs"]),
                    outside: Vec::new(),
                })
            }
        }

        when its_declaration_holds_in_no_application {
            let set: &[(&str, &str)] = &[
                (
                    "src/lib.rs",
                    "#[cfg(test)] mod a;\n#[cfg(doctest)] mod b;\n#[cfg(all(test, unix))] #[path = \"x.rs\"] mod c;\n#[cfg(test)] #[cfg_attr(unix, path = \"x.rs\")] mod d;",
                ),
                ("src/a.rs", "mod z;"),
                ("src/a/z.rs", ""),
                ("src/b.rs", ""),
                ("src/x.rs", ""),
                ("src/d.rs", ""),
            ];
            to are_not_read_with_the_modules_they_declare {
                equal(Reach { files: owned(&["src/lib.rs"]), outside: Vec::new() })
            }
        }

        when the_file_excludes_itself {
            let set: &[(&str, &str)] = &[
                ("src/lib.rs", "mod a;"),
                ("src/a.rs", "#![cfg(test)]\nmod b;"),
                ("src/a/b.rs", ""),
            ];
            to are_the_crate_root {
                equal(Reach { files: owned(&["src/lib.rs"]), outside: Vec::new() })
            }
        }

        when no_declaration_reaches_a_file {
            let set: &[(&str, &str)] = &[("src/lib.rs", "mod a;"), ("src/a.rs", ""), ("src/z.rs", "")];
            to are_the_files_that_are_declared {
                equal(Reach { files: owned(&["src/lib.rs", "src/a.rs"]), outside: Vec::new() })
            }
        }

        when a_declared_file_is_absent {
            let set: &[(&str, &str)] = &[("src/lib.rs", "\nmod a;")];
            to reports_the_module {
                equal(Reach {
                    files: owned(&["src/lib.rs"]),
                    outside: owned(&["src/lib.rs, line 2: module `a` has no file"]),
                })
            }
        }

        when a_declaration_built_into_an_application_names_its_file_by_a_path_attribute {
            let set: &[(&str, &str)] = &[("src/lib.rs", "#[path = \"x.rs\"] mod a;"), ("src/x.rs", "")];
            to reports_the_module {
                equal(Reach {
                    files: owned(&["src/lib.rs"]),
                    outside: owned(&["src/lib.rs, line 1: module `a` with a `path` attribute"]),
                })
            }
        }

        when a_declaration_built_into_an_application_carries_a_conditional_attribute {
            let set: &[(&str, &str)] = &[
                (
                    "src/lib.rs",
                    "#[cfg_attr(unix, path = \"imp.rs\")] mod a;\n#[cfg_attr(feature = \"tracing\", cfg_attr(unix, path = \"imp.rs\"))] mod b;\n#[cfg_attr(unix, cfg(test))] mod c;\n#[cfg_attr(unix, allow(dead_code))] mod d;",
                ),
                ("src/a.rs", ""),
                ("src/b.rs", ""),
                ("src/c.rs", ""),
                ("src/d.rs", ""),
                ("src/imp.rs", "static X: u8 = 0;"),
            ];
            to reports_the_module {
                equal(Reach {
                    files: owned(&["src/lib.rs"]),
                    outside: owned(&[
                        "src/lib.rs, line 1: module `a` with a `cfg_attr` attribute that an application applies",
                        "src/lib.rs, line 2: module `b` with a `cfg_attr` attribute that an application applies",
                        "src/lib.rs, line 3: module `c` with a `cfg_attr` attribute that an application applies",
                        "src/lib.rs, line 4: module `d` with a `cfg_attr` attribute that an application applies",
                    ]),
                })
            }
        }
    }

    expect(disagreements(&declared, &rows, reader(set))) as the_table_of_process_wide_state {
        let set: &[(&str, &str)] = &[("tests/fresh.rs", "fn main() { process::fresh(); }")];
        let declared = vec![
            declared_at("src/a.rs", 3, "A", Width::Process),
            declared_at("src/a.rs", 5, "B", Width::Thread),
        ];
        let rows = vec![
            ("src/a.rs", "A", Isolation::Identities),
            ("src/a.rs", "B", Isolation::Thread),
        ];

        to agrees_with_the_declarations { equal(Vec::<String>::new()) }

        when a_declaration_has_no_row {
            let rows = vec![("src/a.rs", "B", Isolation::Thread)];
            to names_the_declaration { equal(owned(&["src/a.rs, line 3: `A` is declared and has no row"])) }
        }

        when a_row_names_no_declaration {
            let declared = vec![declared_at("src/a.rs", 5, "B", Width::Thread)];
            to names_the_row { equal(owned(&["src/a.rs `A` has a row and is not declared"])) }

            when its_name_is_declared_in_another_file {
                let declared = vec![declared_at("src/a.rs", 3, "A", Width::Process)];
                let rows = vec![("src/b.rs", "A", Isolation::Identities)];
                to names_the_declaration_and_the_row {
                    equal(owned(&[
                        "src/a.rs, line 3: `A` is declared and has no row",
                        "src/b.rs `A` has a row and is not declared",
                    ]))
                }
            }
        }

        when a_file_declares_a_name_twice {
            let declared = vec![
                declared_at("src/a.rs", 3, "A", Width::Process),
                declared_at("src/a.rs", 7, "A", Width::Process),
            ];

            when it_has_a_row_for_each {
                let rows = vec![
                    ("src/a.rs", "A", Isolation::Identities),
                    ("src/a.rs", "A", Isolation::Key),
                ];
                to agrees_with_the_declarations { equal(Vec::<String>::new()) }
            }

            when it_has_one_row {
                let rows = vec![("src/a.rs", "A", Isolation::Identities)];
                to names_the_second_declaration {
                    equal(owned(&["src/a.rs, line 7: `A` is declared and has no row"]))
                }
            }
        }

        when a_row_is_repeated {
            let declared = vec![declared_at("src/a.rs", 3, "A", Width::Process)];
            let rows = vec![
                ("src/a.rs", "A", Isolation::Identities),
                ("src/a.rs", "A", Isolation::Identities),
            ];
            to names_the_repeated_row { equal(owned(&["src/a.rs `A` has a row and is not declared"])) }
        }

        when the_unit_of_a_row_meets_the_width_of_its_declaration {
            let declared = vec![
                declared_at("src/a.rs", 1, "THREAD_ON_THREAD", Width::Thread),
                declared_at("src/a.rs", 2, "KEY_ON_PROCESS", Width::Process),
                declared_at("src/a.rs", 3, "IDENTITIES_ON_PROCESS", Width::Process),
                declared_at("src/a.rs", 4, "WAITS_ON_PROCESS", Width::Process),
                declared_at("src/a.rs", 5, "PROCESS_ON_PROCESS", Width::Process),
                declared_at("src/a.rs", 6, "THREAD_ON_PROCESS", Width::Process),
                declared_at("src/a.rs", 7, "KEY_ON_THREAD", Width::Thread),
                declared_at("src/a.rs", 8, "IDENTITIES_ON_THREAD", Width::Thread),
                declared_at("src/a.rs", 9, "WAITS_ON_THREAD", Width::Thread),
                declared_at("src/a.rs", 10, "PROCESS_ON_THREAD", Width::Thread),
            ];
            let rows = vec![
                ("src/a.rs", "THREAD_ON_THREAD", Isolation::Thread),
                ("src/a.rs", "KEY_ON_PROCESS", Isolation::Key),
                ("src/a.rs", "IDENTITIES_ON_PROCESS", Isolation::Identities),
                ("src/a.rs", "WAITS_ON_PROCESS", Isolation::Waits),
                ("src/a.rs", "PROCESS_ON_PROCESS", Isolation::Process("tests/fresh.rs")),
                ("src/a.rs", "THREAD_ON_PROCESS", Isolation::Thread),
                ("src/a.rs", "KEY_ON_THREAD", Isolation::Key),
                ("src/a.rs", "IDENTITIES_ON_THREAD", Isolation::Identities),
                ("src/a.rs", "WAITS_ON_THREAD", Isolation::Waits),
                ("src/a.rs", "PROCESS_ON_THREAD", Isolation::Process("tests/fresh.rs")),
            ];
            to names_each_pair_where_they_disagree {
                equal(owned(&[
                    "src/a.rs, line 6: `THREAD_ON_PROCESS` is one for the process, and its row gives each thread its own",
                    "src/a.rs, line 7: `KEY_ON_THREAD` is one for each thread, and its row says otherwise",
                    "src/a.rs, line 8: `IDENTITIES_ON_THREAD` is one for each thread, and its row says otherwise",
                    "src/a.rs, line 9: `WAITS_ON_THREAD` is one for each thread, and its row says otherwise",
                    "src/a.rs, line 10: `PROCESS_ON_THREAD` is one for each thread, and its row says otherwise",
                ]))
            }
        }

        when a_row_names_a_specification {
            let declared = vec![
                declared_at("src/a.rs", 3, "A", Width::Process),
                declared_at("src/a.rs", 5, "B", Width::Process),
            ];
            // A target that starts fresh processes is the pair
            // PROCESS_ON_PROCESS above.
            when the_path_is_not_a_test_target {
                let set: &[(&str, &str)] = &[
                    ("src/tests/x.rs", "process::fresh(..)"),
                    ("tests/support/process.rs", "process::fresh(..)"),
                ];
                let rows = vec![
                    ("src/a.rs", "A", Isolation::Process("src/tests/x.rs")),
                    ("src/a.rs", "B", Isolation::Process("tests/support/process.rs")),
                ];
                to names_the_path {
                    equal(owned(&[
                        "src/a.rs `A` names src/tests/x.rs, which is not a test target",
                        "src/a.rs `B` names tests/support/process.rs, which is not a test target",
                    ]))
                }
            }

            when the_target_has_no_file {
                let rows = vec![
                    ("src/a.rs", "A", Isolation::Process("tests/gone.rs")),
                    ("src/a.rs", "B", Isolation::Process("tests/fresh.rs")),
                ];
                to names_the_target { equal(owned(&["src/a.rs `A` names tests/gone.rs, which is not a file"])) }
            }

            when the_target_starts_no_fresh_process {
                let set: &[(&str, &str)] = &[
                    ("tests/fresh.rs", "fn main() { process::fresh(); }"),
                    ("tests/shared.rs", "fn main() {}"),
                ];
                let rows = vec![
                    ("src/a.rs", "A", Isolation::Process("tests/shared.rs")),
                    ("src/a.rs", "B", Isolation::Process("tests/fresh.rs")),
                ];
                to names_the_target {
                    equal(owned(&["src/a.rs `A` names tests/shared.rs, which starts no fresh process"]))
                }
            }
        }
    }

    expect(texts_taken_for_no_fresh_process(&texts)) as the_text_of_a_target_that_a_row_names {
        let texts: [&str; 0] = [];

        when it_calls_the_function_that_starts_a_fresh_process {
            let texts = [
                "fn main() { process::fresh(\"r\", \"c\"); }",
                "fn main() { support::process::fresh(\"r\", \"c\"); }",
                "lets_expect! { expect(process::fresh(\"process_role\", case)) as x { to y { equal(1) } } }",
                "fn main() { process :: fresh_within(limit, \"r\", \"c\"); }",
            ];
            to is_taken_for_one_that_starts_fresh_processes { equal(Vec::<&str>::new()) }
        }

        when it_only_names_that_function {
            let texts = [
                "fn main() { let _ = \"process::fresh()\"; }",
                "// process::fresh()\nfn main() {}",
                "/* process::fresh() */ fn main() {}",
                "/// process::fresh()\nfn main() {}",
                "use support::process::fresh;",
                "fn main() { process::freshen(); }",
            ];
            to is_taken_for_one_that_starts_none {
                equal(vec![
                    "fn main() { let _ = \"process::fresh()\"; }",
                    "// process::fresh()\nfn main() {}",
                    "/* process::fresh() */ fn main() {}",
                    "/// process::fresh()\nfn main() {}",
                    "use support::process::fresh;",
                    "fn main() { process::freshen(); }",
                ])
            }
        }
    }

    // For a contributor who reviews the form of production code: each place
    // outside the body of a test module where a source sets code apart for
    // test builds is named with its line, unless the code is a module, an
    // import or a statement that is only a call of `crate::checkpoint`.
    expect(test_only_code_in(&texts)) as code_that_a_source_sets_apart_for_test_builds {
        let texts = [
            "#[cfg(test)] fn f() {}",
            "#[cfg(all(test, unix))]\npub(crate) async fn f() {}",
            "#[cfg(doctest)] pub struct S;",
            "#[cfg(test)] #[derive(Debug)] pub(super) struct S { a: u8 }",
            "#[derive(Debug)] #[cfg(test)] struct S;",
            "#[cfg(test)] #[cfg(unix)] fn f() {}",
            "#[cfg(test)]\nimpl\n    From<&str>\n    for S {}",
            "#[cfg(test)] fn with<R>(a: R) {}",
            "#[cfg(test)] impl<A, B> T for S {}",
            "#[cfg(test)] const A: bool = true;",
            "struct S { #[cfg(test)] a: u8, b: u8 }",
            "enum E { A, #[cfg(test)] B }",
            "fn f() { #[cfg(test)] let a = g(); }",
            "fn f() { #[cfg(test)] hooks::record(1); }",
            "fn f() { S { #[cfg(test)] a: A::new(), b } }",
            "#[cfg(test)] m! { }",
            "fn f() {\n    #[cfg(test)]\n    { g(); }\n}",
            "fn f() { #[cfg(test)] module::record(); }",
            "fn f() { #[cfg(test)] used::x(); }",
            "fn f() { #[cfg(test)] checkpoint::blocking(a)?; }",
            "fn f() { #[cfg(test)] crate::checkpoints::x(); }",
            "fn f() { #[cfg(test)] crate::a::checkpoint::x(); }",
            "fn f() { #[cfg(test)] let _ = crate::checkpoint::blocking(a); }",
            "fn f() { #[cfg(test)] if let Some(a) = b { crate::checkpoint::observed(a); } }",
            "#[cfg(test)] fn read_page() -> u8 { read_paired() }",
        ];

        to is_named_with_its_line {
            equal(owned(&[
                "line 1: `fn f`",
                "line 2: `async fn f`",
                "line 1: `struct S`",
                "line 1: `struct S`",
                "line 1: `struct S`",
                "line 1: `fn f`",
                "line 2: `impl From<&str> for S`",
                "line 1: `fn with<R>`",
                "line 1: `impl<A`",
                "line 1: `const A: bool`",
                "line 1: `a: u8`",
                "line 1: `B`",
                "line 1: `let a`",
                "line 1: `hooks::record`",
                "line 1: `a: A::new`",
                "line 1: `m!`",
                "line 2: ``",
                "line 1: `module::record`",
                "line 1: `used::x`",
                "line 1: `checkpoint::blocking`",
                "line 1: `crate::checkpoints::x`",
                "line 1: `crate::a::checkpoint::x`",
                "line 1: `let _`",
                "line 1: `if let Some`",
                "line 1: `fn read_page`",
            ]))
        }

        when it_carries_two_attributes_of_test_builds {
            let texts = [
                "#[cfg(test)] #[cfg(all(test, unix))] fn f() {}",
                "#[cfg(test)]\n#[cfg(doctest)]\nstruct S;",
            ];
            to is_named_once_for_each_attribute {
                equal(owned(&["line 1: `fn f`, line 1: `fn f`", "line 3: `struct S`, line 3: `struct S`"]))
            }
        }

        when it_is_a_module {
            let texts = [
                "#[cfg(test)] mod specs;",
                "#[cfg(test)] pub(crate) mod m { fn f() {} }",
                "#[cfg(test)] #[allow(dead_code)] mod specs;",
                "#[cfg(all(test, unix))] mod b;",
            ];
            to is_not_named { equal(vec![String::new(); 4]) }
        }

        when it_is_an_import {
            let texts = [
                "#[cfg(test)] use crate::checkpoint::{Key, Observed};",
                "#[cfg(test)] pub(crate) use reply::Idle;",
                "fn f() { #[cfg(test)] use a::B; }",
            ];
            to is_not_named { equal(vec![String::new(); 3]) }
        }

        when it_is_a_call_of_the_checkpoint_module {
            let texts = [
                "fn f() { #[cfg(test)] crate::checkpoint::blocking(A, b)?; }",
                "async fn f() { #[cfg(test)] crate::checkpoint::suspended(A, b).await; }",
                "fn f() {\n    #[cfg(test)]\n    crate::checkpoint::noted(\n        A,\n        b,\n    );\n}",
                "async fn f() { #[cfg(test)] crate::checkpoint::suspended(A, b).await?; }",
            ];
            to is_not_named { equal(vec![String::new(); 4]) }

            when the_statement_holds_more_than_the_call {
                let texts = [
                    "fn f() { #[cfg(test)] crate::checkpoint::blocking(A, b).and(Err::<(), _>(e))?; }",
                    "fn f() { #[cfg(test)] crate::checkpoint::blocking(A, b).map_err(E::from)?; }",
                    "fn f() { #[cfg(test)] crate::checkpoint::observed(A, b) || g(); }",
                    "fn f() { #[cfg(test)] crate::checkpoint::STEPS.push(a); }",
                ];
                to is_named_with_its_line {
                    equal(owned(&[
                        "line 1: `crate::checkpoint::blocking`",
                        "line 1: `crate::checkpoint::blocking`",
                        "line 1: `crate::checkpoint::observed`",
                        "line 1: `crate::checkpoint::STEPS.push`",
                    ]))
                }
            }
        }

        // The form is not read; the rule on conditional attributes answers
        // for these predicates.
        when the_predicate_holds_in_a_production_build {
            let texts = [
                "#[cfg(unix)] fn f() {}",
                "#[cfg(feature = \"x\")] fn f() {}",
                "#[cfg(not(test))] fn f() {}",
                "#[cfg(any(test, unix))] fn f() {}",
                "fn f() { #[cfg(debug_assertions)] g(); }",
                "#[cfg(not(test))] mod m;",
            ];
            to is_not_named { equal(vec![String::new(); 6]) }
        }

        when it_stands_in_the_body_of_a_test_module {
            let texts = [
                "#[cfg(test)] mod m { #[cfg(test)] fn f() {} #[cfg(all(test, unix))] fn g() { #[cfg(test)] let a = 1; } }",
                "#[cfg(test)] mod m { fn f() -> bool { cfg!(test) } }",
                "#[cfg(all(test, unix))] mod m { #[cfg_attr(test, derive(Debug))] struct S; mod n { #![cfg(test)] } }",
                "#[cfg(test)] mod m { m! { #[cfg(test)] fn f() {} } }",
            ];
            to is_not_named { equal(vec![String::new(); 4]) }
        }

        when it_follows_a_test_module {
            let texts = [
                "#[cfg(test)] mod m { fn g() {} }\n#[cfg(test)] fn f() {}",
                "#[cfg(test)] mod specs;\n#[cfg(test)] use a::B;\n#[cfg(test)] fn f() {}",
                "fn h() { #[cfg(test)] crate::checkpoint::noted(A, b); #[cfg(test)] hooks::x(); }",
            ];
            to is_named_with_its_line {
                equal(owned(&["line 2: `fn f`", "line 3: `fn f`", "line 1: `hooks::x`"]))
            }
        }

        when it_stands_inside_an_item_compiled_only_for_tests {
            let texts = [
                "#[cfg(test)] impl S { #[cfg(test)] fn f() {} }",
                "#[cfg(test)] fn f() -> bool { cfg!(test) }",
                "mod m { #![cfg(test)] #[cfg(test)] fn f() {} }",
            ];
            to is_named_with_its_line {
                equal(owned(&[
                    "line 1: `impl S`, line 1: `fn f`",
                    "line 1: `fn f`, line 1: `cfg!(test)`",
                    "line 1: `#![cfg(test)]`, line 1: `fn f`",
                ]))
            }
        }

        // The body of a module in the input of a macro is not test code.
        when it_stands_in_the_input_of_a_macro {
            let texts = [
                "macro_rules! m { ($name:ident) => { #[cfg(test)] impl $name {} }; }",
                "m! { #[cfg(test)] fn f() {} }",
                "m! { #[cfg(test)] mod t { #[cfg(test)] fn f() {} } }",
                "#[m(#[cfg(test)] fn g() {})] fn f() {}",
                "m! { if cfg!(test) { a } }",
                "m! { #[cfg_attr(test, derive(Debug))] struct S; }",
                "m! { #[cfg(test)] }",
            ];
            to is_named_with_its_line {
                equal(owned(&[
                    "line 1: `impl $name`",
                    "line 1: `fn f`",
                    "line 1: `fn f`",
                    "line 1: `fn g`",
                    "line 1: `cfg!(test)`",
                    "line 1: `cfg_attr(test, derive(Debug))`",
                    "line 1: ``",
                ]))
            }
        }

        when it_is_applied_by_cfg_attr {
            let texts = [
                "#[cfg_attr(test, derive(Debug))] struct S;",
                "#[cfg_attr(all(test, unix), allow(dead_code))] fn f() {}",
                "#![cfg_attr(test, allow(unused))]",
                "#[cfg_attr(test, cfg(test))] fn f() {}",
            ];
            to is_named_with_its_line {
                equal(owned(&[
                    "line 1: `cfg_attr(test, derive(Debug))`",
                    "line 1: `cfg_attr(all(test, unix), allow(dead_code))`",
                    "line 1: `cfg_attr(test, allow(unused))`",
                    "line 1: `cfg_attr(test, cfg(test))`",
                ]))
            }

            when the_predicate_holds_in_a_production_build {
                // `cfg(test)` of the last is an argument of another
                // attribute, which the `cfg_attr` applies.
                let texts = [
                    "#[cfg_attr(feature = \"x\", derive(Debug))] struct S;",
                    "#[cfg_attr(not(test), inline)] fn f() {}",
                    "#[cfg_attr(unix, cfg(windows))] fn f() {}",
                    "#[cfg_attr(unix, m(cfg(test)))] fn f() {}",
                ];
                to is_not_named { equal(vec![String::new(); 4]) }

                when it_applies_a_cfg_that_holds_only_in_test_builds {
                    let texts = [
                        "#[cfg_attr(unix, cfg(test))] fn f() {}",
                        "#[cfg_attr(unix, cfg_attr(test, derive(Debug)))] struct S;",
                        "#[cfg_attr(feature = \"tracing\", derive(Debug), cfg(all(test, unix)))] struct S;",
                        "#[cfg_attr(unix, cfg(test))] mod specs;",
                    ];
                    to is_named_with_its_line {
                        equal(owned(&[
                            "line 1: `cfg_attr(unix, cfg(test))`",
                            "line 1: `cfg_attr(unix, cfg_attr(test, derive(Debug)))`",
                            "line 1: `cfg_attr(feature = \"tracing\", derive(Debug), cfg(all(test, unix)))`",
                            "line 1: `cfg_attr(unix, cfg(test))`",
                        ]))
                    }
                }
            }
        }

        when it_is_a_call_of_cfg {
            let texts = [
                "fn f() -> bool { cfg!(test) }",
                "fn f() {\n    if cfg!(not(test)) { g() }\n}",
                "fn f() -> bool { cfg!(any(test, unix)) }",
                "fn f() -> bool { cfg!(all(test, unix)) }",
                "fn f() -> bool { cfg!(doctest) }",
                "fn f() -> bool { cfg!(all(test, true)) }",
            ];
            to is_named_with_its_line {
                equal(owned(&[
                    "line 1: `cfg!(test)`",
                    "line 2: `cfg!(not(test))`",
                    "line 1: `cfg!(any(test, unix))`",
                    "line 1: `cfg!(all(test, unix))`",
                    "line 1: `cfg!(doctest)`",
                    "line 1: `cfg!(all(test, true))`",
                ]))
            }

            // `feature = "test"` is a value and `testing` another atom.
            when the_predicate_does_not_name_test_builds {
                let texts = [
                    "fn f() -> bool { cfg!(feature = \"x\") }",
                    "fn f() -> bool { cfg!(unix) }",
                    "fn f() -> bool { cfg!(debug_assertions) }",
                    "fn f() -> bool { cfg!(feature = \"test\") }",
                    "fn f() -> bool { cfg!(testing) }",
                    "fn f() -> bool { cfg!(all(unix, true)) }",
                ];
                to is_not_named { equal(vec![String::new(); 6]) }
            }
        }

        when it_is_an_inner_attribute {
            // The last stands at the top of a file, which the table of this
            // crate does not read.
            let texts = [
                "mod m { #![cfg(test)] fn f() {} }",
                "fn f() { #![cfg(all(test, unix))] }",
                "#![cfg(test)]\nfn f() {}",
            ];
            to is_named_with_its_line {
                equal(owned(&[
                    "line 1: `#![cfg(test)]`",
                    "line 1: `#![cfg(all(test, unix))]`",
                    "line 1: `#![cfg(test)]`",
                ]))
            }

            when the_predicate_holds_in_a_production_build {
                let texts = ["mod m { #![cfg(unix)] }", "mod m { #![cfg(not(test))] }"];
                to is_not_named { equal(vec![String::new(); 2]) }
            }
        }
    }

    expect(unlisted(&found, &rows)) as the_table_of_code_set_apart_for_test_builds {
        let found = vec![found_at("src/a.rs", 3, "fn f"), found_at("src/a.rs", 5, "let a")];
        let rows = vec![("src/a.rs", "fn f"), ("src/a.rs", "let a")];

        to agrees_with_the_sources { equal(Vec::<String>::new()) }

        when a_form_has_no_row {
            let rows = vec![("src/a.rs", "let a")];
            to names_the_form {
                equal(owned(&["src/a.rs, line 3: `fn f` is conditional on test builds and has no row"]))
            }
        }

        when a_row_names_no_form {
            let found = vec![found_at("src/a.rs", 5, "let a")];
            to names_the_row { equal(owned(&["src/a.rs `fn f` has a row and is not found"])) }

            when its_head_is_found_in_another_file {
                let found = vec![found_at("src/a.rs", 3, "fn f")];
                let rows = vec![("src/b.rs", "fn f")];
                to names_the_form_and_the_row {
                    equal(owned(&[
                        "src/a.rs, line 3: `fn f` is conditional on test builds and has no row",
                        "src/b.rs `fn f` has a row and is not found",
                    ]))
                }
            }
        }

        when a_file_has_a_head_twice {
            let found = vec![found_at("src/a.rs", 3, "fn f"), found_at("src/a.rs", 7, "fn f")];

            when it_has_a_row_for_each {
                let rows = vec![("src/a.rs", "fn f"), ("src/a.rs", "fn f")];
                to agrees_with_the_sources { equal(Vec::<String>::new()) }
            }

            when it_has_one_row {
                let rows = vec![("src/a.rs", "fn f")];
                to names_the_second_form {
                    equal(owned(&["src/a.rs, line 7: `fn f` is conditional on test builds and has no row"]))
                }
            }
        }

        when a_row_is_repeated {
            let found = vec![found_at("src/a.rs", 3, "fn f")];
            let rows = vec![("src/a.rs", "fn f"), ("src/a.rs", "fn f")];
            to names_the_repeated_row { equal(owned(&["src/a.rs `fn f` has a row and is not found"])) }
        }
    }

    // For the same contributor: every such place in the production files of
    // src/ has a row of TEST_ONLY, and every row its place.
    expect(test_only_code_of_this_crate()) as the_code_that_this_crate_sets_apart_for_test_builds {
        to is_a_module_an_import_a_checkpoint_call_or_a_row_of_the_table { equal(Vec::<String>::new()) }
    }
}
