//! Statements in the text of this repository that the repository can check
//! itself, in four forms, and the requirement of the README quick start
//! ([`quick_start_problems`]). The forms are read in the Markdown of the `.md`
//! files and in the rustdoc of the `.rs` files ([`unknown_paths`]), except
//! the third, which is read in every walked line, and the fourth, which is
//! read in every walked line outside `Cargo.lock`:
//!
//! - the target of a link ([`link_problem`]);
//! - a code span that is a repository path ([`unknown_paths`]);
//! - a file position written with a line number ([`numbered_positions`]);
//! - a version written after the name of a crate
//!   ([`unconfirmed_dependency_versions`]).
//!
//! The workflows under `.github/workflows/` are compared with the manifest
//! ([`unexecuted_declarations`]) and checked for bounded and pinned jobs
//! ([`workflow_problems`]). The targets of the manifest are
//! compared with the files of the package ([`targets_outside_the_package`],
//! which runs `cargo`).
//!
//! [`unexecuted_declarations`] and [`shell_hook_problems`] read `flake.nix`,
//! and the second runs its shell hook in `bash`.
//!
//! The lines of the tracked files under `src/` name no reference adapter
//! ([`reference_adapters_in_the_sources`]). A line names one when, in ASCII
//! lower case and with `-` for `_`, it contains `leptos-actix`, `leptos-axum`,
//! `integrations/actix` or `integrations/axum`, inside a longer word too
//! ([`names_a_reference_adapter`]).
//!
//! The walk ([`tracked_files`], [`walked`]) reads the tracked files of the
//! working tree ([`tracked_paths`]), so the specifications over it need a
//! git checkout.
//!
//! Outside these rules: a path without a line number, written in that
//! Markdown outside a link and a code span, or in a `//` comment or another
//! kind of file; a code span with whitespace, such as a path followed by
//! arguments; a link target that is a URL and does not name this repository;
//! in rustdoc, a link target that is a Rust path, the form of an intra-doc
//! link; a line named in words; a reference adapter named otherwise, such as
//! by the bare `actix` or `axum` or by a name divided between two lines; and
//! the text of a `doc` attribute whose value is not a string literal.

mod support;

use leptos_ntex_unofficial as adapter;

use lets_expect::*;
use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
use pulldown_cmark::{Event, Options, Parser, Tag};
use semver::{Op, Version, VersionReq};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::Command,
};
use support::root::TempRoot;
use yaml_rust2::{Yaml, YamlLoader};

const PACKAGE: &str = env!("CARGO_PKG_NAME");
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

/// The top-level directories whose names begin the code spans that
/// [`unknown_paths`] reads as repository paths. Declared rather than read
/// from the index, so that a span under a directory whose last tracked file
/// is removed is still checked.
const DIRECTORIES: [&str; 8] = [
    ".cargo", ".github", "ci", "examples", "red", "scripts", "src", "tests",
];

/// The extensions of the file positions that [`names_a_position`]
/// recognises. Declared rather than read from the index, so that such a
/// position is still reported after the last tracked file with its extension
/// is removed.
const EXTENSIONS: [&str; 8] = ["lock", "md", "nix", "rs", "sh", "toml", "txt", "yml"];

/// A line of a tracked file.
#[derive(Debug, PartialEq)]
struct Line {
    /// The path of the file, as `git ls-files` lists it.
    path: String,
    /// The number of the line, from 1.
    number: usize,
    text: String,
}

/// A text of a tracked file that [`unknown_paths`] reads as Markdown: a
/// whole `.md` file, or a run of adjacent doc comments of a `.rs` file
/// ([`rustdoc`]).
#[derive(Debug)]
struct Markdown {
    /// The path of the file, as `git ls-files` lists it.
    path: String,
    text: String,
    /// The number, in the file, of each line of `text`.
    lines: Vec<usize>,
    /// Whether `text` is rustdoc.
    rustdoc: bool,
}

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// A `git` command without the `GIT_*` variables of the environment, so that
/// the variables of an enclosing git process do not choose the repository it
/// reads.
fn git() -> Command {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(|name| name.starts_with("GIT_")) {
            command.env_remove(name);
        }
    }
    command
}

/// The tracked files of the working tree `root`: the paths that
/// `git ls-files -z` lists, except those absent from the working tree, for
/// which `std::fs::symlink_metadata` reports `NotFound`. Panics with the
/// error of the command when it fails.
fn tracked_paths(root: &Path) -> Vec<String> {
    let output = git()
        .args(["ls-files", "-z"])
        .current_dir(root)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "`git ls-files` in {}: {}",
        root.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("`git ls-files` lists UTF-8 paths")
        .split('\0')
        .filter(|path| {
            !path.is_empty()
                && !std::fs::symlink_metadata(root.join(path))
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        })
        .map(str::to_string)
        .collect()
}

/// Whether the walk reads the tracked file `path`: every one except this
/// file, whose samples are what the rules report, and the entries under
/// `red/`, whose edits write such samples into a copy of the tree.
fn walked(path: &str) -> bool {
    path != "tests/source_claims.rs" && !path.starts_with("red/")
}

/// The index of the first line of `changelog` that begins a released
/// section, and the version it names: the first heading `## [<name>]` whose
/// `<name>` is not `Unreleased`. Written for a changelog whose first such
/// heading names a semver version; `Err` names that assumption when there is
/// no such heading or its name is not a semver version.
fn first_release(changelog: &str) -> Result<(usize, Version), String> {
    for (index, line) in changelog.lines().enumerate() {
        let Some(heading) = line.strip_prefix("## [") else {
            continue;
        };
        let name = heading.split(']').next().unwrap_or_default();
        if name == "Unreleased" {
            continue;
        }
        return Version::parse(name)
            .map(|version| (index, version))
            .map_err(|_| {
                format!(
                    "CHANGELOG.md: the rule assumes `## [Unreleased]` and `## [<version>]` \
                 headings; revisit it for `{line}`"
                )
            });
    }
    Err("CHANGELOG.md: the rule assumes a `## [<version>]` heading; revisit it".to_string())
}

/// The part of the tracked file `path` with the contents `text` that the
/// walk reads: all of it, except that in `CHANGELOG.md` the walk stops before
/// the first released section ([`first_release`]), whose text records
/// earlier states of the repository. Panics with the `Err` of
/// [`first_release`].
fn walked_text<'a>(path: &str, text: &'a str) -> &'a str {
    if path != "CHANGELOG.md" {
        return text;
    }
    let (end, _) = first_release(text).unwrap_or_else(|error| panic!("{error}"));
    &text[..text.split_inclusive('\n').take(end).map(str::len).sum()]
}

/// The lines of [`walked_text`].
fn walked_lines(path: &str, text: &str) -> Vec<Line> {
    lines(path, walked_text(path, text))
}

/// The lines of `text`, the contents of the file `path`.
fn lines(path: &str, text: &str) -> Vec<Line> {
    text.lines()
        .enumerate()
        .map(|(index, line)| Line {
            path: path.to_string(),
            number: index + 1,
            text: line.to_string(),
        })
        .collect()
}

/// The tracked files under `root` that [`walked`] admits, each with its
/// [`walked_text`].
///
/// Written for tracked files that are UTF-8 text in the working tree: each
/// path of [`tracked_paths`] whose `std::fs::metadata` is that of a regular
/// file is read, and any other path panics with a message that names it and
/// the cause: the kind of the error of `std::fs::metadata` or of the read,
/// `not a regular file`, or `not UTF-8`.
fn tracked_files(root: &Path) -> Vec<(String, String)> {
    tracked_paths(root)
        .into_iter()
        .filter(|path| walked(path))
        .map(|path| {
            let text = utf8_file(&root.join(&path)).unwrap_or_else(|cause| {
                panic!(
                    "the walk assumes tracked files that are UTF-8 text in the working tree; \
                     revisit it for {path}: {cause}"
                )
            });
            let walked = walked_text(&path, &text).to_string();
            (path, walked)
        })
        .collect()
}

/// The contents of `file` when it is a regular file of UTF-8 text, or the
/// cause stated in [`tracked_files`].
fn utf8_file(file: &Path) -> Result<String, String> {
    let metadata = std::fs::metadata(file).map_err(|error| error.kind().to_string())?;
    if !metadata.is_file() {
        return Err("not a regular file".to_string());
    }
    let bytes = std::fs::read(file).map_err(|error| error.kind().to_string())?;
    String::from_utf8(bytes).map_err(|_| "not UTF-8".to_string())
}

/// The lines of the files of [`tracked_files`].
fn tracked_lines(root: &Path) -> Vec<Line> {
    tracked_files(root)
        .iter()
        .flat_map(|(path, text)| lines(path, text))
        .collect()
}

/// The Markdown of the files of [`tracked_files`]: each `.md` file, and the
/// [`rustdoc`] of each `.rs` file.
fn documents(root: &Path) -> Vec<Markdown> {
    tracked_files(root)
        .into_iter()
        .flat_map(|(path, text)| {
            if path.ends_with(".rs") {
                rustdoc(&path, &text)
            } else if path.ends_with(".md") {
                vec![markdown(&path, &text)]
            } else {
                Vec::new()
            }
        })
        .collect()
}

/// The rustdoc of the Rust source `source` of the file `path`: the values of
/// its `doc` attributes whose value is a string literal, which is what
/// `proc_macro2` makes of the doc comments `///` and `//!`, inside macro
/// invocations too.
/// Adjacent attributes form one text, and each line of a value loses one
/// leading space. Panics when `proc_macro2` cannot read `source`.
fn rustdoc(path: &str, source: &str) -> Vec<Markdown> {
    let tokens: TokenStream = source
        .parse()
        .unwrap_or_else(|error| panic!("{path} is read as Rust tokens: {error}"));
    let mut documents = Vec::new();
    collect_rustdoc(path, tokens, &mut documents);
    documents
}

fn collect_rustdoc(path: &str, tokens: TokenStream, documents: &mut Vec<Markdown>) {
    let empty = || Markdown {
        path: path.to_string(),
        text: String::new(),
        lines: Vec::new(),
        rustdoc: true,
    };
    let mut run = empty();
    for token in tokens {
        if let TokenTree::Punct(punct) = &token
            && matches!(punct.as_char(), '#' | '!')
        {
            continue;
        }
        if let TokenTree::Group(group) = &token {
            if let Some((line, value)) = doc_value(group) {
                for (index, text) in value.split('\n').enumerate() {
                    run.text.push_str(text.strip_prefix(' ').unwrap_or(text));
                    run.text.push('\n');
                    run.lines.push(line + index);
                }
                continue;
            }
            collect_rustdoc(path, group.stream(), documents);
        }
        if !run.lines.is_empty() {
            documents.push(std::mem::replace(&mut run, empty()));
        }
    }
    if !run.lines.is_empty() {
        documents.push(run);
    }
}

/// The line and the value of `group` when it is `[doc = <string literal>]`.
fn doc_value(group: &Group) -> Option<(usize, String)> {
    if group.delimiter() != Delimiter::Bracket {
        return None;
    }
    let tokens: Vec<TokenTree> = group.stream().into_iter().collect();
    let [
        TokenTree::Ident(name),
        TokenTree::Punct(equals),
        TokenTree::Literal(literal),
    ] = tokens.as_slice()
    else {
        return None;
    };
    if name != "doc" || equals.as_char() != '=' {
        return None;
    }
    match syn::Lit::new(literal.clone()) {
        syn::Lit::Str(value) => Some((literal.span().start().line, value.value())),
        _ => None,
    }
}

/// The path of the repository in its URL, `<owner>/<name>`, in lower case.
fn repository_name() -> String {
    let url = url::Url::parse(REPOSITORY).expect("the repository of the manifest is a URL");
    let name = url.path().trim_matches('/').to_ascii_lowercase();
    assert!(
        name.split('/').count() == 2,
        "the rule is written for a repository URL `https://<host>/<owner>/<name>`; revisit it for {REPOSITORY}"
    );
    name
}

/// What the link target `target` of `document` gets wrong, if anything.
///
/// - A target that contains [`repository_name`], in any case, names this
///   repository. It is right in two forms: the repository URL itself, or
///   `<repository>/blob/master/<path>` with an optional fragment of `a`–`z`,
///   `0`–`9`, `-` and `_`, where `<path>` has no `?` and is `known`.
/// - Otherwise, a target that `url` parses as a URL is not this
///   repository's.
/// - Otherwise, in rustdoc, a target that `syn` parses as a Rust path has
///   the form of an intra-doc link and is not read, and any other target is
///   reported as neither a Rust path nor a URL.
/// - Otherwise, in a `.md` file, the target is read as relative to the
///   document at `<repository>/blob/master/<path of the file>` and is held to
///   the second form.
///
/// A target that names this repository or is read as relative, and is in
/// neither form, is reported with the two forms, except that one in the
/// second form but for a `<path>` that is not `known` is reported as not
/// tracked.
fn link_problem(
    document: &Markdown,
    target: &str,
    known: &impl Fn(&str) -> bool,
) -> Option<String> {
    let canonical = format!("{REPOSITORY}/blob/master/");
    let names_the_repository = target.to_ascii_lowercase().contains(&repository_name());
    let resolved = if names_the_repository {
        if target == REPOSITORY {
            return None;
        }
        target.to_string()
    } else if url::Url::parse(target).is_ok() {
        return None;
    } else if document.rustdoc {
        return syn::parse_str::<syn::Path>(target).is_err().then(|| {
            format!("{target} is a rustdoc link target that is neither a Rust path nor a URL")
        });
    } else {
        url::Url::parse(&format!("{canonical}{}", document.path))
            .and_then(|base| base.join(target))
            .map(String::from)
            .unwrap_or_default()
    };
    let path = resolved.strip_prefix(&canonical).and_then(|rest| {
        let (path, fragment) = rest.split_once('#').unwrap_or((rest, ""));
        let fragment_names_a_heading = fragment
            .chars()
            .all(|character| matches!(character, 'a'..='z' | '0'..='9' | '-' | '_'));
        (fragment_names_a_heading && !path.contains('?')).then_some(path)
    });
    match path {
        Some(path) => (!known(path)).then(|| format!("{path} is not tracked")),
        None => Some(format!(
            "{target}: the rule reads a link to this repository as {REPOSITORY} or as \
             {canonical}<path> with an optional `#<heading>`, in full or relative to a `.md` file"
        )),
    }
}

/// The one line that names `outside`, the names that the list `list` does
/// not hold, when there are any.
fn assumption(list: &str, outside: &BTreeSet<&str>) -> Option<String> {
    (!outside.is_empty()).then(|| {
        let names: Vec<String> = outside.iter().map(|name| format!("`{name}`")).collect();
        format!(
            "the rule is written for the {list}; add {} to it",
            names.join(", ")
        )
    })
}

/// `<path>:<line>: <problem>` for each link target ([`link_problem`]) and
/// each code span in `documents` that is wrong about the repository whose
/// tracked paths are `tracked`, as `pulldown-cmark` reads them.
///
/// A path is known when it is one of `tracked` or a directory of one. A code
/// span is a repository path when it has no whitespace and the part before
/// its first `/`, or all of it, is one of [`DIRECTORIES`] or a tracked file
/// at the top level, and it is wrong when it is not known.
///
/// The rule is written for tracked paths without whitespace that lie under
/// [`DIRECTORIES`] or at the top level; otherwise, the result is the one
/// line that names the first such path with whitespace, or the other
/// top-level directories.
fn unknown_paths(documents: &[Markdown], tracked: &[String]) -> Vec<String> {
    if let Some(path) = tracked
        .iter()
        .find(|path| path.contains(char::is_whitespace))
    {
        return vec![format!(
            "the rule is written for tracked paths without whitespace; revisit it for `{path}`"
        )];
    }
    let undeclared: BTreeSet<&str> = tracked
        .iter()
        .filter_map(|path| path.split_once('/').map(|(top, _)| top))
        .filter(|top| !DIRECTORIES.contains(top))
        .collect();
    if let Some(assumption) = assumption("top-level directories in `DIRECTORIES`", &undeclared) {
        return vec![assumption];
    }
    let directories: BTreeSet<&str> = tracked
        .iter()
        .flat_map(|path| path.match_indices('/').map(|(end, _)| &path[..end]))
        .collect();
    let known = |name: &str| {
        let name = name.trim_end_matches('/');
        tracked.iter().any(|path| path == name) || directories.contains(name)
    };
    let names_a_path = |span: &str| {
        let first = span.split('/').next().unwrap_or(span);
        !span.contains(char::is_whitespace)
            && (DIRECTORIES.contains(&first) || tracked.iter().any(|path| path == first))
    };
    let mut problems = Vec::new();
    for document in documents {
        for (event, range) in
            Parser::new_ext(&document.text, Options::ENABLE_TABLES).into_offset_iter()
        {
            let problem = match event {
                Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                    link_problem(document, &dest_url, &known)
                }
                Event::Code(span) if names_a_path(&span) && !known(&span) => {
                    Some(format!("{span} is not tracked"))
                }
                _ => None,
            };
            if let Some(problem) = problem {
                let line = document.lines[document.text[..range.start].matches('\n').count()];
                problems.push(format!("{}:{line}: {problem}", document.path));
            }
        }
    }
    problems
}

/// [`unknown_paths`] of the Markdown under `root` ([`documents`]).
fn untracked_paths(root: &Path) -> Vec<String> {
    unknown_paths(&documents(root), &tracked_paths(root))
}

/// The extension of the file name that ends `path`: what follows its last
/// `.`, when something precedes that `.` in the name.
fn extension(path: &str) -> Option<&str> {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map(|(_, extension)| extension)
}

/// Whether `text` names a line of a file by its number: `.`, one of
/// [`EXTENSIONS`], `:` and a digit.
fn names_a_position(text: &str) -> bool {
    EXTENSIONS.iter().any(|extension| {
        let marker = format!(".{extension}:");
        text.match_indices(&marker).any(|(start, _)| {
            text[start + marker.len()..].starts_with(|next: char| next.is_ascii_digit())
        })
    })
}

/// `<path>:<number>` for each line of the text under `root` that names a
/// position ([`names_a_position`]). When a tracked file has an extension
/// ([`extension`]) that is not one of [`EXTENSIONS`], the result is the one
/// line that names those extensions instead.
fn numbered_positions(root: &Path) -> Vec<String> {
    let tracked = tracked_paths(root);
    let undeclared: BTreeSet<&str> = tracked
        .iter()
        .filter_map(|path| extension(path))
        .filter(|extension| !EXTENSIONS.contains(extension))
        .collect();
    if let Some(assumption) = assumption("extensions in `EXTENSIONS`", &undeclared) {
        return vec![assumption];
    }
    tracked_lines(root)
        .iter()
        .filter(|line| names_a_position(&line.text))
        .map(|line| format!("{}:{}", line.path, line.number))
        .collect()
}

/// The reference adapters, the official Leptos adapters `leptos_actix` and
/// `leptos_axum`, by the name that follows `leptos_` in their crates.
const REFERENCE_ADAPTERS: [&str; 2] = ["actix", "axum"];

/// Whether [`crate_key`] of `text` contains `leptos-<name>` or
/// `integrations/<name>` for a `<name>` of [`REFERENCE_ADAPTERS`], inside a
/// longer word too.
fn names_a_reference_adapter(text: &str) -> bool {
    let text = crate_key(text);
    REFERENCE_ADAPTERS.iter().any(|adapter| {
        text.contains(&format!("leptos-{adapter}"))
            || text.contains(&format!("integrations/{adapter}"))
    })
}

/// `<path>:<number>` for each of `lines` whose path begins with `src/` and
/// whose text names a reference adapter ([`names_a_reference_adapter`]).
fn named_reference_adapters(lines: &[Line]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| line.path.starts_with("src/") && names_a_reference_adapter(&line.text))
        .map(|line| format!("{}:{}", line.path, line.number))
        .collect()
}

/// [`named_reference_adapters`] of the lines of the text under `root`
/// ([`tracked_lines`]).
fn reference_adapters_in_the_sources(root: &Path) -> Vec<String> {
    named_reference_adapters(&tracked_lines(root))
}

/// The crates that the walked text names with a version that is not written
/// as a requirement ([`unconfirmed_versions`]). Declared rather than read
/// from `Cargo.lock`, so that such a version is still compared after its
/// crate leaves the lockfile.
const CRATES: [&str; 38] = [
    "backoff",
    "base64",
    "bytes",
    "cap-fs-ext",
    "cap-primitives",
    "fs4",
    "futures",
    "futures-channel",
    "http",
    "hydration_context",
    "instant",
    "leptos",
    "leptos_config",
    "leptos_integration_utils",
    "leptos_meta",
    "leptos_router",
    "leptos_server",
    "mime",
    "ntex",
    "ntex-dispatcher",
    "ntex-files",
    "ntex-h2",
    "ntex-io",
    "ntex-net",
    "ntex-router",
    "ntex-rt",
    "ntex-util",
    "paste",
    "percent-encoding",
    "rustix",
    "serde_json",
    "server_fn",
    "server_fn_macro",
    "sha2",
    "tachys",
    "tracing",
    "url",
    "urly",
];

/// The part of `Cargo.lock` that [`unconfirmed_dependency_versions`] reads.
#[derive(serde::Deserialize)]
struct Lockfile {
    package: Vec<LockedPackage>,
}

#[derive(serde::Deserialize)]
struct LockedPackage {
    name: String,
    version: String,
}

/// A version written after the name of a crate ([`mentions`]).
#[derive(Debug)]
struct Mention {
    /// Where the name begins in the line.
    start: usize,
    /// The name as the dictionary spells it.
    name: String,
    /// The numbers of the version as the line writes them.
    version: String,
    /// The value of each number, `None` past `u64`.
    numbers: Vec<Option<u64>>,
    /// Whether an operator of a requirement precedes the version.
    requirement: bool,
}

/// The name of a crate as [`mentions`] compares it: in ASCII lower case,
/// with `-` for `_`.
fn crate_key(name: &str) -> String {
    name.to_ascii_lowercase().replace('_', "-")
}

/// The versions that `text` writes after a name of `dictionary` (pairs of
/// [`crate_key`] and spelling). A version is read where the name, in any
/// ASCII case and with `-` and `_` taken as one, follows no letter, digit,
/// `_` or `-`, and is followed by an optional backtick, then one or more
/// spaces, a `-` or an `@`, then an optional operator `<=`, `>=`, `<`, `>`,
/// `=`, `^` or `~`, an optional `v`, and two or three numbers joined by `.`
/// that no letter, digit or `_` follows.
fn mentions(text: &str, dictionary: &[(String, String)]) -> Vec<Mention> {
    let keyed = crate_key(text);
    let mut found = Vec::new();
    for (key, name) in dictionary {
        for (start, _) in keyed.match_indices(key.as_str()) {
            let before = text[..start].chars().next_back();
            if before.is_some_and(|character| {
                character.is_alphanumeric() || character == '_' || character == '-'
            }) {
                continue;
            }
            let rest = &text[start + key.len()..];
            let rest = rest.strip_prefix('`').unwrap_or(rest);
            let rest = if rest.starts_with(' ') {
                rest.trim_start_matches(' ')
            } else if let Some(rest) = rest.strip_prefix(['-', '@']) {
                rest
            } else {
                continue;
            };
            let operator = ["<=", ">=", "<", ">", "=", "^", "~"]
                .into_iter()
                .find(|operator| rest.starts_with(operator));
            let rest = &rest[operator.map_or(0, str::len)..];
            let rest = rest.strip_prefix('v').unwrap_or(rest);
            let mut length = 0;
            let mut numbers = Vec::new();
            while numbers.len() < 3 {
                let from = if numbers.is_empty() {
                    length
                } else if rest[length..].starts_with('.') {
                    length + 1
                } else {
                    break;
                };
                let digits = rest[from..]
                    .find(|character: char| !character.is_ascii_digit())
                    .unwrap_or(rest.len() - from);
                if digits == 0 {
                    break;
                }
                numbers.push(rest[from..from + digits].parse::<u64>().ok());
                length = from + digits;
            }
            let ends = !rest[length..]
                .starts_with(|character: char| character.is_alphanumeric() || character == '_');
            if numbers.len() >= 2 && ends {
                found.push(Mention {
                    start,
                    name: name.clone(),
                    version: rest[..length].to_string(),
                    numbers,
                    requirement: operator.is_some(),
                });
            }
        }
    }
    found.sort_by_key(|mention| mention.start);
    found
}

/// `<path>:<line>: <crate> <version> (Cargo.lock: <versions>)` for each
/// version in `lines` ([`mentions`]) that is not written as a requirement and
/// whose numbers, compared as numbers, are not the first of the major, minor
/// and patch numbers of a version that `locked` (pairs of name and version,
/// as `Cargo.lock` records them) holds for its crate; `<versions>` lists
/// those versions, or is `not locked`. The end of a line reads as a space
/// followed by the next line of the same file without its indentation and
/// one comment marker `//!`, `///`, `//` or `#` with the spaces after it, and
/// each block quote marker `>` that a space follows, and `<line>` is the line
/// where the name begins. The names read are those of
/// `locked` and `declared`; a version written as a requirement, such as
/// `=3.12.3` or `>=4.9`, is not compared.
///
/// Written for the crates in `declared`; when such a version names another
/// crate, the result is the one line that names those crates instead.
/// Panics when a version of `locked` is not a semver version.
fn unconfirmed_versions(lines: &[Line], locked: &[(&str, &str)], declared: &[&str]) -> Vec<String> {
    let mut dictionary = std::collections::BTreeMap::new();
    for name in declared.iter().chain(locked.iter().map(|(name, _)| name)) {
        dictionary.insert(crate_key(name), name.to_string());
    }
    let dictionary: Vec<(String, String)> = dictionary.into_iter().collect();
    let declared: BTreeSet<String> = declared.iter().map(|name| crate_key(name)).collect();
    let mut undeclared = BTreeSet::new();
    let mut problems = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let next = (lines.get(index + 1))
            .filter(|next| next.path == line.path && next.number == line.number + 1)
            .map_or("", |next| {
                let text = next.text.trim_start_matches([' ', '\t']);
                let text = ["//!", "///", "//", "#"]
                    .into_iter()
                    .find_map(|marker| text.strip_prefix(marker))
                    .unwrap_or(text);
                let mut text = text.trim_start_matches([' ', '\t']);
                while let Some(quoted) = text
                    .strip_prefix('>')
                    .filter(|quoted| quoted.starts_with([' ', '\t']))
                {
                    text = quoted.trim_start_matches([' ', '\t']);
                }
                text
            });
        let text = format!("{} {next}", line.text);
        for mention in mentions(&text, &dictionary) {
            if mention.requirement || mention.start >= line.text.len() {
                continue;
            }
            let key = crate_key(&mention.name);
            if !declared.contains(&key) {
                undeclared.insert(mention.name.clone());
            }
            let held: Vec<&str> = locked
                .iter()
                .filter(|(name, _)| crate_key(name) == key)
                .map(|(_, version)| *version)
                .collect();
            let confirmed = held.iter().any(|version| {
                let version = Version::parse(version)
                    .unwrap_or_else(|error| panic!("Cargo.lock records {version}: {error}"));
                (mention.numbers.iter())
                    .zip([version.major, version.minor, version.patch])
                    .all(|(written, locked)| *written == Some(locked))
            });
            if !confirmed {
                let versions = if held.is_empty() {
                    "not locked".to_string()
                } else {
                    held.join(", ")
                };
                problems.push(format!(
                    "{}:{}: {} {} (Cargo.lock: {versions})",
                    line.path, line.number, mention.name, mention.version
                ));
            }
        }
    }
    let undeclared: BTreeSet<&str> = undeclared.iter().map(String::as_str).collect();
    match assumption("crates in `CRATES`", &undeclared) {
        Some(assumption) => vec![assumption],
        None => problems,
    }
}

/// [`unconfirmed_versions`] of the walked lines under `root`
/// ([`tracked_lines`]) outside `Cargo.lock`, for the packages of the
/// `Cargo.lock` under `root` and [`CRATES`]. Panics when that `Cargo.lock`
/// is not read or is not read as a lockfile.
fn unconfirmed_dependency_versions(root: &Path) -> Vec<String> {
    let lock = std::fs::read_to_string(root.join("Cargo.lock"))
        .unwrap_or_else(|error| panic!("Cargo.lock is not read: {}", error.kind()));
    let lock: Lockfile = toml::from_str(&lock)
        .unwrap_or_else(|error| panic!("Cargo.lock is not read as a lockfile: {error}"));
    let locked: Vec<(&str, &str)> = (lock.package.iter())
        .map(|package| (package.name.as_str(), package.version.as_str()))
        .collect();
    let lines: Vec<Line> = tracked_lines(root)
        .into_iter()
        .filter(|line| line.path != "Cargo.lock")
        .collect();
    unconfirmed_versions(&lines, &locked, &CRATES)
}

/// One line for each way the requirement on this package in `readme` falls
/// short of the newest release in `changelog` ([`first_release`]).
///
/// The requirement is the value of the key `leptos-ntex-unofficial` on a
/// line of `readme` that the `toml` crate reads as a table with that key:
/// the string, or the `version` string of an inline table. It falls short
/// when `readme` has no such line, or when `semver` does not match it with
/// the newest release. Written for a `readme` with at most one such line,
/// whose value is a string or an inline table with a `version`, and whose
/// requirement is a single caret requirement; for more than one such line,
/// another value or another requirement, and for an `Err` of
/// [`first_release`], the one line that names the assumption.
fn quick_start_problems(readme: &str, changelog: &str) -> Vec<String> {
    let newest = match first_release(changelog) {
        Ok((_, version)) => version,
        Err(assumption) => return vec![assumption],
    };
    let write = format!("write {PACKAGE} = \"{}.{}\"", newest.major, newest.minor);
    let mut requirements = Vec::new();
    for (index, line) in readme.lines().enumerate() {
        let Ok(table) = toml::from_str::<toml::Table>(line) else {
            continue;
        };
        let Some(value) = table.get(PACKAGE) else {
            continue;
        };
        let requirement = match value {
            toml::Value::String(requirement) => Some(requirement.as_str()),
            toml::Value::Table(table) => table.get("version").and_then(toml::Value::as_str),
            _ => None,
        };
        let Some(requirement) = requirement else {
            return vec![format!(
                "README.md:{}: the rule assumes a requirement written as a string or as a \
                 table with a `version`; revisit it",
                index + 1
            )];
        };
        requirements.push((index + 1, requirement.to_string()));
    }
    let (number, requirement) = match requirements.as_slice() {
        [] => {
            return vec![format!(
                "README.md writes no requirement on {PACKAGE}; {write}"
            )];
        }
        [one] => one,
        [..] => {
            return vec![format!(
                "the rule assumes one requirement on {PACKAGE} in README.md; revisit it"
            )];
        }
    };
    let parsed = VersionReq::parse(requirement)
        .ok()
        .filter(|parsed| matches!(parsed.comparators.as_slice(), [one] if one.op == Op::Caret));
    let Some(parsed) = parsed else {
        return vec![format!(
            "README.md:{number}: the rule assumes a caret requirement; revisit it for \"{requirement}\""
        )];
    };
    if parsed.matches(&newest) {
        return Vec::new();
    }
    vec![format!(
        "README.md:{number}: \"{requirement}\" does not admit {newest}, the newest release in \
         CHANGELOG.md; {write}"
    )]
}

/// The workflow whose job `test` runs the feature sets and toolchains that
/// [`unexecuted_declarations`] compares with the manifest.
const TEST_WORKFLOW: &str = ".github/workflows/rust.yml";

/// The job of [`TEST_WORKFLOW`] that runs on a pinned stable release instead
/// of the `rust-version` of the manifest.
const PINNED_JOB: &str = "quality";

/// The commands with which clippy reads the test code, two for each test
/// lint: with every feature and without features.
const TEST_LINT_RUNS: [&str; 4] = [
    "CLIPPY_CONF_DIR=ci/clippy-library-tests cargo clippy --locked --lib --profile test \
     --all-features -- -D warnings",
    "CLIPPY_CONF_DIR=ci/clippy-library-tests cargo clippy --locked --lib --profile test \
     --no-default-features -- -D warnings",
    "CLIPPY_CONF_DIR=ci/clippy-integration-tests cargo clippy --locked --test '*' \
     --all-features --features ntex/tokio -- -D warnings",
    "CLIPPY_CONF_DIR=ci/clippy-integration-tests cargo clippy --locked --test '*' \
     --no-default-features --features ntex/tokio -- -D warnings",
];

/// A workflow file: a tracked `.yml` or `.yaml` file under
/// `.github/workflows/`.
struct Workflow {
    /// The path of the file, as `git ls-files` lists it.
    path: String,
    text: String,
    /// The one YAML document of the file, as `yaml_rust2` reads it.
    document: Yaml,
}

/// The workflow files under `root`. Written for files that hold one YAML
/// document without aliases; for any other file, a line in `problems` that
/// names the assumption, and the file is left out.
fn workflows(root: &Path, problems: &mut Vec<String>) -> Vec<Workflow> {
    let mut workflows = Vec::new();
    for (path, text) in tracked_files(root) {
        if !path.starts_with(".github/workflows/")
            || !(path.ends_with(".yml") || path.ends_with(".yaml"))
        {
            continue;
        }
        match YamlLoader::load_from_str(&text).map(Vec::into_iter) {
            Err(error) => problems.push(format!("{path}: not read as YAML: {error}")),
            Ok(mut documents) => match (documents.next(), documents.next()) {
                (Some(document), None) if !has_alias(&document) => workflows.push(Workflow {
                    path,
                    text,
                    document,
                }),
                _ => problems.push(format!(
                    "{path}: the rules assume one YAML document without aliases; revisit them"
                )),
            },
        }
    }
    workflows
}

fn has_alias(node: &Yaml) -> bool {
    match node {
        Yaml::Alias(_) => true,
        Yaml::Array(items) => items.iter().any(has_alias),
        Yaml::Hash(entries) => entries
            .iter()
            .any(|(key, value)| has_alias(key) || has_alias(value)),
        _ => false,
    }
}

/// The name of a mapping key, or its YAML form when it is not a string.
fn key_name(key: &Yaml) -> String {
    key.as_str()
        .map_or_else(|| format!("{key:?}"), str::to_string)
}

/// The feature set `names` written as `{a,b}`.
fn feature_set(names: &BTreeSet<String>) -> String {
    format!("{{{}}}", Vec::from_iter(names.iter().cloned()).join(","))
}

/// The values under each key `name` in `node`, at any depth, with the path of
/// each after `at`: an item of a list under the key, or the value itself.
fn values_under<'a>(node: &'a Yaml, name: &str, at: &str) -> Vec<(String, &'a Yaml)> {
    let mut found = Vec::new();
    match node {
        Yaml::Hash(entries) => {
            for (key, value) in entries {
                let at = format!("{at}.{}", key_name(key));
                if key.as_str() == Some(name) {
                    match value {
                        Yaml::Array(items) => found.extend(
                            items
                                .iter()
                                .enumerate()
                                .map(|(index, item)| (format!("{at}[{index}]"), item)),
                        ),
                        _ => found.push((at.clone(), value)),
                    }
                }
                found.extend(values_under(value, name, &at));
            }
        }
        Yaml::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                found.extend(values_under(item, name, &format!("{at}[{index}]")));
            }
        }
        _ => {}
    }
    found
}

/// Whether `value` is a YAML scalar: a string, a number or a boolean.
fn scalar(value: &Yaml) -> bool {
    matches!(
        value,
        Yaml::String(_) | Yaml::Integer(_) | Yaml::Real(_) | Yaml::Boolean(_)
    )
}

/// One line for each configuration that the manifest under `root` declares
/// and the workflows under it ([`workflows`]) do not run as declared, and for
/// a `flake.nix` that does not select the release of job [`PINNED_JOB`] for
/// its development shell:
///
/// - the `strategy.matrix` of job `test` of [`TEST_WORKFLOW`] is the product
///   of its axes, each value a non-empty list of scalars, and its axis
///   `features` lists each subset of the keys of `[features]` other than
///   `default` once, read as a set of comma-separated names, and no other set;
/// - its `strategy.matrix.toolchain` holds `stable` and the `rust-version`
///   of the manifest with `.0` appended;
/// - each other job of the workflows whose `strategy.matrix` names `runtime`
///   at any depth has a matrix that is the product of its axes, and its axis
///   `runtime` lists the values of that axis of job `test`, read as a set of
///   strings;
/// - in job [`PINNED_JOB`] of [`TEST_WORKFLOW`], each value under a key
///   `toolchain` is a full version not below that `rust-version` with `.0`,
///   and there is at least one; any other value under a key `toolchain`, at
///   any depth ([`values_under`]), is that `rust-version` with `.0`,
///   `stable`, or `${{ matrix.toolchain }}` of a job whose matrix lists
///   toolchains;
/// - for each command of [`TEST_LINT_RUNS`], job [`PINNED_JOB`] has a step
///   whose `run` is that command; for each `cfg(NAME)` of `check-cfg` of
///   `unexpected_cfgs` in `[lints.rust]` and each such command, that job has
///   a step whose `run` is `RUSTFLAGS="--cfg NAME" ` and the command; each
///   step whose `run` is one of these has no key but `name` and `run`, and
///   each step of that job whose `run` contains `RUSTFLAGS=` is one of the
///   latter; with a declared cfg, neither the `env` of the workflow nor that
///   job sets `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS` or
///   `CARGO_BUILD_RUSTFLAGS` as a key;
/// - `flake.nix` holds the text `rust-bin.` once, as `rust-bin.stable."<V>".`
///   for each value `<V>` that the previous rule admits in job [`PINNED_JOB`];
///   a `flake.nix` that is not read is a line.
///
/// Written for a `rust-version` of the form `MAJOR.MINOR` and at most 16
/// features; otherwise, the one line that names the assumption. Written for
/// `[lints]` without `workspace` and `check-cfg` entries of the form
/// `cfg(NAME)`; otherwise, a line that names the assumption.
fn unexecuted_declarations(root: &Path) -> Vec<String> {
    let manifest: toml::Table = toml::from_str(
        &std::fs::read_to_string(root.join("Cargo.toml")).expect("Cargo.toml is read"),
    )
    .expect("Cargo.toml is read as TOML");
    let rust_version = manifest
        .get("package")
        .and_then(|package| package.get("rust-version"))
        .and_then(toml::Value::as_str);
    let toolchain = match rust_version.map(|version| (version, format!("{version}.0"))) {
        Some((_, toolchain)) if Version::parse(&toolchain).is_ok() => toolchain,
        _ => {
            return vec![format!(
                "Cargo.toml: the rules assume a `rust-version` of the form MAJOR.MINOR; revisit \
                 them for {rust_version:?}"
            )];
        }
    };
    let features: Vec<&String> = manifest
        .get("features")
        .and_then(toml::Value::as_table)
        .map(|table| table.keys().filter(|key| *key != "default").collect())
        .unwrap_or_default();
    if features.len() > 16 {
        return vec![
            "Cargo.toml: the rule lists the subsets of at most 16 features; revisit it".to_string(),
        ];
    }
    let mut problems = Vec::new();
    let workflows = workflows(root, &mut problems);

    let test = workflows
        .iter()
        .find(|workflow| workflow.path == TEST_WORKFLOW)
        .map(|workflow| &workflow.document["jobs"]["test"]["strategy"]["matrix"]);
    match test {
        None => problems.push(format!(
            "{TEST_WORKFLOW}: no such workflow, so no job `test`"
        )),
        Some(matrix) => {
            match matrix.as_hash() {
                None => problems.push(format!(
                    "{TEST_WORKFLOW}: job `test`: `strategy.matrix` is {matrix:?}, not a mapping \
                     of axes"
                )),
                Some(axes) => {
                    for (key, value) in axes {
                        let axis = value
                            .as_vec()
                            .is_some_and(|items| !items.is_empty() && items.iter().all(scalar));
                        if !axis {
                            problems.push(format!(
                                "{TEST_WORKFLOW}: job `test`: matrix key `{}` is not a list of \
                                 values; the rule reads a matrix that is the product of its axes",
                                key_name(key)
                            ));
                        }
                    }
                }
            }
            let subsets: BTreeSet<BTreeSet<String>> = (0..1usize << features.len())
                .map(|mask| {
                    (features.iter().enumerate())
                        .filter(|(index, _)| mask & (1 << index) != 0)
                        .map(|(_, name)| name.to_string())
                        .collect()
                })
                .collect();
            let mut runs = std::collections::BTreeMap::<BTreeSet<String>, usize>::new();
            for item in matrix["features"].as_vec().map_or(&[][..], Vec::as_slice) {
                match item.as_str() {
                    Some(list) => {
                        let names = list
                            .split(',')
                            .filter(|_| !list.is_empty())
                            .map(str::to_string)
                            .collect();
                        *runs.entry(names).or_default() += 1;
                    }
                    None => problems.push(format!(
                        "{TEST_WORKFLOW}: job `test`: the rule reads feature sets written as \
                         strings; revisit it for {item:?}"
                    )),
                }
            }
            for subset in &subsets {
                if !runs.contains_key(subset) {
                    problems.push(format!(
                        "{TEST_WORKFLOW}: job `test` runs no feature set {}",
                        feature_set(subset)
                    ));
                }
            }
            for (names, count) in &runs {
                if !subsets.contains(names) {
                    problems.push(format!(
                        "{TEST_WORKFLOW}: job `test` runs the feature set {}, which is not a set \
                         of features of Cargo.toml",
                        feature_set(names)
                    ));
                } else if *count > 1 {
                    problems.push(format!(
                        "{TEST_WORKFLOW}: job `test` runs the feature set {} {count} times",
                        feature_set(names)
                    ));
                }
            }
            let listed: Vec<&str> = matrix["toolchain"]
                .as_vec()
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .filter_map(Yaml::as_str)
                .collect();
            for expected in [toolchain.as_str(), "stable"] {
                if !listed.contains(&expected) {
                    problems.push(format!(
                        "{TEST_WORKFLOW}: job `test` runs no toolchain {expected}"
                    ));
                }
            }
        }
    }

    let strings = |axis: &Yaml| -> Option<BTreeSet<String>> {
        (axis.as_vec()?.iter())
            .map(|item| item.as_str().map(str::to_string))
            .collect()
    };
    let runtimes = match test.map(|matrix| &matrix["runtime"]) {
        None => None,
        Some(Yaml::BadValue) => Some(BTreeSet::new()),
        Some(axis) => {
            let runtimes = strings(axis);
            if runtimes.is_none() {
                problems.push(format!(
                    "{TEST_WORKFLOW}: job `test`: the rule reads the axis `runtime` as a list of \
                     strings; revisit it for {axis:?}"
                ));
            }
            runtimes
        }
    };
    let runtime = Yaml::String("runtime".to_string());
    if let Some(runtimes) = &runtimes {
        for workflow in &workflows {
            for (name, job) in workflow.document["jobs"].as_hash().into_iter().flatten() {
                let name = key_name(name);
                let matrix = &job["strategy"]["matrix"];
                if workflow.path == TEST_WORKFLOW && name == "test" {
                    continue;
                }
                let axes = match matrix {
                    Yaml::BadValue => continue,
                    Yaml::Hash(axes)
                        if !axes.contains_key(&runtime)
                            && values_under(matrix, "runtime", "").is_empty() =>
                    {
                        continue;
                    }
                    Yaml::Hash(axes) => axes,
                    _ => {
                        problems.push(format!(
                            "{}: job `{name}`: `strategy.matrix` is {matrix:?}; the rule reads \
                             the axis `runtime` of a mapping of axes",
                            workflow.path
                        ));
                        continue;
                    }
                };
                for (key, value) in axes {
                    let axis = value
                        .as_vec()
                        .is_some_and(|items| !items.is_empty() && items.iter().all(scalar));
                    if !axis {
                        problems.push(format!(
                            "{}: job `{name}`: matrix key `{}` is not a list of values; the rule \
                             reads a matrix with an axis `runtime` that is the product of its axes",
                            workflow.path,
                            key_name(key)
                        ));
                    }
                }
                let Some(axis) = axes.get(&runtime) else {
                    continue;
                };
                match strings(axis) {
                    None => problems.push(format!(
                        "{}: job `{name}`: the rule reads the axis `runtime` as a list of \
                         strings; revisit it for {axis:?}",
                        workflow.path
                    )),
                    Some(listed) if listed != *runtimes => problems.push(format!(
                        "{}: job `{name}`: the axis `runtime` lists {:?}, and that of job `test` \
                         of {TEST_WORKFLOW} lists {:?}",
                        workflow.path,
                        Vec::from_iter(&listed),
                        Vec::from_iter(runtimes),
                    )),
                    Some(_) => {}
                }
            }
        }
    }

    let minimum = Version::parse(&toolchain).expect("the toolchain was read as a version");
    let mut pinned_releases = Vec::new();
    for workflow in &workflows {
        // Each value with whether `${{ matrix.toolchain }}` may stand there
        // (in a job whose matrix lists toolchains, outside its `strategy`)
        // and whether it is in job [`PINNED_JOB`] of [`TEST_WORKFLOW`].
        let mut found = Vec::new();
        for (name, job) in workflow.document["jobs"].as_hash().into_iter().flatten() {
            let name = key_name(name);
            let at = format!(".jobs.{name}");
            let strategy = format!("{at}.strategy.");
            let lists = job["strategy"]["matrix"]["toolchain"].as_vec().is_some();
            let pinned_job = workflow.path == TEST_WORKFLOW && name == PINNED_JOB;
            found.extend(
                values_under(job, "toolchain", &at)
                    .into_iter()
                    .map(|(at, value)| {
                        let matrix = lists && !at.starts_with(&strategy);
                        (at, value, matrix, pinned_job)
                    }),
            );
        }
        let outside_jobs: Vec<_> = values_under(&workflow.document, "toolchain", "")
            .into_iter()
            .filter(|(_, value)| {
                !found
                    .iter()
                    .any(|(_, seen, _, _)| std::ptr::eq(*seen, *value))
            })
            .map(|(at, value)| (at, value, false, false))
            .collect();
        found.extend(outside_jobs);
        let mut pinned_written = false;
        for (at, value, matrix, pinned_job) in found {
            if pinned_job {
                pinned_written = true;
                let allowed = (value.as_str())
                    .and_then(|written| Version::parse(written).ok())
                    .is_some_and(|version| {
                        version.pre.is_empty() && version.build.is_empty() && version >= minimum
                    });
                match value.as_str() {
                    Some(release) if allowed => pinned_releases.push(release.to_string()),
                    _ => problems.push(format!(
                        "{}: {at} is {value:?}; job `{PINNED_JOB}` runs on a pinned stable \
                         release, written as a full version not below {toolchain}",
                        workflow.path
                    )),
                }
                continue;
            }
            let allowed = match value.as_str() {
                Some("stable") => true,
                Some(written) if written.starts_with("${{") => {
                    matrix
                        && written.split_whitespace().collect::<String>() == "${{matrix.toolchain}}"
                }
                Some(written) => written == toolchain,
                None => false,
            };
            if !allowed {
                problems.push(format!(
                    "{}: {at} is {value:?}; outside job `{PINNED_JOB}` of {TEST_WORKFLOW}, a \
                     toolchain is written as stable, as {toolchain} (the `rust-version` of \
                     Cargo.toml with .0), or as `${{{{ matrix.toolchain }}}}` in a job whose \
                     matrix lists toolchains",
                    workflow.path
                ));
            }
        }
        if workflow.path == TEST_WORKFLOW && !pinned_written {
            problems.push(format!(
                "{TEST_WORKFLOW}: job `{PINNED_JOB}` writes no toolchain"
            ));
        }
    }

    let lints = manifest.get("lints");
    if lints.is_some_and(|lints| lints.get("workspace").is_some()) {
        problems.push(
            "Cargo.toml: the rule reads `[lints.rust]`; revisit it for `lints.workspace`"
                .to_string(),
        );
    }
    let check_cfg = (lints.and_then(|lints| lints.get("rust")))
        .and_then(|rust| rust.get("unexpected_cfgs"))
        .and_then(|lint| lint.get("check-cfg"));
    let outside = |value: &toml::Value| {
        format!(
            "Cargo.toml: the rule reads `check-cfg` entries of the form `cfg(NAME)`; revisit it \
             for {value:?}"
        )
    };
    let mut cfgs = Vec::new();
    match check_cfg.map(|value| (value, value.as_array())) {
        None => {}
        Some((value, None)) => problems.push(outside(value)),
        Some((_, Some(entries))) => {
            for entry in entries {
                let name = (entry.as_str())
                    .and_then(|entry| entry.strip_prefix("cfg("))
                    .and_then(|entry| entry.strip_suffix(')'))
                    .filter(|name| {
                        !name.is_empty()
                            && (name.chars())
                                .all(|char| char.is_ascii_alphanumeric() || char == '_')
                    });
                match name {
                    Some(name) => cfgs.push(name),
                    None => problems.push(outside(entry)),
                }
            }
        }
    }
    let pinned = (workflows.iter())
        .find(|workflow| workflow.path == TEST_WORKFLOW)
        .map(|workflow| {
            (
                &workflow.document["env"],
                &workflow.document["jobs"][PINNED_JOB],
            )
        });
    let (env, job) = pinned.unwrap_or((&Yaml::BadValue, &Yaml::BadValue));
    let steps = job["steps"].as_vec().map_or(&[][..], Vec::as_slice);
    let runs: Vec<&str> = (steps.iter())
        .filter_map(|step| step["run"].as_str())
        .collect();
    let twins: Vec<String> = (cfgs.iter())
        .flat_map(|name| {
            (TEST_LINT_RUNS.iter()).map(move |run| format!("RUSTFLAGS=\"--cfg {name}\" {run}"))
        })
        .collect();
    let required: Vec<&str> = (TEST_LINT_RUNS.iter().copied())
        .chain(twins.iter().map(String::as_str))
        .collect();
    for run in &required {
        if !runs.contains(run) {
            problems.push(format!(
                "{TEST_WORKFLOW}: job `{PINNED_JOB}` has no step `{run}`"
            ));
        }
    }
    for step in steps {
        let (Some(run), Some(keys)) = (step["run"].as_str(), step.as_hash()) else {
            continue;
        };
        if !required.contains(&run) {
            continue;
        }
        for key in keys.keys().map(key_name) {
            if key != "name" && key != "run" {
                problems.push(format!(
                    "{TEST_WORKFLOW}: job `{PINNED_JOB}`: the step `{run}` has the key `{key}`; \
                     the rule reads a step over a test lint as `name` and `run` only"
                ));
            }
        }
    }
    for run in &runs {
        if run.contains("RUSTFLAGS=") && !twins.iter().any(|twin| twin == run) {
            problems.push(format!(
                "{TEST_WORKFLOW}: job `{PINNED_JOB}` runs `{run}`, which is no step over a test \
                 lint under a declared cfg"
            ));
        }
    }
    if !cfgs.is_empty() {
        for flags in [
            "RUSTFLAGS",
            "CARGO_ENCODED_RUSTFLAGS",
            "CARGO_BUILD_RUSTFLAGS",
        ] {
            let set = values_under(env, flags, ".env")
                .into_iter()
                .chain(values_under(job, flags, &format!(".jobs.{PINNED_JOB}")));
            for (at, _) in set {
                problems.push(format!(
                    "{TEST_WORKFLOW}: {at} sets the flags of rustc; the rule reads them in the \
                     `run` of a step of job `{PINNED_JOB}`"
                ));
            }
        }
    }

    match std::fs::read_to_string(root.join("flake.nix")) {
        Err(error) => problems.push(format!(
            "flake.nix: not read ({error}); the development shell takes its toolchain there"
        )),
        Ok(text) => {
            for release in &pinned_releases {
                let selection = format!("rust-bin.stable.\"{release}\".");
                if text.matches("rust-bin.").count() != 1 || text.matches(&selection).count() != 1 {
                    problems.push(format!(
                        "flake.nix: the development shell takes its toolchain once, as \
                         rust-bin.stable.\"{release}\", the release of job `{PINNED_JOB}` of \
                         {TEST_WORKFLOW}"
                    ));
                }
            }
        }
    }
    problems
}

/// One line for each entry that the shell hook of the `flake.nix` under
/// `root` puts ahead of the inherited `PATH` outside the directory it runs
/// in, where `scripts` links to that of `root`, and for a hook that drops
/// that `PATH` or fails; the hook runs in bash with another `HOME`.
///
/// Written for one hook, `shellHook = '' … '';`, without `${` or `''` in its
/// text; otherwise, the one line that names the assumption.
fn shell_hook_problems(root: &Path) -> Vec<String> {
    let text = match std::fs::read_to_string(root.join("flake.nix")) {
        Ok(text) => text,
        Err(error) => {
            return vec![format!(
                "flake.nix: not read ({error}); the development shell runs its shell hook there"
            )];
        }
    };
    let hook = match text.split_once("shellHook = ''") {
        Some((_, rest)) if text.matches("shellHook").count() == 1 => rest
            .split_once("'';")
            .map(|(hook, _)| hook)
            .filter(|hook| !hook.contains("${") && !hook.contains("''")),
        _ => None,
    };
    let Some(hook) = hook else {
        return vec![
            "flake.nix: the rule assumes one shell hook, shellHook = '' … '';, without ${ or '' \
             in its text; revisit it for this flake.nix"
                .to_string(),
        ];
    };
    let scratch = TempRoot::new("source_claims");
    let tree = scratch.join("tree");
    let home = scratch.join("home");
    std::fs::create_dir_all(&tree).expect("create the working directory of the hook");
    std::fs::create_dir_all(&home).expect("create the home of the hook");
    let tree = std::fs::canonicalize(&tree).expect("canonicalize the working directory");
    link_to_directory(&root.join("scripts"), &tree.join("scripts"));
    let output = match Command::new("bash")
        .arg("-c")
        .arg(format!(
            "printf '%s\\n' \"$PATH\"\n{hook}\nprintf '\\n%s\\n' \"$PATH\""
        ))
        .current_dir(&tree)
        .env("PWD", &tree)
        .env("HOME", &home)
        .output()
    {
        Ok(output) => output,
        Err(error) => {
            return vec![format!(
                "flake.nix: bash does not run the shell hook ({error})"
            )];
        }
    };
    if !output.status.success() {
        return vec![format!(
            "flake.nix: the shell hook fails in bash ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )];
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let path = stdout.lines().next().unwrap_or_default();
    let after = stdout.lines().last().unwrap_or_default();
    let Some(start) = after.find(path) else {
        return vec![
            "flake.nix: the shell hook drops the PATH of the development shell, where its \
             toolchain is"
                .to_string(),
        ];
    };
    let home = home.to_string_lossy();
    after[..start]
        .split(':')
        .filter(|entry| !entry.is_empty() && !Path::new(entry).starts_with(&tree))
        .map(|entry| {
            let entry = match entry.strip_prefix(home.as_ref()) {
                Some(rest) => format!("$HOME{rest}"),
                None => entry.to_string(),
            };
            format!(
                "flake.nix: the shell hook puts {entry} ahead of the PATH of the development \
                 shell, where its toolchain is"
            )
        })
        .collect()
}

/// Whether `reference` names an action by a full commit SHA:
/// `<name>@<40 lowercase hex digits>`.
fn pinned(reference: &str) -> bool {
    reference.rsplit_once('@').is_some_and(|(name, sha)| {
        !name.is_empty()
            && sha.len() == 40
            && sha
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

/// The values under each key `uses` of a YAML text, at any depth, with the
/// position of each in the text.
#[derive(Default)]
struct UsesValues {
    /// The open containers, innermost last.
    open: Vec<Open>,
    /// Each value, `None` when it is not a scalar, with where it starts.
    found: Vec<(Option<String>, yaml_rust2::scanner::Marker)>,
}

/// A container that [`UsesValues`] is in.
enum Open {
    Sequence,
    /// A mapping: `None` while it waits for a key, else its key, `Some(None)`
    /// when that key is not a scalar.
    Mapping(Option<Option<String>>),
}

impl yaml_rust2::parser::MarkedEventReceiver for UsesValues {
    fn on_event(&mut self, event: yaml_rust2::Event, mark: yaml_rust2::scanner::Marker) {
        let node = match &event {
            yaml_rust2::Event::Scalar(value, ..) => Some(value.clone()),
            yaml_rust2::Event::MappingStart(..)
            | yaml_rust2::Event::SequenceStart(..)
            | yaml_rust2::Event::Alias(_) => None,
            yaml_rust2::Event::MappingEnd | yaml_rust2::Event::SequenceEnd => {
                self.open.pop();
                return;
            }
            _ => return,
        };
        match self.open.last_mut() {
            Some(Open::Mapping(key @ None)) => *key = Some(node),
            Some(Open::Mapping(key)) => {
                if key.take().flatten().as_deref() == Some("uses") {
                    self.found.push((node, mark));
                }
            }
            Some(Open::Sequence) | None => {}
        }
        match event {
            yaml_rust2::Event::MappingStart(..) => self.open.push(Open::Mapping(None)),
            yaml_rust2::Event::SequenceStart(..) => self.open.push(Open::Sequence),
            _ => {}
        }
    }
}

/// One line for each way a workflow under `root` ([`workflows`]) is not
/// bounded and pinned: the file declares no top-level `concurrency`; a job
/// has no `timeout-minutes` that is a positive whole number; a job's
/// `runs-on` is not one image name, is an expression, or ends with
/// `-latest`; a `uses` anywhere in the document ([`UsesValues`]) does not
/// name a full commit SHA ([`pinned`]) or is not followed on its line by a
/// comment.
fn workflow_problems(root: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    for workflow in workflows(root, &mut problems) {
        let path = &workflow.path;
        if workflow.document["concurrency"].is_badvalue() {
            problems.push(format!("{path}: no `concurrency`"));
        }
        match workflow.document["jobs"].as_hash() {
            None => problems.push(format!("{path}: no `jobs`")),
            Some(jobs) => {
                for (name, job) in jobs {
                    let name = key_name(name);
                    match &job["timeout-minutes"] {
                        Yaml::Integer(minutes) if *minutes > 0 => {}
                        Yaml::BadValue => {
                            problems.push(format!("{path}: job `{name}` has no `timeout-minutes`"))
                        }
                        other => problems.push(format!(
                            "{path}: job `{name}`: `timeout-minutes` is {other:?}, not a \
                             positive whole number"
                        )),
                    }
                    match job["runs-on"].as_str() {
                        Some(image) if !image.contains("${{") && !image.ends_with("-latest") => {}
                        _ => problems.push(format!(
                            "{path}: job `{name}`: `runs-on` is {:?}, not a pinned image",
                            job["runs-on"]
                        )),
                    }
                }
            }
        }
        let mut uses = UsesValues::default();
        yaml_rust2::parser::Parser::new_from_str(&workflow.text)
            .load(&mut uses, true)
            .expect("`workflows` has read the file as YAML");
        for (value, mark) in uses.found {
            // A marker counts lines from 1 and characters of a line from 0.
            let line = mark.line();
            match value.as_deref() {
                Some(reference) if pinned(reference) => {}
                _ => problems.push(format!(
                    "{path}:{line}: `uses` is {value:?}, not `<action>@<full commit SHA>`"
                )),
            }
            let rest: String = (workflow.text.lines().nth(line - 1).unwrap_or(""))
                .chars()
                .skip(mark.col())
                .collect();
            let commented = (value.as_deref())
                .and_then(|value| rest.strip_prefix(value))
                .is_some_and(|after| {
                    after.starts_with(char::is_whitespace)
                        && (after.trim_start().strip_prefix('#'))
                            .is_some_and(|comment| !comment.trim().is_empty())
                });
            if !commented {
                problems.push(format!(
                    "{path}:{line}: `uses` is not followed on its line by `# <version>`"
                ));
            }
        }
    }
    problems
}

/// The part of the output of `cargo metadata --format-version 1` that
/// [`targets_outside_the_package`] reads.
#[derive(serde::Deserialize)]
struct Metadata {
    packages: Vec<MetadataPackage>,
}

#[derive(serde::Deserialize)]
struct MetadataPackage {
    manifest_path: PathBuf,
    targets: Vec<Target>,
}

#[derive(serde::Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
}

/// The standard output of `cargo <arguments> --manifest-path
/// <root>/Cargo.toml`. Panics with the error of the command when it fails.
fn cargo_output(root: &Path, arguments: &[&str]) -> Vec<u8> {
    let output = Command::new(env!("CARGO"))
        .args(arguments)
        .arg("--manifest-path")
        .arg(root.join("Cargo.toml"))
        .output()
        .expect("cargo runs");
    assert!(
        output.status.success(),
        "cargo {}: {}",
        arguments.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

/// `<kinds> <name>` of each target that `cargo metadata` lists for the
/// manifest in `root` whose root file is not among the files that
/// `cargo package --list` lists, sorted. Written for a manifest of one
/// package; otherwise, panics naming that assumption.
fn targets_outside_the_package(root: &Path) -> Vec<String> {
    let metadata: Metadata = serde_json::from_slice(&cargo_output(
        root,
        &["metadata", "--no-deps", "--offline", "--format-version=1"],
    ))
    .expect("cargo metadata prints format 1");
    let Ok([package]) = <[MetadataPackage; 1]>::try_from(metadata.packages) else {
        panic!("the rule assumes that cargo metadata lists one package; revisit it");
    };
    let listing = String::from_utf8(cargo_output(
        root,
        &["package", "--list", "--allow-dirty", "--offline"],
    ))
    .expect("cargo package --list prints UTF-8 paths");
    let packaged: BTreeSet<&Path> = listing.lines().map(Path::new).collect();
    let directory = package
        .manifest_path
        .parent()
        .expect("the manifest path names a file");
    let mut outside: Vec<String> = package
        .targets
        .iter()
        .filter(|target| {
            !target
                .src_path
                .strip_prefix(directory)
                .is_ok_and(|path| packaged.contains(path))
        })
        .map(|target| format!("{} {}", target.kind.join(","), target.name))
        .collect();
    outside.sort();
    outside
}

fn read(path: &str) -> String {
    std::fs::read_to_string(root().join(path)).unwrap_or_else(|error| panic!("{path}: {error}"))
}

fn walked_paths(root: &Path) -> BTreeSet<String> {
    tracked_files(root)
        .into_iter()
        .map(|(path, _)| path)
        .collect()
}

/// [`Markdown::rustdoc`] of each text that [`documents`] reads from the
/// tracked file `path`.
fn markdown_kinds(path: &str) -> BTreeSet<bool> {
    documents(root())
        .into_iter()
        .filter(|document| document.path == path)
        .map(|document| document.rustdoc)
        .collect()
}

fn numbers(lines: Vec<Line>) -> Vec<usize> {
    lines.into_iter().map(|line| line.number).collect()
}

/// The Markdown file `path` with the contents `text`.
fn markdown(path: &str, text: &str) -> Markdown {
    Markdown {
        path: path.to_string(),
        text: text.to_string(),
        lines: (1..=text.lines().count()).collect(),
        rustdoc: false,
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

/// A git repository with the files `tracked` in its index and the files
/// `untracked` only on disk.
fn repository_with(tracked: &[(&str, &str)], untracked: &[(&str, &str)]) -> TempRoot {
    let scratch = TempRoot::new("source_claims");
    for (name, contents) in tracked.iter().chain(untracked) {
        let file = scratch.join(name);
        std::fs::create_dir_all(file.parent().expect("a file in a directory"))
            .expect("create the fixture directory");
        std::fs::write(file, contents).expect("write the fixture file");
    }
    run_git(&scratch, &["init", "--quiet"]);
    let mut add = vec!["add", "--"];
    add.extend(tracked.iter().map(|(name, _)| *name));
    run_git(&scratch, &add);
    scratch
}

/// Runs `git` with `arguments` in `directory`. Panics with its error when it
/// fails.
fn run_git(directory: &Path, arguments: &[&str]) {
    let output = git()
        .args(arguments)
        .current_dir(directory)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "`git {}`: {}",
        arguments.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// What becomes of `src/lib.rs` in the working tree after it is staged.
#[derive(Clone, Copy, Debug)]
enum AfterStaging {
    Kept,
    Rewritten,
    Removed,
    ReplacedByADirectory,
    ReplacedByALinkToNothing,
    RewrittenWithBytesThatAreNotUtf8,
}

/// Makes `link` a symbolic link to the directory `target`.
#[cfg(unix)]
fn link_to_directory(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).expect("create the link");
}

/// Makes `link` a symbolic link to the directory `target`.
#[cfg(windows)]
fn link_to_directory(target: &Path, link: &Path) {
    std::os::windows::fs::symlink_dir(target, link).expect("create the link");
}

/// A `flake.nix` with a `shellHook` for each of `hooks`.
fn flake_with_hooks(hooks: &[&str]) -> String {
    let hooks: String = hooks
        .iter()
        .map(|hook| format!("  shellHook = ''\n    {hook}\n  '';\n"))
        .collect();
    format!("{{\n{hooks}}}\n")
}

/// The lines of [`shell_hook_problems`] for a directory whose `flake.nix`
/// is `flake`, or that has none.
fn shell_hook_problems_of(flake: Option<&str>) -> Vec<String> {
    let directory = TempRoot::new("source_claims");
    if let Some(flake) = flake {
        std::fs::write(directory.join("flake.nix"), flake).expect("write the flake");
    }
    shell_hook_problems(&directory)
}

/// Makes `link` a symbolic link to a path that does not exist.
#[cfg(unix)]
fn link_to_nothing(link: &Path) {
    std::os::unix::fs::symlink("nothing", link).expect("create the link");
}

/// Makes `link` a symbolic link to a path that does not exist.
#[cfg(windows)]
fn link_to_nothing(link: &Path) {
    std::os::windows::fs::symlink_file("nothing", link).expect("create the link");
}

/// The value of `call`, or the message of its panic.
fn outcome<T>(call: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(call)).map_err(|payload| {
        match payload.downcast::<String>() {
            Ok(message) => *message,
            Err(payload) => payload
                .downcast::<&'static str>()
                .map(|message| (*message).to_string())
                .unwrap_or_else(|_| "a panic whose payload is not a message".to_string()),
        }
    })
}

/// How [`tracked_files`] ends for a repository whose index holds `README.md`
/// and `src/lib.rs`, once `src/lib.rs` is `after` in its working tree.
fn walk_after(after: AfterStaging) -> Result<Vec<(String, String)>, String> {
    let repository = repository_with(
        &[("README.md", "the readme\n"), ("src/lib.rs", "staged\n")],
        &[],
    );
    let file = repository.join("src/lib.rs");
    match after {
        AfterStaging::Kept => {}
        AfterStaging::Rewritten => std::fs::write(&file, "rewritten\n").expect("rewrite the file"),
        AfterStaging::Removed => std::fs::remove_file(&file).expect("remove the file"),
        AfterStaging::ReplacedByADirectory => {
            std::fs::remove_file(&file).expect("remove the file");
            std::fs::create_dir(&file).expect("create the directory");
        }
        AfterStaging::ReplacedByALinkToNothing => {
            std::fs::remove_file(&file).expect("remove the file");
            link_to_nothing(&file);
        }
        AfterStaging::RewrittenWithBytesThatAreNotUtf8 => {
            std::fs::write(&file, [0xff, 0xfe]).expect("rewrite the file")
        }
    }
    outcome(|| tracked_files(&repository))
}

const CHANGELOG: &str = "# Changelog\n\n## [Unreleased]\n\n- see src/new.rs\n\n## [0.8.0] - 2026-09-13\n\n- see src/old.rs\n";

/// [`unconfirmed_versions`] of a `README.md` whose text is `text`.
fn versions_in(text: &str, locked: &[(&str, &str)], declared: &[&str]) -> Vec<String> {
    unconfirmed_versions(&lines("README.md", text), locked, declared)
}

/// [`named_reference_adapters`] of the file `path` with the contents `text`.
fn adapters_named_in(path: &str, text: &str) -> Vec<String> {
    named_reference_adapters(&lines(path, text))
}

/// The texts `<before><name><after>` that [`adapters_named_in`] does not
/// report as line 1 of `src/render.rs`, for each `name` that writes the
/// crate or the directory of a reference adapter and each `before` and
/// `after` among nothing, whitespace, punctuation, a letter, a digit, `_`
/// and `-`.
fn names_not_reported_between_neighbours() -> Vec<String> {
    const NAMES: [&str; 12] = [
        "leptos_actix",
        "leptos-actix",
        "LEPTOS_ACTIX",
        "Leptos-Actix",
        "leptos_axum",
        "leptos-axum",
        "LEPTOS_AXUM",
        "Leptos-Axum",
        "integrations/actix",
        "Integrations/Actix",
        "integrations/axum",
        "INTEGRATIONS/AXUM",
    ];
    const NEIGHBOURS: [&str; 16] = [
        "", " ", "\t", "`", "(", ")", ",", ".", ":", "/", "\"", "x", "Z", "7", "_", "-",
    ];
    let mut missed = Vec::new();
    for name in NAMES {
        for before in NEIGHBOURS {
            for after in NEIGHBOURS {
                let text = format!("{before}{name}{after}");
                if adapters_named_in("src/render.rs", &text) != ["src/render.rs:1"] {
                    missed.push(text);
                }
            }
        }
    }
    missed
}

/// [`unconfirmed_versions`] of the lines of a `README.md` whose text is
/// `readme` followed by those of a `NOTES.md` whose text is `notes`, for the
/// lock of `ntex` 4.8.0.
fn versions_across(readme: &str, notes: &str) -> Vec<String> {
    let mut walked = lines("README.md", readme);
    walked.extend(lines("NOTES.md", notes));
    unconfirmed_versions(&walked, &[("ntex", "4.8.0")], &["ntex"])
}

/// A lockfile that holds `ntex` 4.8.0 and, in a line of its text, names
/// another release of `ntex-rt`.
const LOCKFILE: &str = "version = 4\n\n[[package]]\nname = \"ntex\"\nversion = \"4.8.0\"\ndependencies = [\n \"ntex-rt 3.17.2\",\n]\n\n[[package]]\nname = \"ntex-rt\"\nversion = \"4.9.0\"\n";

/// How [`unconfirmed_dependency_versions`] ends for a repository whose
/// tracked files are a `README.md` with the text `readme` and, unless `lock`
/// is `None`, a `Cargo.lock` with the text `lock`.
fn versions_in_a_repository(readme: &str, lock: Option<&str>) -> Result<Vec<String>, String> {
    let mut tracked = vec![("README.md", readme)];
    tracked.extend(lock.map(|lock| ("Cargo.lock", lock)));
    let repository = repository_with(&tracked, &[]);
    outcome(|| unconfirmed_dependency_versions(&repository))
}

lets_expect! {
    expect(untracked_paths(root())) as repository_paths {
        to are_not_reported { equal(Vec::<String>::new()) }
    }

    expect(numbered_positions(root())) as source_positions {
        to are_not_named_by_line_number { equal(Vec::<String>::new()) }
    }

    expect(unconfirmed_dependency_versions(root())) as dependency_versions {
        to are_the_locked_ones { equal(Vec::<String>::new()) }
    }

    expect(reference_adapters_in_the_sources(root())) as the_reference_adapters {
        to are_not_named_in_the_sources { equal(Vec::<String>::new()) }
    }

    // Which line of a file names a reference adapter. The adapter is crossed
    // with each spelling; the path is read apart from the text, so its states
    // keep the default text.
    expect(adapters_named_in(path, text)) as a_line_of_a_file {
        let path = "src/render.rs";
        let text = "// streams the shell as leptos_axum does";

        to is_reported_by_its_position { equal(strings(&["src/render.rs:1"])) }

        when it_names_the_other_adapter {
            let text = "// streams the shell as leptos_actix does";
            to is_reported_by_its_position { equal(strings(&["src/render.rs:1"])) }
        }
        when the_name_has_a_hyphen {
            let text = "// as leptos-axum does";
            to is_reported_by_its_position { equal(strings(&["src/render.rs:1"])) }

            when it_names_the_other_adapter {
                let text = "// as leptos-actix does";
                to is_reported_by_its_position { equal(strings(&["src/render.rs:1"])) }
            }
        }
        when the_name_is_in_another_case {
            let text = "// as Leptos_Axum does";
            to is_reported_by_its_position { equal(strings(&["src/render.rs:1"])) }

            when it_names_the_other_adapter {
                let text = "// as LEPTOS_ACTIX does";
                to is_reported_by_its_position { equal(strings(&["src/render.rs:1"])) }
            }
            when the_name_has_a_hyphen {
                let text = "// as Leptos-Axum does";
                to is_reported_by_its_position { equal(strings(&["src/render.rs:1"])) }
            }
        }
        when the_name_begins_a_longer_word {
            let text = "/// See leptos_axum::render_app_to_stream.";
            to is_reported_by_its_position { equal(strings(&["src/render.rs:1"])) }

            when it_names_the_other_adapter {
                let text = "/// See leptos_actix::render_app_to_stream.";
                to is_reported_by_its_position { equal(strings(&["src/render.rs:1"])) }
            }
        }
        when it_names_the_directory_of_an_adapter {
            let text = "// see integrations/axum";
            to is_reported_by_its_position { equal(strings(&["src/render.rs:1"])) }

            when it_names_the_other_adapter {
                let text = "// see integrations/actix";
                to is_reported_by_its_position { equal(strings(&["src/render.rs:1"])) }
            }
            when the_directory_is_in_another_case {
                let text = "// see Integrations/Axum";
                to is_reported_by_its_position { equal(strings(&["src/render.rs:1"])) }

                when it_names_the_other_adapter {
                    let text = "// see INTEGRATIONS/ACTIX";
                    to is_reported_by_its_position { equal(strings(&["src/render.rs:1"])) }
                }
            }
            when the_directory_is_in_a_url {
                let text = "// https://github.com/leptos-rs/leptos/blob/main/integrations/axum/src/lib.rs";
                to is_reported_by_its_position { equal(strings(&["src/render.rs:1"])) }

                when it_names_the_other_adapter {
                    let text = "// https://github.com/leptos-rs/leptos/blob/main/integrations/actix/src/lib.rs";
                    to is_reported_by_its_position { equal(strings(&["src/render.rs:1"])) }
                }
            }
        }
        when it_names_actix_and_axum_without_the_crate_of_an_adapter {
            let text = "// server_fn::axum, actix-web and the `{tail}*` of actix";
            to is_not_reported { equal(Vec::<String>::new()) }
        }
        when it_names_other_crates_and_directories_of_leptos {
            let text = "// leptos_ntex, leptos-router and integrations/utils";
            to is_not_reported { equal(Vec::<String>::new()) }
        }
        when the_name_is_divided_between_two_lines {
            let text = "// as leptos-\n// axum does";
            to is_not_reported { equal(Vec::<String>::new()) }
        }
        when the_file_has_several_lines {
            let text = "// one\n// leptos_axum\n// three\n// integrations/actix and leptos_actix";
            to reports_each_line_that_names_one_once { equal(strings(&["src/render.rs:2", "src/render.rs:4"])) }
        }
        when the_file_is_a_specification_under_src {
            let path = "src/tests/answer_destruction.rs";
            to is_reported_by_its_position { equal(strings(&["src/tests/answer_destruction.rs:1"])) }
        }
        when the_file_is_outside_src {
            let path = "README.md";
            to is_not_reported { equal(Vec::<String>::new()) }

            when it_is_a_test_target {
                let path = "tests/routes.rs";
                to is_not_reported { equal(Vec::<String>::new()) }
            }
            when its_path_has_src_after_another_directory {
                let path = "examples/src/main.rs";
                to is_not_reported { equal(Vec::<String>::new()) }
            }
            when its_top_directory_begins_with_src {
                let path = "srcs/lib.rs";
                to is_not_reported { equal(Vec::<String>::new()) }
            }
        }
    }

    // The name of a reference adapter is read wherever it stands in its
    // word: each spelling is crossed with what precedes and what follows it.
    expect(names_not_reported_between_neighbours()) as a_reference_adapter_between_any_neighbours {
        to is_reported { equal(Vec::<String>::new()) }
    }

    expect(versions_in(text, locked, declared)) as a_version_after_the_name_of_a_crate {
        let locked: &[(&str, &str)] = &[("ntex", "4.8.0"), ("ntex-rt", "4.9.0")];
        let declared: &[&str] = &["ntex", "ntex-rt"];
        let text = "built on ntex 4.8.0";

        to is_confirmed_by_the_locked_release { equal(Vec::<String>::new()) }

        when it_names_another_patch_of_the_locked_line {
            let text = "built on ntex 4.8.1";
            to is_reported_with_the_locked_version { equal(strings(&["README.md:1: ntex 4.8.1 (Cargo.lock: 4.8.0)"])) }
        }
        when it_names_the_locked_line {
            let text = "built on ntex 4.8";
            to is_confirmed_by_the_locked_release { equal(Vec::<String>::new()) }
        }
        when it_names_another_line {
            let text = "built on ntex 4.7";
            to is_reported_with_the_locked_version { equal(strings(&["README.md:1: ntex 4.7 (Cargo.lock: 4.8.0)"])) }
        }
        when its_minor_number_begins_the_locked_minor_number {
            let locked: &[(&str, &str)] = &[("ntex", "4.10.0"), ("ntex-rt", "4.9.0")];
            let text = "built on ntex 4.1";
            to is_reported_with_the_locked_version { equal(strings(&["README.md:1: ntex 4.1 (Cargo.lock: 4.10.0)"])) }
        }
        when it_has_one_number {
            let text = "built on ntex 3";
            to is_not_read { equal(Vec::<String>::new()) }
        }
        when a_letter_follows_it {
            let text = "built on ntex 3.12rc";
            to is_not_read { equal(Vec::<String>::new()) }
        }
        when it_is_written_as_a_requirement {
            let text = "ntex <3.12.3, ntex <=3.12.3, ntex >3.12.3, ntex >=3.12.3, ntex =3.12.3, ntex ^3.12.3, ntex ~3.12.3";
            to is_not_compared_after_any_operator { equal(Vec::<String>::new()) }

            when its_crate_is_not_declared {
                let declared: &[&str] = &[];
                to needs_no_declaration { equal(Vec::<String>::new()) }
            }
        }
        when it_is_written_in_a_line_of_a_manifest {
            let text = "ntex = \"~3.12.3\"";
            to is_not_read { equal(Vec::<String>::new()) }
        }
        when the_name_is_followed_by_another_separator {
            when it_is_a_v_after_a_space {
                let text = "built on ntex v3.12.3";
                to is_reported_with_the_locked_version { equal(strings(&["README.md:1: ntex 3.12.3 (Cargo.lock: 4.8.0)"])) }
            }
            when it_is_a_hyphen {
                let text = "see ntex-3.12.3/src/lib.rs";
                to is_reported_with_the_locked_version { equal(strings(&["README.md:1: ntex 3.12.3 (Cargo.lock: 4.8.0)"])) }
            }
            when it_is_an_at_sign {
                let text = "cargo add ntex@3.12.3";
                to is_reported_with_the_locked_version { equal(strings(&["README.md:1: ntex 3.12.3 (Cargo.lock: 4.8.0)"])) }
            }
            when it_is_the_backtick_that_closes_a_code_span {
                let text = "built on `ntex` 3.12.3";
                to is_reported_with_the_locked_version { equal(strings(&["README.md:1: ntex 3.12.3 (Cargo.lock: 4.8.0)"])) }
            }
        }
        when the_name_is_spelled_otherwise {
            when it_is_capitalised {
                let text = "built on Ntex 3.12.3";
                to is_reported_under_the_locked_name { equal(strings(&["README.md:1: ntex 3.12.3 (Cargo.lock: 4.8.0)"])) }
            }
            when it_has_an_underscore_for_a_hyphen {
                let text = "built on ntex_rt 3.17.2";
                to is_reported_under_the_locked_name { equal(strings(&["README.md:1: ntex-rt 3.17.2 (Cargo.lock: 4.9.0)"])) }
            }
        }
        when the_name_ends_a_longer_name {
            let text = "leptos_ntex 3.12, my-ntex 3.12, xntex 3.12";
            to is_not_read { equal(Vec::<String>::new()) }
        }
        when a_longer_name_begins_with_the_name {
            let text = "built on ntex-rt 3.17";
            to is_reported_only_under_the_longer_name { equal(strings(&["README.md:1: ntex-rt 3.17 (Cargo.lock: 4.9.0)"])) }
        }
        when the_line_names_two_versions {
            let text = "ntex-rt 3.17 beside ntex 3.12";
            to reports_them_in_the_order_of_the_line {
                equal(strings(&["README.md:1: ntex-rt 3.17 (Cargo.lock: 4.9.0)", "README.md:1: ntex 3.12 (Cargo.lock: 4.8.0)"]))
            }
        }
        when the_lockfile_holds_two_versions_of_the_crate {
            let locked: &[(&str, &str)] = &[("syn", "1.0.109"), ("syn", "2.0.119")];
            let declared: &[&str] = &["syn"];
            let text = "syn 1.0 and syn 2.0.119";
            to is_confirmed_by_either { equal(Vec::<String>::new()) }

            when it_names_neither {
                let text = "syn 3.0";
                to is_reported_with_both { equal(strings(&["README.md:1: syn 3.0 (Cargo.lock: 1.0.109, 2.0.119)"])) }
            }
        }
        when the_locked_version_has_build_metadata {
            let locked: &[(&str, &str)] = &[("wasi", "0.11.1+wasi-snapshot-preview1")];
            let declared: &[&str] = &["wasi"];
            let text = "wasi 0.11.1";
            to is_confirmed_by_its_numbers { equal(Vec::<String>::new()) }

            when it_names_another_patch {
                let text = "wasi 0.11.2";
                to is_reported_with_the_locked_version { equal(strings(&["README.md:1: wasi 0.11.2 (Cargo.lock: 0.11.1+wasi-snapshot-preview1)"])) }
            }
        }
        when the_crate_is_declared_and_not_locked {
            let declared: &[&str] = &["ntex", "ntex-rt", "ntex-gone"];
            let text = "built on ntex-gone 1.0";
            to is_reported_as_not_locked { equal(strings(&["README.md:1: ntex-gone 1.0 (Cargo.lock: not locked)"])) }
        }
        when the_crate_is_locked_and_not_declared {
            let declared: &[&str] = &["ntex"];
            let text = "ntex 3.12.3 on ntex-rt 4.9.0";
            to names_the_crate_to_declare_in_place_of_the_report {
                equal(strings(&["the rule is written for the crates in `CRATES`; add `ntex-rt` to it"]))
            }
        }
        when the_crate_is_neither_locked_nor_declared {
            let text = "built on tokio 1.0";
            to is_not_read { equal(Vec::<String>::new()) }
        }
        when the_version_begins_the_next_line {
            let text = "built on ntex\n3.12.3 and later";
            to is_reported_on_the_line_of_the_name { equal(strings(&["README.md:1: ntex 3.12.3 (Cargo.lock: 4.8.0)"])) }

            when it_is_the_locked_release {
                let text = "built on ntex\n4.8.0 and later";
                to is_confirmed_by_the_locked_release { equal(Vec::<String>::new()) }
            }
            when the_next_line_is_an_indented_comment {
                when it_is_an_inner_doc_comment {
                    let text = "//! built on ntex\n    //! 3.12.3";
                    to is_reported_on_the_line_of_the_name { equal(strings(&["README.md:1: ntex 3.12.3 (Cargo.lock: 4.8.0)"])) }
                }
                when it_is_an_outer_doc_comment {
                    let text = "/// built on ntex\n    /// 3.12.3";
                    to is_reported_on_the_line_of_the_name { equal(strings(&["README.md:1: ntex 3.12.3 (Cargo.lock: 4.8.0)"])) }
                }
                when it_is_a_line_comment {
                    let text = "// built on ntex\n    // 3.12.3";
                    to is_reported_on_the_line_of_the_name { equal(strings(&["README.md:1: ntex 3.12.3 (Cargo.lock: 4.8.0)"])) }
                }
                when it_is_a_hash_comment {
                    let text = "# built on ntex\n    # 3.12.3";
                    to is_reported_on_the_line_of_the_name { equal(strings(&["README.md:1: ntex 3.12.3 (Cargo.lock: 4.8.0)"])) }
                }
            }
            when the_next_line_is_in_a_block_quote {
                let text = "> built on ntex\n> 3.12.3 and later";
                to is_reported_on_the_line_of_the_name { equal(strings(&["README.md:1: ntex 3.12.3 (Cargo.lock: 4.8.0)"])) }

                when the_quote_is_in_a_doc_comment {
                    let text = "/// > built on ntex\n    /// > 3.12.3";
                    to is_reported_on_the_line_of_the_name { equal(strings(&["README.md:1: ntex 3.12.3 (Cargo.lock: 4.8.0)"])) }
                }
                when the_quote_is_nested {
                    let text = "> > built on ntex\n> > 3.12.3";
                    to is_reported_on_the_line_of_the_name { equal(strings(&["README.md:1: ntex 3.12.3 (Cargo.lock: 4.8.0)"])) }
                }
                when it_is_written_as_a_requirement {
                    let text = "> built on ntex\n> =3.12.3";
                    to is_not_compared { equal(Vec::<String>::new()) }
                }
            }
            when it_is_written_as_a_requirement {
                let text = "built on ntex\n  =3.12.3";
                to is_not_compared { equal(Vec::<String>::new()) }
            }
            when an_operator_that_begins_with_the_quote_marker_begins_the_next_line {
                let text = "built on ntex\n>=3.12.3, and ntex\n>3.12.3";
                to is_not_compared { equal(Vec::<String>::new()) }
            }
            when a_blank_line_comes_between {
                let text = "built on ntex\n\n3.12.3";
                to is_not_read { equal(Vec::<String>::new()) }
            }
            when the_next_line_names_the_crate_and_the_version {
                let text = "built on ntex\nntex 3.12.3";
                to is_reported_once_on_the_next_line { equal(strings(&["README.md:2: ntex 3.12.3 (Cargo.lock: 4.8.0)"])) }
            }
        }
    }

    expect(versions_across(readme, notes)) as a_version_that_begins_the_next_file {
        let readme = "built on ntex";
        let notes = "3.12.3 and later";
        to is_not_read_after_the_name_that_ends_a_file { equal(Vec::<String>::new()) }
    }

    expect(versions_in_a_repository(readme, lock)) as the_versions_in_a_repository {
        let readme = "built on ntex 4.8.0\n";
        let lock = Some(LOCKFILE);
        to are_compared_with_its_lockfile_and_not_read_in_it { equal(Ok(Vec::<String>::new())) }

        when its_readme_names_another_release {
            let readme = "built on ntex 3.12.3\n";
            to are_reported { equal(Ok(strings(&["README.md:1: ntex 3.12.3 (Cargo.lock: 4.8.0)"]))) }
        }
        when it_has_no_lockfile {
            let lock: Option<&str> = None;
            to fail_naming_the_lockfile { equal(Err("Cargo.lock is not read: entity not found".to_string())) }
        }
    }

    expect(quick_start_problems(&read("README.md"), &read("CHANGELOG.md"))) as the_quick_start_requirement {
        to admits_the_newest_release { equal(Vec::<String>::new()) }
    }

    expect(unexecuted_declarations(root())) as the_test_matrix {
        to runs_every_declared_configuration { equal(Vec::<String>::new()) }
    }

    expect(shell_hook_problems(root())) as the_shell_hook_of_the_development_shell {
        to puts_only_the_tree_ahead_of_the_toolchain { equal(Vec::<String>::new()) }
    }

    expect(shell_hook_problems_of(Some(&flake_with_hooks(hooks)))) as a_shell_hook {
        let hooks = &["export PATH=\"$(pwd)/scripts:$PATH\""];
        to admits_its_working_directory_ahead_of_the_path { equal(Vec::<String>::new()) }

        when it_puts_a_directory_of_the_home_ahead_of_the_path {
            let hooks = &["export PATH=\"$HOME/.cargo/bin:$PATH\""];
            to names_that_directory {
                equal(strings(&["flake.nix: the shell hook puts $HOME/.cargo/bin ahead of the PATH of the development shell, where its toolchain is"]))
            }
        }
        when it_puts_a_directory_outside_the_home_ahead_of_the_path {
            let hooks = &["export PATH=\"/opt/bin:$(pwd)/scripts:$PATH\""];
            to names_that_directory {
                equal(strings(&["flake.nix: the shell hook puts /opt/bin ahead of the PATH of the development shell, where its toolchain is"]))
            }
        }
        when it_puts_a_directory_of_the_home_after_the_path {
            let hooks = &["export PATH=\"$PATH:$HOME/.cargo/bin\""];
            to admits_it { equal(Vec::<String>::new()) }
        }
        when it_drops_the_path {
            let hooks = &["export PATH=\"$(pwd)/scripts\""];
            to says_so {
                equal(strings(&["flake.nix: the shell hook drops the PATH of the development shell, where its toolchain is"]))
            }
        }
        when it_fails {
            let hooks = &["echo broken >&2; exit 3"];
            to names_its_exit_status_and_its_error {
                equal(strings(&["flake.nix: the shell hook fails in bash (exit status: 3): broken"]))
            }
        }
        when it_interpolates_a_nix_expression {
            let hooks = &["echo ${pkgs.hello}"];
            to names_the_assumption {
                equal(strings(&["flake.nix: the rule assumes one shell hook, shellHook = '' … '';, without ${ or '' in its text; revisit it for this flake.nix"]))
            }
        }
        when it_escapes_a_character_for_nix {
            let hooks = &["echo ''$HOME"];
            to names_the_assumption {
                equal(strings(&["flake.nix: the rule assumes one shell hook, shellHook = '' … '';, without ${ or '' in its text; revisit it for this flake.nix"]))
            }
        }
        when the_flake_has_no_hook {
            let hooks: &[&str] = &[];
            to names_the_assumption {
                equal(strings(&["flake.nix: the rule assumes one shell hook, shellHook = '' … '';, without ${ or '' in its text; revisit it for this flake.nix"]))
            }
        }
        when the_flake_has_two_hooks {
            let hooks = &["export PATH=\"$(pwd)/scripts:$PATH\""; 2];
            to names_the_assumption {
                equal(strings(&["flake.nix: the rule assumes one shell hook, shellHook = '' … '';, without ${ or '' in its text; revisit it for this flake.nix"]))
            }
        }
    }

    expect(shell_hook_problems_of(None)) as a_directory_without_a_flake {
        to says_it_is_not_read {
            equal(strings(&["flake.nix: not read (No such file or directory (os error 2)); the development shell runs its shell hook there"]))
        }
    }

    expect(workflow_problems(root())) as the_workflows {
        to bound_and_pin_every_job { equal(Vec::<String>::new()) }
    }

    expect(targets_outside_the_package(root())) as the_targets_of_the_manifest {
        to are_in_the_package_except_this_specification { equal(strings(&["test source_claims"])) }
    }

    expect(walked_paths(root()).contains(path)) as the_walk {
        let path = "README.md";
        to reads_the_documents { be_true }

        when the_path_is_a_source_file {
            let path = "src/lib.rs";
            to reads_the_sources { be_true }
        }
        when the_path_is_a_workflow {
            let path = ".github/workflows/rust.yml";
            to reads_the_workflows { be_true }
        }
        when the_path_is_this_specification {
            let path = "tests/source_claims.rs";
            to leaves_out_its_samples { be_false }
        }
    }

    expect(walk_after(after)) as the_walk_of_a_repository {
        let after = AfterStaging::Kept;
        to reads_each_tracked_file {
            equal(Ok(vec![
                ("README.md".to_string(), "the readme\n".to_string()),
                ("src/lib.rs".to_string(), "staged\n".to_string()),
            ]))
        }

        when a_tracked_file_is_rewritten_after_it_is_staged {
            let after = AfterStaging::Rewritten;
            to reads_the_text_of_the_working_tree {
                equal(Ok(vec![
                    ("README.md".to_string(), "the readme\n".to_string()),
                    ("src/lib.rs".to_string(), "rewritten\n".to_string()),
                ]))
            }
        }
        when a_tracked_file_is_removed_from_the_working_tree {
            let after = AfterStaging::Removed;
            to leaves_it_out {
                equal(Ok(vec![("README.md".to_string(), "the readme\n".to_string())]))
            }
        }
        when a_directory_takes_the_place_of_a_tracked_file {
            let after = AfterStaging::ReplacedByADirectory;
            to fails_naming_the_path_that_is_not_a_regular_file {
                equal(Err("the walk assumes tracked files that are UTF-8 text in the working tree; revisit it for src/lib.rs: not a regular file".to_string()))
            }
        }
        when a_symbolic_link_to_nothing_takes_the_place_of_a_tracked_file {
            let after = AfterStaging::ReplacedByALinkToNothing;
            to fails_naming_the_link_whose_target_is_not_found {
                equal(Err("the walk assumes tracked files that are UTF-8 text in the working tree; revisit it for src/lib.rs: entity not found".to_string()))
            }
        }
        when a_tracked_file_is_rewritten_with_bytes_that_are_not_utf8 {
            let after = AfterStaging::RewrittenWithBytesThatAreNotUtf8;
            to fails_naming_the_file_that_is_not_utf8 {
                equal(Err("the walk assumes tracked files that are UTF-8 text in the working tree; revisit it for src/lib.rs: not UTF-8".to_string()))
            }
        }
    }

    expect(markdown_kinds(path)) as the_markdown_of_a_tracked_file {
        let path = "README.md";
        to is_the_document { equal(BTreeSet::from([false])) }

        when the_file_is_a_source_file {
            let path = "src/config.rs";
            to is_its_rustdoc { equal(BTreeSet::from([true])) }
        }
        when the_file_is_neither_markdown_nor_rust {
            let path = "Cargo.toml";
            to is_absent { equal(BTreeSet::<bool>::new()) }
        }
    }

    expect(walked(path)) as a_tracked_path {
        let path = "Cargo.lock";
        to is_walked { be_true }

        when it_is_an_entry_of_the_sensitivity_journal {
            let path = "red/source-positions.toml";
            to is_left_out { be_false }
        }
    }

    expect(numbers(walked_lines(path, text))) as the_walked_lines_of_a_file {
        let path = "CHANGELOG.md";
        let text = CHANGELOG;
        to stop_before_the_first_released_section_of_the_changelog { equal(vec![1, 2, 3, 4, 5, 6]) }

        when the_file_is_another_document {
            let path = "README.md";
            to are_all_of_its_lines { equal(vec![1, 2, 3, 4, 5, 6, 7, 8, 9]) }
        }
        when the_changelog_has_no_released_section {
            let text = "# Changelog\n\n## [Unreleased]\n";
            to panic
        }
    }

    expect(unknown_paths(&[markdown(path, text)], &tracked)) as the_markdown_of_a_document {
        let tracked = strings(&["README.md", "LICENSE-MIT", "src/lib.rs", "src/tests/rendering.rs", ".github/workflows/rust.yml"]);
        let path = "README.md";
        let text = "See [the crate root](src/lib.rs).";

        to reports_nothing_for_a_relative_link_to_a_tracked_file { equal(Vec::<String>::new()) }

        when a_relative_link {
            when it_names_a_directory_of_tracked_files {
                let text = "[tests](src/tests/)";
                to reports_nothing { equal(Vec::<String>::new()) }
            }
            when it_names_a_heading_of_the_document {
                let text = "[license](#license)";
                to reports_nothing { equal(Vec::<String>::new()) }
            }
            when it_is_relative_to_a_document_in_a_directory {
                let path = "src/tests/NOTES.md";
                let text = "[root](../lib.rs), [license](../../LICENSE-MIT)";
                to reports_nothing { equal(Vec::<String>::new()) }
            }
            when it_names_a_file_that_is_not_tracked {
                let text = "[gone](src/gone.rs)";
                to reports_it { equal(vec!["README.md:1: src/gone.rs is not tracked".to_string()]) }
            }
            when it_names_a_line_of_the_file {
                let text = "[root](src/lib.rs#L10)";
                to names_the_forms_the_rule_reads { equal(vec!["README.md:1: src/lib.rs#L10: the rule reads a link to this repository as https://github.com/AlexeyMatskevich/leptos_ntex or as https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/<path> with an optional `#<heading>`, in full or relative to a `.md` file".to_string()]) }
            }
            when it_leaves_the_repository {
                let text = "[up](../../../outside)";
                to names_the_forms_the_rule_reads { equal(vec!["README.md:1: ../../../outside: the rule reads a link to this repository as https://github.com/AlexeyMatskevich/leptos_ntex or as https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/<path> with an optional `#<heading>`, in full or relative to a `.md` file".to_string()]) }
            }
        }
        when a_link_into_this_repository {
            let text = "[lib](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/src/lib.rs)";
            to reports_nothing_when_its_path_is_tracked { equal(Vec::<String>::new()) }

            when the_path_is_a_top_level_file {
                let text = "[license](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/LICENSE-MIT)";
                to reports_nothing { equal(Vec::<String>::new()) }
            }
            when the_path_has_a_heading_fragment {
                let text = "[license](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/README.md#license)";
                to reports_nothing { equal(Vec::<String>::new()) }
            }
            when the_path_is_not_tracked {
                let text = "[gone](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/src/gone.rs)";
                to reports_it { equal(vec!["README.md:1: src/gone.rs is not tracked".to_string()]) }
            }
            when the_path_is_under_a_top_level_directory_that_is_not_declared {
                let text = "[guide](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/docs/guide.md)";
                to reports_it { equal(vec!["README.md:1: docs/guide.md is not tracked".to_string()]) }
            }
            when the_link_is_the_repository_itself {
                let text = "<https://github.com/AlexeyMatskevich/leptos_ntex>";
                to reports_nothing { equal(Vec::<String>::new()) }
            }
        }
        when a_link_names_this_repository_in_another_form {
            when it_uses_http {
                let text = "[link](http://github.com/AlexeyMatskevich/leptos_ntex/blob/master/src/gone.rs)";
                to names_the_forms_the_rule_reads { equal(vec!["README.md:1: http://github.com/AlexeyMatskevich/leptos_ntex/blob/master/src/gone.rs: the rule reads a link to this repository as https://github.com/AlexeyMatskevich/leptos_ntex or as https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/<path> with an optional `#<heading>`, in full or relative to a `.md` file".to_string()]) }
            }
            when it_writes_the_owner_in_another_case {
                let text = "[link](https://github.com/alexeymatskevich/leptos_ntex/blob/master/src/gone.rs)";
                to names_the_forms_the_rule_reads { equal(vec!["README.md:1: https://github.com/alexeymatskevich/leptos_ntex/blob/master/src/gone.rs: the rule reads a link to this repository as https://github.com/AlexeyMatskevich/leptos_ntex or as https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/<path> with an optional `#<heading>`, in full or relative to a `.md` file".to_string()]) }
            }
            when it_goes_through_www {
                let text = "[link](https://www.github.com/AlexeyMatskevich/leptos_ntex/blob/master/src/gone.rs)";
                to names_the_forms_the_rule_reads { equal(vec!["README.md:1: https://www.github.com/AlexeyMatskevich/leptos_ntex/blob/master/src/gone.rs: the rule reads a link to this repository as https://github.com/AlexeyMatskevich/leptos_ntex or as https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/<path> with an optional `#<heading>`, in full or relative to a `.md` file".to_string()]) }
            }
            when it_goes_through_the_raw_file_host {
                let text = "[link](https://raw.githubusercontent.com/AlexeyMatskevich/leptos_ntex/master/src/gone.rs)";
                to names_the_forms_the_rule_reads { equal(vec!["README.md:1: https://raw.githubusercontent.com/AlexeyMatskevich/leptos_ntex/master/src/gone.rs: the rule reads a link to this repository as https://github.com/AlexeyMatskevich/leptos_ntex or as https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/<path> with an optional `#<heading>`, in full or relative to a `.md` file".to_string()]) }
            }
            when it_is_an_ssh_address {
                let text = "[link](git@github.com:AlexeyMatskevich/leptos_ntex.git)";
                to names_the_forms_the_rule_reads { equal(vec!["README.md:1: git@github.com:AlexeyMatskevich/leptos_ntex.git: the rule reads a link to this repository as https://github.com/AlexeyMatskevich/leptos_ntex or as https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/<path> with an optional `#<heading>`, in full or relative to a `.md` file".to_string()]) }
            }
            when it_names_a_tree {
                let text = "[link](https://github.com/AlexeyMatskevich/leptos_ntex/tree/master/src)";
                to names_the_forms_the_rule_reads { equal(vec!["README.md:1: https://github.com/AlexeyMatskevich/leptos_ntex/tree/master/src: the rule reads a link to this repository as https://github.com/AlexeyMatskevich/leptos_ntex or as https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/<path> with an optional `#<heading>`, in full or relative to a `.md` file".to_string()]) }
            }
            when it_names_another_branch {
                let text = "[link](https://github.com/AlexeyMatskevich/leptos_ntex/blob/main/src/lib.rs)";
                to names_the_forms_the_rule_reads { equal(vec!["README.md:1: https://github.com/AlexeyMatskevich/leptos_ntex/blob/main/src/lib.rs: the rule reads a link to this repository as https://github.com/AlexeyMatskevich/leptos_ntex or as https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/<path> with an optional `#<heading>`, in full or relative to a `.md` file".to_string()]) }
            }
            when it_names_a_line {
                let text = "[link](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/src/lib.rs#L10)";
                to names_the_forms_the_rule_reads { equal(vec!["README.md:1: https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/src/lib.rs#L10: the rule reads a link to this repository as https://github.com/AlexeyMatskevich/leptos_ntex or as https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/<path> with an optional `#<heading>`, in full or relative to a `.md` file".to_string()]) }
            }
            when it_has_a_query {
                let text = "[link](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/src/lib.rs?plain=1)";
                to names_the_forms_the_rule_reads { equal(vec!["README.md:1: https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/src/lib.rs?plain=1: the rule reads a link to this repository as https://github.com/AlexeyMatskevich/leptos_ntex or as https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/<path> with an optional `#<heading>`, in full or relative to a `.md` file".to_string()]) }
            }
            when it_names_an_issue {
                let text = "[issue](https://github.com/AlexeyMatskevich/leptos_ntex/issues/1)";
                to names_the_forms_the_rule_reads { equal(vec!["README.md:1: https://github.com/AlexeyMatskevich/leptos_ntex/issues/1: the rule reads a link to this repository as https://github.com/AlexeyMatskevich/leptos_ntex or as https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/<path> with an optional `#<heading>`, in full or relative to a `.md` file".to_string()]) }
            }
            when it_compares_two_releases {
                let text = "[changes](https://github.com/AlexeyMatskevich/leptos_ntex/compare/v0.7.1...v0.8.0)";
                to names_the_forms_the_rule_reads { equal(vec!["README.md:1: https://github.com/AlexeyMatskevich/leptos_ntex/compare/v0.7.1...v0.8.0: the rule reads a link to this repository as https://github.com/AlexeyMatskevich/leptos_ntex or as https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/<path> with an optional `#<heading>`, in full or relative to a `.md` file".to_string()]) }
            }
            when it_ends_with_a_slash {
                let text = "[link](https://github.com/AlexeyMatskevich/leptos_ntex/)";
                to names_the_forms_the_rule_reads { equal(vec!["README.md:1: https://github.com/AlexeyMatskevich/leptos_ntex/: the rule reads a link to this repository as https://github.com/AlexeyMatskevich/leptos_ntex or as https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/<path> with an optional `#<heading>`, in full or relative to a `.md` file".to_string()]) }
            }
        }
        when a_link_names_another_site {
            let text = "[axum](https://github.com/leptos-rs/leptos/blob/main/integrations/axum/src/lib.rs), <https://docs.rs/ntex>";
            to reports_nothing { equal(Vec::<String>::new()) }
        }
        when a_code_span {
            let text = "the crate root, `src/lib.rs`";
            to reports_nothing_when_it_is_tracked { equal(Vec::<String>::new()) }

            when it_names_a_directory_of_tracked_files {
                let text = "under `src/tests/` and `.github`";
                to reports_nothing { equal(Vec::<String>::new()) }
            }
            when it_names_a_tracked_top_level_file {
                let text = "`LICENSE-MIT`";
                to reports_nothing { equal(Vec::<String>::new()) }
            }
            when it_names_a_file_that_is_not_tracked {
                let text = "`src/gone.rs`";
                to reports_it { equal(vec!["README.md:1: src/gone.rs is not tracked".to_string()]) }
            }
            when it_names_a_declared_directory_without_tracked_files {
                let text = "`scripts/setup.sh`";
                to reports_it { equal(vec!["README.md:1: scripts/setup.sh is not tracked".to_string()]) }
            }
            when it_is_on_a_later_line {
                let text = "An intro.\n\nSee `src/gone.rs`.";
                to reports_its_line { equal(vec!["README.md:3: src/gone.rs is not tracked".to_string()]) }
            }
            when it_is_a_path_followed_by_arguments {
                let text = "run `scripts/red <name>`";
                to reports_nothing { equal(Vec::<String>::new()) }
            }
            when it_is_a_path_followed_by_words {
                let text = "`src/gone.rs and more`";
                to reports_nothing { equal(Vec::<String>::new()) }
            }
            when it_names_a_top_level_name_that_is_not_tracked {
                let text = "`TODO.md`";
                to reports_nothing { equal(Vec::<String>::new()) }
            }
            when it_names_a_path_under_a_top_level_directory_that_is_not_declared {
                let text = "`docs/guide.md`";
                to reports_nothing { equal(Vec::<String>::new()) }
            }
            when it_names_a_path_inside_another_crate {
                let text = "`ntex-3.12.3/src/http/h1/dispatcher.rs`";
                to reports_nothing { equal(Vec::<String>::new()) }
            }
        }
        when a_path_is_written_outside_a_link_and_a_code_span {
            let text = "see src/gone.rs\n\n```text\nsrc/gone.rs\n```\n";
            to reports_nothing { equal(Vec::<String>::new()) }
        }
        when a_tracked_path_has_whitespace {
            let tracked = strings(&["README.md", "src/lib.rs", "src/a b.rs"]);
            to names_the_assumption {
                equal(vec![
                    "the rule is written for tracked paths without whitespace; revisit it for `src/a b.rs`".to_string(),
                ])
            }
        }
        when files_are_tracked_under_top_level_directories_that_are_not_declared {
            let tracked = strings(&["README.md", "src/lib.rs", "tools/x.sh", "docs/y.md"]);
            to names_the_directories_to_declare {
                equal(vec![
                    "the rule is written for the top-level directories in `DIRECTORIES`; add `docs`, `tools` to it".to_string(),
                ])
            }
        }
    }

    expect(unknown_paths(&rustdoc("src/lib.rs", source), &tracked)) as the_rustdoc_of_a_source_file {
        let tracked = strings(&["README.md", "src/lib.rs"]);
        let source = "/// The crate root, `src/lib.rs`.\nfn root() {}\n";

        to reports_nothing_for_a_tracked_path { equal(Vec::<String>::new()) }

        when an_item_comment_names_a_path_that_is_not_tracked {
            let source = "fn a() {}\n\n/// See `src/gone.rs`.\nfn b() {}\n";
            to reports_its_line { equal(vec!["src/lib.rs:3: src/gone.rs is not tracked".to_string()]) }
        }
        when a_module_comment_names_a_path_that_is_not_tracked {
            let source = "//! An intro.\n//!\n//! See `src/gone.rs`.\n";
            to reports_its_line { equal(vec!["src/lib.rs:3: src/gone.rs is not tracked".to_string()]) }
        }
        when a_comment_inside_a_macro_invocation_names_a_path_that_is_not_tracked {
            let source = "lets_expect! {\n    /// See `src/gone.rs`.\n    expect(1) { to be_one { equal(1) } }\n}\n";
            to reports_its_line { equal(vec!["src/lib.rs:2: src/gone.rs is not tracked".to_string()]) }
        }
        when a_link_into_this_repository_names_a_path_that_is_not_tracked {
            let source = "/// See [the removed\n/// file](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/src/gone.rs).\nfn a() {}\n";
            to reports_the_line_where_the_link_begins { equal(vec!["src/lib.rs:1: src/gone.rs is not tracked".to_string()]) }
        }
        when a_link_names_this_repository_in_another_form {
            let source = "/// [sources](https://github.com/AlexeyMatskevich/leptos_ntex/tree/master/src)\nfn a() {}\n";
            to names_the_forms_the_rule_reads {
                equal(vec![
                    "src/lib.rs:1: https://github.com/AlexeyMatskevich/leptos_ntex/tree/master/src: the rule reads a link to this repository as https://github.com/AlexeyMatskevich/leptos_ntex or as https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/<path> with an optional `#<heading>`, in full or relative to a `.md` file".to_string(),
                ])
            }
        }
        when a_link_target_is_a_rust_path {
            let source = "/// See [`root`](crate::root), [`mode`](Self::mode) and [`SsrMode`](leptos_router::SsrMode).\nfn a() {}\n";
            to reports_nothing { equal(Vec::<String>::new()) }
        }
        when a_link_target_is_a_url_of_another_site {
            let source = "/// See [ntex](https://docs.rs/ntex) and <mailto:someone@example.com>.\nfn a() {}\n";
            to reports_nothing { equal(Vec::<String>::new()) }
        }
        when a_link_target_is_neither_a_rust_path_nor_a_url {
            when it_is_a_tracked_file {
                let source = "/// See [it](src/lib.rs).\nfn a() {}\n";
                to reports_it { equal(vec!["src/lib.rs:1: src/lib.rs is a rustdoc link target that is neither a Rust path nor a URL".to_string()]) }
            }
            when it_is_a_file_that_is_not_tracked {
                let source = "/// See [it](src/gone.rs).\nfn a() {}\n";
                to reports_it { equal(vec!["src/lib.rs:1: src/gone.rs is a rustdoc link target that is neither a Rust path nor a URL".to_string()]) }
            }
            when it_goes_through_the_parent_directory {
                let source = "/// See [it](../README.md).\nfn a() {}\n";
                to reports_it { equal(vec!["src/lib.rs:1: ../README.md is a rustdoc link target that is neither a Rust path nor a URL".to_string()]) }
            }
            when it_is_a_top_level_file_without_an_extension {
                let source = "/// See [it](LICENSE-MIT).\nfn a() {}\n";
                to reports_it { equal(vec!["src/lib.rs:1: LICENSE-MIT is a rustdoc link target that is neither a Rust path nor a URL".to_string()]) }
            }
            when it_is_a_fragment {
                let source = "/// See [it](#anchor).\nfn a() {}\n";
                to reports_it { equal(vec!["src/lib.rs:1: #anchor is a rustdoc link target that is neither a Rust path nor a URL".to_string()]) }
            }
            when it_is_an_item_with_a_disambiguator {
                let source = "/// See [it](fn@root).\nfn a() {}\n";
                to reports_it { equal(vec!["src/lib.rs:1: fn@root is a rustdoc link target that is neither a Rust path nor a URL".to_string()]) }
            }
            when it_is_a_function_written_with_parentheses {
                let source = "/// See [it](root()).\nfn a() {}\n";
                to reports_it { equal(vec!["src/lib.rs:1: root() is a rustdoc link target that is neither a Rust path nor a URL".to_string()]) }
            }
            when it_is_a_macro_written_with_a_bang {
                let source = "/// See [it](root!).\nfn a() {}\n";
                to reports_it { equal(vec!["src/lib.rs:1: root! is a rustdoc link target that is neither a Rust path nor a URL".to_string()]) }
            }
        }
        when a_line_comment_names_a_path_that_is_not_tracked {
            let source = "// See `src/gone.rs`.\nfn a() {}\n";
            to reports_nothing { equal(Vec::<String>::new()) }
        }
        when a_doc_attribute_includes_a_file {
            let source = "#![doc = include_str!(\"../GONE.md\")]\n";
            to reports_nothing { equal(Vec::<String>::new()) }
        }
    }

    expect(untracked_paths(&repository)) as a_repository_whose_readme_links {
        let repository = repository_with(&[("README.md", "[notes](NOTES.md)\n"), ("src/lib.rs", "")], untracked);
        let untracked: &[(&str, &str)] = &[];

        to reports_a_file_that_is_not_on_disk { equal(vec!["README.md:1: NOTES.md is not tracked".to_string()]) }

        when the_file_is_on_disk_but_not_tracked {
            let untracked: &[(&str, &str)] = &[("NOTES.md", "# Notes\n")];
            to reports_it { equal(vec!["README.md:1: NOTES.md is not tracked".to_string()]) }
        }
    }

    expect(names_a_position(text)) as a_line_of_text {
        let text = "the default arm is unreachable";
        to names_no_position { be_false }

        when it_names_a_source_position {
            let text = "see ntex-3.12.3/src/web/route.rs:35-43";
            to names_a_position { be_true }
        }
        when it_names_a_position_in_a_lockfile {
            let text = "flake.lock:3";
            to names_a_position { be_true }
        }
        when it_names_a_position_in_a_text_file {
            let text = "notes.txt:3";
            to names_a_position { be_true }
        }
        when it_names_a_file_followed_by_a_colon_and_words {
            let text = "src/lib.rs: the crate root";
            to names_no_position { be_false }
        }
        when it_names_a_line_in_words {
            let text = "the default's None arm on line 205";
            to names_no_position { be_false }
        }
        when the_extension_is_not_one_of_the_declared_extensions {
            let text = "notes.adoc:3";
            to names_no_position { be_false }

            when it_is_a_host_name_and_a_port {
                let text = "example.com:443";
                to names_no_position { be_false }
            }
            when it_is_an_address_and_a_port {
                let text = "127.0.0.1:8080";
                to names_no_position { be_false }
            }
        }
    }

    expect(numbered_positions(&repository)) as a_repository_whose_text_names {
        let repository = repository_with(&[("README.md", text), (file, "")], &[]);
        let file = "src/lib.rs";
        let text = "see setup.sh:3";

        to reports_a_position_of_a_declared_extension_without_tracked_files { equal(vec!["README.md:1".to_string()]) }

        when a_tracked_file_has_an_extension_that_is_not_declared {
            let file = "guide.adoc";
            to names_the_extensions_to_declare {
                equal(vec!["the rule is written for the extensions in `EXTENSIONS`; add `adoc` to it".to_string()])
            }
        }
    }

    expect(quick_start_problems(readme, changelog)) as a_quick_start {
        let changelog = CHANGELOG;
        let readme = "```toml\n[dependencies]\nleptos-ntex-unofficial = \"0.8\"\n```\n";
        to admits_the_newest_release { equal(Vec::<String>::new()) }

        when the_requirement_is_a_table_with_a_version {
            let readme = "leptos-ntex-unofficial = { version = \"0.8\", features = [\"tracing\"] }\n";
            to admits_the_newest_release { equal(Vec::<String>::new()) }
        }
        when the_requirement_names_the_newest_release {
            let readme = "leptos-ntex-unofficial = \"0.8.0\"\n";
            to admits_the_newest_release { equal(Vec::<String>::new()) }
        }
        when the_newest_release_is_a_later_patch_of_the_named_line {
            let changelog = "## [Unreleased]\n\n## [0.8.1] - 2026-10-01\n";
            to admits_the_newest_release { equal(Vec::<String>::new()) }
        }
        when the_requirement_names_an_earlier_line {
            let readme = "```toml\n[dependencies]\nleptos-ntex-unofficial = \"0.7\"\n```\n";
            to names_the_requirement_to_write {
                equal(vec![
                    "README.md:3: \"0.7\" does not admit 0.8.0, the newest release in CHANGELOG.md; write leptos-ntex-unofficial = \"0.8\"".to_string(),
                ])
            }
        }
        when the_requirement_names_an_unreleased_line {
            let readme = "leptos-ntex-unofficial = \"0.9\"\n";
            to names_the_requirement_to_write {
                equal(vec![
                    "README.md:1: \"0.9\" does not admit 0.8.0, the newest release in CHANGELOG.md; write leptos-ntex-unofficial = \"0.8\"".to_string(),
                ])
            }
        }
        when the_readme_names_the_package_only_in_prose {
            let readme = "| `leptos_actix` | `leptos-ntex-unofficial` |\n";
            to names_the_requirement_to_write {
                equal(vec![
                    "README.md writes no requirement on leptos-ntex-unofficial; write leptos-ntex-unofficial = \"0.8\"".to_string(),
                ])
            }
        }
        when the_readme_writes_two_requirements {
            let readme = "leptos-ntex-unofficial = \"0.8\"\nleptos-ntex-unofficial = \"0.8.0\"\n";
            to names_the_assumption {
                equal(vec![
                    "the rule assumes one requirement on leptos-ntex-unofficial in README.md; revisit it".to_string(),
                ])
            }
        }
        when the_requirement_is_not_a_caret_requirement {
            let readme = "leptos-ntex-unofficial = \">=0.8\"\n";
            to names_the_assumption {
                equal(vec![
                    "README.md:1: the rule assumes a caret requirement; revisit it for \">=0.8\"".to_string(),
                ])
            }
        }
        when the_requirement_is_a_table_without_a_version {
            let readme = "leptos-ntex-unofficial = { path = \"../..\" }\n";
            to names_the_assumption {
                equal(vec![
                    "README.md:1: the rule assumes a requirement written as a string or as a table with a `version`; revisit it".to_string(),
                ])
            }
        }
        when the_changelog_has_no_released_section {
            let changelog = "## [Unreleased]\n";
            to names_the_assumption {
                equal(vec!["CHANGELOG.md: the rule assumes a `## [<version>]` heading; revisit it".to_string()])
            }
        }
        when a_changelog_heading_names_no_version {
            let changelog = "## [Unreleased]\n\n## [Next]\n\n## [0.8.0] - 2026-09-13\n";
            to names_the_assumption {
                equal(vec![
                    "CHANGELOG.md: the rule assumes `## [Unreleased]` and `## [<version>]` headings; revisit it for `## [Next]`".to_string(),
                ])
            }
        }
    }
}
