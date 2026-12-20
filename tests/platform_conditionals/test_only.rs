//! The code that a source sets apart for test builds outside the body of a
//! test module, and the disagreements of a table of it with the sources.

use super::state::is_punct;
use super::{
    NON_PRODUCTION_ATOMS, cfg_attr_arguments, excludes_production, is_test_cfg, item_start,
};
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use syn::Meta;

/// A place outside the body of a test module where a source sets code apart
/// for test builds and the code is not a module, an import or a statement
/// that is only a call of `crate::checkpoint`.
#[derive(Clone, Debug)]
pub(super) struct Found {
    pub(super) file: String,
    pub(super) line: usize,
    /// The head of the form as written, each run of whitespace made one
    /// space.
    pub(super) head: String,
}

/// Each place of the production files of src/ that [`Found`] describes, as
/// `(<file>, <head>)`; a head found twice in a file has two rows. A row is a
/// debt rather than a permission: the change that removes a form removes its
/// row. No row names a `cfg!` call, a `cfg_attr` or an inner `cfg`, and a
/// new one needs its reason in review.
pub(super) const TEST_ONLY: &[(&str, &str)] = &[
    // Test compositions that stand in for a production entry.
    ("src/static_routes.rs", "fn read_page"),
    ("src/static_routes.rs", "fn read_page_at"),
    ("src/static_routes/policy.rs", "async fn wait_for_render"),
    ("src/static_routes/storage.rs", "fn generation"),
    ("src/static_routes/storage.rs", "fn version"),
    // Accessors, constructors and types that the specifications of the
    // module call.
    ("src/entry.rs", "impl $name"),
    ("src/entry.rs", "enumerated!"),
    ("src/entry.rs", "impl Refusal"),
    ("src/entry.rs", "impl RefusalKind"),
    ("src/fs_boundary.rs", "impl SiteRoot"),
    ("src/fs_boundary.rs", "fn existing_prefix"),
    ("src/fs_boundary.rs", "impl Opened"),
    ("src/fs_boundary.rs", "fn open_regular"),
    ("src/path.rs", "impl From<&str> for ArtifactPath"),
    (
        "src/platform.rs",
        "const SEARCHES_WITHOUT_READ_PERMISSION: bool",
    ),
    (
        "src/platform.rs",
        "const SEARCHES_WITHOUT_READ_PERMISSION: bool",
    ),
    ("src/platform.rs", "fn object_of"),
    ("src/platform.rs", "fn object_of"),
    ("src/platform.rs", "impl Listings"),
    ("src/platform.rs", "enum KeptState"),
    (
        "src/representation.rs",
        "impl std::ops::Deref for Representation",
    ),
    (
        "src/representation.rs",
        "impl std::ops::DerefMut for Representation",
    ),
    ("src/representation.rs", "impl Representation"),
    ("src/request.rs", "impl Request"),
    ("src/request.rs", "impl RequestScope"),
    ("src/response.rs", "impl PageBody"),
    ("src/server_fn/handlers.rs", "impl ChainOutput"),
    ("src/server_fn/response.rs", "fn with<R>"),
    ("src/server_fn/websocket.rs", "fn deferred"),
    ("src/server_fn/websocket.rs", "fn has_a_channel"),
    ("src/static_routes.rs", "fn len"),
    ("src/static_routes/policy.rs", "fn units_in_use"),
    ("src/static_routes/policy.rs", "fn renders_in_use"),
    ("src/static_routes/policy.rs", "fn work_pools"),
    ("src/static_routes/policy.rs", "fn acquire_one"),
    ("src/static_routes/storage.rs", "fn dir"),
    ("src/static_routes/storage.rs", "fn control_file"),
    ("src/static_routes/work.rs", "fn is_held"),
    ("src/static_routes/work.rs", "fn records"),
    ("src/static_routes/work.rs", "fn reachable"),
    ("src/static_routes/work.rs", "struct WorkSnapshot"),
    ("src/static_routes/work.rs", "struct Works"),
    ("src/static_routes/work.rs", "struct OpenWork"),
    ("src/static_routes/work.rs", "impl Works"),
    ("src/static_routes/work.rs", "impl StaticRuntime"),
    ("src/static_routes/work.rs", "impl StaticRuntime"),
    // Statements and helpers beside a call of `crate::checkpoint`: the key
    // of the step, its condition, the handling of its error.
    ("src/files.rs", "crate::checkpoint::blocking"),
    ("src/files.rs", "if let Err"),
    ("src/fs_boundary.rs", "fn key"),
    ("src/fs_boundary.rs", "if let Some"),
    ("src/fs_boundary.rs", "if let Some"),
    ("src/platform.rs", "if matches!"),
    ("src/platform.rs", "if let Some"),
    ("src/static_routes.rs", "let object"),
    ("src/static_routes.rs", "if let Some"),
    ("src/static_routes.rs", "if let Some"),
    ("src/static_routes.rs", "let names"),
    ("src/static_routes.rs", "fn object"),
    ("src/static_routes.rs", "let admitted_at"),
    ("src/static_routes.rs", "let file_path"),
    ("src/static_routes/policy.rs", "crate::checkpoint::blocking"),
    ("src/static_routes/policy.rs", "let _"),
    ("src/static_routes/storage.rs", "if let Anchor::Ambient"),
    ("src/static_routes/storage.rs", "inventory_step"),
    ("src/static_routes/storage.rs", "inventory_step"),
    ("src/static_routes/storage.rs", "inventory_step"),
    ("src/static_routes/storage.rs", "fn inventory_step"),
    // Insertions that do not go through `crate::checkpoint`: a journal,
    // waits, counters.
    ("src/owner.rs", "journal::record"),
    ("src/routes/walk_gate.rs", "waits::waiting"),
    ("src/routes/walk_gate.rs", "waits::waiting"),
    ("src/routes/walk_gate.rs", "let _waiting"),
    (
        "src/static_routes.rs",
        "started: std::sync::atomic::AtomicUsize",
    ),
    (
        "src/static_routes.rs",
        "transitions: Mutex<Vec<std::task::Waker>>",
    ),
    (
        "src/static_routes.rs",
        "tasks: std::sync::atomic::AtomicUsize",
    ),
    ("src/static_routes/work.rs", "_stepping: specs::Stepping"),
    (
        "src/static_routes/work.rs",
        "_stepping: specs::Stepping::enter",
    ),
    ("src/static_routes/work.rs", "self.runtime.transitioned"),
    ("src/static_routes/work.rs", "self.transitioned"),
    ("src/static_routes/work.rs", "let task"),
    ("src/static_routes/work.rs", "let task"),
    ("src/static_routes/work.rs", "struct CountedTask"),
    ("src/static_routes/work.rs", "impl CountedTask"),
    ("src/static_routes/work.rs", "impl Future for CountedTask"),
    ("src/static_routes/work.rs", "struct TaskCounted"),
    ("src/static_routes/work.rs", "impl Drop for TaskCounted"),
    ("src/static_routes/work.rs", "self.started.fetch_add"),
    // Carriers of documentation tests.
    ("src/render.rs", "struct ResponseFutureSend"),
    ("src/server_fn/mod.rs", "struct ExecutorConstruction"),
    ("src/static_routes.rs", "struct GenerationOutcome"),
    ("src/static_routes.rs", "struct GenerationFuture"),
    ("src/static_routes.rs", "struct PolicyBinding"),
    (
        "src/static_routes/policy.rs",
        "struct PolicyErrorConversions",
    ),
];

/// The form that the attribute at `trees[hash]` sets apart for test builds:
/// `#` or `#!`, then the bracketed group at `trees[group]`.
pub(super) fn of_attribute(
    file: &str,
    trees: &[TokenTree],
    hash: usize,
    group: usize,
) -> Option<Found> {
    let TokenTree::Group(brackets) = &trees[group] else {
        return None;
    };
    let inner = group == hash + 2;
    let line = trees[hash].span().start().line;
    let content: Vec<TokenTree> = brackets.stream().into_iter().collect();
    if is_test_cfg(&content) {
        if inner {
            return Some(found(file, line, &trees[hash..=group]));
        }
        let code = &trees[item_start(trees, group + 1)..];
        if is_common(code) {
            return None;
        }
        let head = head(code);
        let line = head.first().map_or(line, |first| first.span().start().line);
        return Some(found(file, line, head));
    }
    match content.as_slice() {
        [TokenTree::Ident(name), TokenTree::Group(arguments)]
            if name == "cfg_attr"
                && arguments.delimiter() == Delimiter::Parenthesis
                && applies_to_test_builds(arguments.stream()) =>
        {
            Some(found(file, line, &content))
        }
        _ => None,
    }
}

/// The form of the `cfg!` call whose name is at `trees[name]`, when its
/// predicate names `test` or `doctest`.
pub(super) fn of_call(file: &str, trees: &[TokenTree], name: usize) -> Option<Found> {
    let TokenTree::Group(arguments) = &trees[name + 2] else {
        return None;
    };
    names_a_test_build(arguments.stream()).then(|| {
        found(
            file,
            trees[name].span().start().line,
            &trees[name..=name + 2],
        )
    })
}

fn found(file: &str, line: usize, trees: &[TokenTree]) -> Found {
    Found {
        file: file.to_owned(),
        line,
        head: written(trees),
    }
}

/// The source text from the first of `trees` to the end of the last, each
/// run of whitespace made one space.
fn written(trees: &[TokenTree]) -> String {
    let (Some(first), Some(last)) = (trees.first(), trees.last()) else {
        return String::new();
    };
    let text = first
        .span()
        .join(last.span())
        .and_then(|span| span.source_text())
        .expect("the tokens of a source have its text");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_group(tree: Option<&TokenTree>, delimiter: Delimiter) -> bool {
    matches!(tree, Some(TokenTree::Group(group)) if group.delimiter() == delimiter)
}

/// The head of `code`: the trees before the first group, `;`, `,` or `=`.
fn head(code: &[TokenTree]) -> &[TokenTree] {
    let end = code
        .iter()
        .position(|tree| {
            matches!(tree, TokenTree::Group(_))
                || [';', ',', '=']
                    .iter()
                    .any(|char| is_punct(Some(tree), *char))
        })
        .unwrap_or(code.len());
    &code[..end]
}

fn is_word(tree: Option<&TokenTree>, text: &str) -> bool {
    matches!(tree, Some(TokenTree::Ident(ident)) if ident == text)
}

/// Whether `code` starts a module, an import or a statement that is only a
/// call of `crate::checkpoint`.
fn is_common(code: &[TokenTree]) -> bool {
    is_word(code.first(), "mod") || is_word(code.first(), "use") || is_checkpoint_statement(code)
}

/// Whether `code` starts with `crate::checkpoint::` and [`is_only_a_call`]
/// after it.
fn is_checkpoint_statement(code: &[TokenTree]) -> bool {
    let word = |at: usize, text: &str| is_word(code.get(at), text);
    let separator = |at: usize| is_punct(code.get(at), ':') && is_punct(code.get(at + 1), ':');
    word(0, "crate")
        && separator(1)
        && word(3, "checkpoint")
        && separator(4)
        && is_only_a_call(&code[6..])
}

/// Whether `code` starts with identifiers joined by `::`, a parenthesized
/// group, an optional `.await`, an optional `?` and `;`.
fn is_only_a_call(code: &[TokenTree]) -> bool {
    let mut at = 0;
    loop {
        if !matches!(code.get(at), Some(TokenTree::Ident(_))) {
            return false;
        }
        at += 1;
        if !(is_punct(code.get(at), ':') && is_punct(code.get(at + 1), ':')) {
            break;
        }
        at += 2;
    }
    if !is_group(code.get(at), Delimiter::Parenthesis) {
        return false;
    }
    at += 1;
    if is_punct(code.get(at), '.') && is_word(code.get(at + 1), "await") {
        at += 2;
    }
    if is_punct(code.get(at), '?') {
        at += 1;
    }
    is_punct(code.get(at), ';')
}

/// Whether the arguments of a `cfg_attr` hold only in test builds or apply,
/// at any depth, a `cfg` or `cfg_attr` whose predicate
/// [`excludes_production`].
fn applies_to_test_builds(arguments: TokenStream) -> bool {
    let Ok(arguments) = syn::parse::Parser::parse2(cfg_attr_arguments, arguments) else {
        return false;
    };
    let mut arguments = arguments.into_iter();
    let Some(predicate) = arguments.next() else {
        return false;
    };
    syn::parse2::<Meta>(predicate).is_ok_and(|predicate| excludes_production(&predicate))
        || arguments.any(|attribute| {
            let trees: Vec<TokenTree> = attribute.into_iter().collect();
            is_test_cfg(&trees)
                || matches!(
                    trees.as_slice(),
                    [TokenTree::Ident(name), TokenTree::Group(arguments)]
                        if name == "cfg_attr"
                            && arguments.delimiter() == Delimiter::Parenthesis
                            && applies_to_test_builds(arguments.stream())
                )
        })
}

/// Whether `predicate` has the identifier `test` or `doctest` at any depth.
fn names_a_test_build(predicate: TokenStream) -> bool {
    predicate.into_iter().any(|tree| match tree {
        TokenTree::Ident(ident) => NON_PRODUCTION_ATOMS.iter().any(|atom| ident == *atom),
        TokenTree::Group(group) => names_a_test_build(group.stream()),
        _ => false,
    })
}

/// Each disagreement between `found` and `rows`, as a sentence: the k-th
/// form of a head in a file pairs with the k-th row of that file and head.
pub(super) fn unlisted(found: &[Found], rows: &[(&str, &str)]) -> Vec<String> {
    let mut said = Vec::new();
    let mut paired = vec![false; rows.len()];
    for form in found {
        let row = rows
            .iter()
            .zip(paired.iter_mut())
            .find(|((file, head), paired)| !**paired && *file == form.file && *head == form.head);
        match row {
            Some((_, paired)) => *paired = true,
            None => said.push(format!(
                "{}, line {}: `{}` is conditional on test builds and has no row",
                form.file, form.line, form.head
            )),
        }
    }
    for ((file, head), paired) in rows.iter().zip(paired) {
        if !paired {
            said.push(format!("{file} `{head}` has a row and is not found"));
        }
    }
    said
}
