//! The `static`s of a source and their width, the files of src/ that an
//! application is built from, and the disagreements of a table of state with
//! the declarations.

use super::{
    cfg_attr_arguments, excludes_production,
    support::modules::{ROOT, file_of},
    tokens_of,
};
use proc_macro2::{Delimiter, Spacing, TokenStream, TokenTree};
use syn::Meta;

/// How many instances of a `static` a process has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Width {
    /// One for the process.
    Process,
    /// One for each thread: the `static` stands at the level of the body of
    /// a `thread_local!` call.
    Thread,
}

impl Width {
    pub(super) fn word(self) -> &'static str {
        match self {
            Width::Process => "process",
            Width::Thread => "thread",
        }
    }
}

/// A `static` declared outside test code.
#[derive(Clone, Debug)]
pub(super) struct Declared {
    pub(super) file: String,
    /// The line of its name.
    pub(super) line: usize,
    pub(super) name: String,
    pub(super) width: Width,
}

/// The `static`s that the walk met outside test code.
#[derive(Default)]
pub(super) struct Statics {
    /// Each `static NAME:` or `static mut NAME:` outside the body of a macro,
    /// in the order of the walk.
    pub(super) declared: Vec<Declared>,
    /// Each other shape that the rule on state does not read, as
    /// `<file>, line <line>: <shape>`.
    pub(super) outside: Vec<String>,
}

/// Where a level of token trees stands with respect to macros.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Code that is not the input of a macro.
    Code,
    /// The body of a `thread_local!` call of std, at its own level.
    ThreadLocal,
    /// The input of a macro, which decides what becomes of it.
    Macro,
}

/// What one level of token trees tells about the `static`s and the module
/// declarations at it, and whether it is test code.
pub(super) struct Level {
    place: Place,
    /// Whether this level is the whole text of a file.
    root: bool,
    /// Whether this level is in the body of a test module; only
    /// [`Level::group`] makes it true.
    test_code: bool,
}

impl Level {
    /// The level of the text of a file.
    pub(super) fn file() -> Level {
        Level {
            place: Place::Code,
            root: true,
            test_code: false,
        }
    }

    /// The level of the content of an attribute at this level, which is the
    /// input of the attribute.
    pub(super) fn attribute(&self) -> Level {
        Level {
            place: Place::Macro,
            root: false,
            test_code: self.test_code,
        }
    }

    pub(super) fn test_code(&self) -> bool {
        self.test_code
    }

    /// Reads `trees[index]` of `file`; outside test code, a `static` keyword
    /// that is not the end of a lifetime, a `mod` below the level of the
    /// file, the name `thread_local` and a raw identifier go to `found`.
    pub(super) fn read(&self, file: &str, trees: &[TokenTree], index: usize, found: &mut Statics) {
        let test_code = self.test_code;
        let Some(TokenTree::Ident(ident)) = trees.get(index) else {
            return;
        };
        // The walk compares names as they are written, and `r#name` is not
        // equal to `name`.
        let name = ident.to_string();
        if name.starts_with("r#") {
            if !test_code {
                found.outside.push(format!(
                    "{file}, line {}: the raw identifier `{name}`",
                    ident.span().start().line
                ));
            }
            return;
        }
        if ident == "thread_local" && !test_code {
            if !is_call(trees, index) {
                found.outside.push(format!(
                    "{file}, line {}: the name `thread_local` outside a call",
                    ident.span().start().line
                ));
            }
            return;
        }
        if ident == "mod" && !test_code && !self.root {
            match (trees.get(index + 1), trees.get(index + 2)) {
                (Some(TokenTree::Ident(_)), Some(TokenTree::Group(body)))
                    if body.delimiter() == Delimiter::Brace => {}
                (Some(TokenTree::Ident(name)), Some(TokenTree::Punct(semicolon)))
                    if semicolon.as_char() == ';' =>
                {
                    found.outside.push(format!(
                        "{file}, line {}: module `{name}` declared inside an item",
                        name.span().start().line
                    ));
                }
                _ => found.outside.push(format!(
                    "{file}, line {}: a `mod` that is not of the form `mod NAME {{ .. }}`",
                    ident.span().start().line
                )),
            }
            return;
        }
        if ident != "static" || test_code {
            return;
        }
        if let Some(TokenTree::Punct(quote)) =
            index.checked_sub(1).and_then(|before| trees.get(before))
            && quote.as_char() == '\''
        {
            return;
        }
        let mut next = index + 1;
        if let Some(TokenTree::Ident(word)) = trees.get(next)
            && word == "mut"
        {
            next += 1;
        }
        match (trees.get(next), trees.get(next + 1)) {
            (Some(TokenTree::Ident(name)), Some(TokenTree::Punct(colon)))
                if colon.as_char() == ':' && colon.spacing() == Spacing::Alone =>
            {
                let width = match self.place {
                    Place::Code => Width::Process,
                    Place::ThreadLocal => Width::Thread,
                    Place::Macro => {
                        found.outside.push(format!(
                            "{file}, line {}: `{name}` is declared in the body of a macro",
                            name.span().start().line
                        ));
                        return;
                    }
                };
                found.declared.push(Declared {
                    file: file.to_owned(),
                    line: name.span().start().line,
                    name: name.to_string(),
                    width,
                });
            }
            _ => found.outside.push(format!(
                "{file}, line {}: a `static` that is not of the form `static NAME:`",
                ident.span().start().line
            )),
        }
    }

    /// The level of the group at `trees[index]` of this level, which is the
    /// body of a test module when `test_module` holds. Below the input of a
    /// macro everything is the input of a macro, and the body of a test
    /// module there is not test code, since the macro may drop the attribute.
    pub(super) fn group(&self, trees: &[TokenTree], index: usize, test_module: bool) -> Level {
        let place = match self.place {
            Place::ThreadLocal => Place::Macro,
            Place::Macro => Place::Macro,
            Place::Code if is_std_thread_local_body(trees, index) => Place::ThreadLocal,
            Place::Code if is_macro_input(trees, index) => Place::Macro,
            Place::Code => Place::Code,
        };
        Level {
            place,
            root: false,
            test_code: self.test_code || (test_module && self.place == Place::Code),
        }
    }
}

pub(super) fn is_punct(tree: Option<&TokenTree>, char: char) -> bool {
    matches!(tree, Some(TokenTree::Punct(punct)) if punct.as_char() == char)
}

/// Whether the trees before `trees[index]` end with `::`.
fn after_path_separator(trees: &[TokenTree], index: usize) -> bool {
    index >= 2 && is_punct(trees.get(index - 1), ':') && is_punct(trees.get(index - 2), ':')
}

/// Whether the identifier at `trees[index]` is followed by `!` and a group.
fn is_call(trees: &[TokenTree], index: usize) -> bool {
    is_punct(trees.get(index + 1), '!') && matches!(trees.get(index + 2), Some(TokenTree::Group(_)))
}

/// Whether the group at `trees[index]` is the body of a call of
/// `thread_local!`, `std::thread_local!` or `::std::thread_local!`.
fn is_std_thread_local_body(trees: &[TokenTree], index: usize) -> bool {
    let Some(name) = index.checked_sub(2) else {
        return false;
    };
    if !matches!(&trees[name], TokenTree::Ident(ident) if ident == "thread_local")
        || !is_call(trees, name)
    {
        return false;
    }
    if !after_path_separator(trees, name) {
        return true;
    }
    let Some(std) = name.checked_sub(3) else {
        return false;
    };
    matches!(&trees[std], TokenTree::Ident(ident) if ident == "std")
        && (!after_path_separator(trees, std)
            || !matches!(
                std.checked_sub(3).and_then(|before| trees.get(before)),
                Some(TokenTree::Ident(_))
            ))
}

/// Whether the group at `trees[index]` follows `NAME !` (a call of a macro) or
/// `NAME ! NAME` (the definition of a macro by `macro_rules!`).
fn is_macro_input(trees: &[TokenTree], index: usize) -> bool {
    let ident =
        |at: Option<usize>| matches!(at.and_then(|at| trees.get(at)), Some(TokenTree::Ident(_)));
    let bang = |at: Option<usize>| is_punct(at.and_then(|at| trees.get(at)), '!');
    (bang(index.checked_sub(1)) && ident(index.checked_sub(2)))
        || (ident(index.checked_sub(1))
            && bang(index.checked_sub(2))
            && ident(index.checked_sub(3)))
}

/// How the specifications keep the leaves of one test binary apart at a
/// `static`.
#[derive(Clone, Copy, Debug)]
pub(super) enum Isolation {
    /// Each thread has its own; a leaf runs on threads of its own.
    Thread,
    /// The state is kept by a key that a leaf owns (a site root, a path).
    Key,
    /// The object only gives out identities; no leaf reads which.
    Identities,
    /// A lock: leaves only wait for each other at it; no outcome reads its
    /// state.
    Waits,
    /// One state for the process. The test target that it names plays each
    /// of its states in a fresh child process; a leaf of another binary reads
    /// of the object only what no other leaf changes.
    Process(&'static str),
}

/// The files of src/ that an application is built from, and the module
/// declarations outside the area of [`production_files`].
#[derive(Debug, PartialEq)]
pub(super) struct Reach {
    /// The files, depth first in the order of their declarations.
    pub(super) files: Vec<String>,
    /// Each declaration outside the area, as `<file>, line <line>: <shape>`.
    pub(super) outside: Vec<String>,
}

/// src/lib.rs and the files that its module declarations reach by
/// [`file_of`], directly or through the files that they reach, with `read` giving the text of a path
/// of the package; the declarations below the top level of a file are not
/// followed. A declaration or a file under a `cfg` whose predicate
/// [`excludes_production`] is not read, nor anything that it declares.
pub(super) fn production_files(read: impl Fn(&str) -> Option<String>) -> Reach {
    let mut reach = Reach {
        files: Vec::new(),
        outside: Vec::new(),
    };
    let text = read(ROOT).expect("src/lib.rs is readable");
    reach_file(ROOT, &text, &read, &mut reach);
    reach
}

fn reach_file(file: &str, text: &str, read: &impl Fn(&str) -> Option<String>, reach: &mut Reach) {
    let parsed =
        syn::parse_file(text).unwrap_or_else(|error| panic!("{file} does not parse: {error}"));
    if excludes_production_by(&parsed.attrs) {
        return;
    }
    reach.files.push(file.to_owned());
    for item in &parsed.items {
        let syn::Item::Mod(module @ syn::ItemMod { content: None, .. }) = item else {
            continue;
        };
        if excludes_production_by(&module.attrs) {
            continue;
        }
        let name = module.ident.to_string();
        let line = module.ident.span().start().line;
        if module
            .attrs
            .iter()
            .any(|attribute| attribute.path().is_ident("path"))
        {
            reach.outside.push(format!(
                "{file}, line {line}: module `{name}` with a `path` attribute"
            ));
            continue;
        }
        if module.attrs.iter().any(applied_cfg_attr) {
            reach.outside.push(format!(
                "{file}, line {line}: module `{name}` with a `cfg_attr` attribute that an application applies"
            ));
            continue;
        }
        match file_of(file, &name, read) {
            Some((path, text)) => reach_file(&path, &text, read, reach),
            None => reach
                .outside
                .push(format!("{file}, line {line}: module `{name}` has no file")),
        }
    }
}

/// Whether `attributes` hold a `cfg` whose predicate [`excludes_production`].
fn excludes_production_by(attributes: &[syn::Attribute]) -> bool {
    attributes.iter().any(|attribute| {
        attribute.path().is_ident("cfg")
            && attribute
                .parse_args::<Meta>()
                .is_ok_and(|predicate| excludes_production(&predicate))
    })
}

/// Whether `attribute` is a `cfg_attr` whose predicate does not
/// [`excludes_production`] or cannot be read.
fn applied_cfg_attr(attribute: &syn::Attribute) -> bool {
    if !attribute.path().is_ident("cfg_attr") {
        return false;
    }
    let Meta::List(list) = &attribute.meta else {
        return true;
    };
    let predicate = syn::parse::Parser::parse2(cfg_attr_arguments, list.tokens.clone())
        .ok()
        .and_then(|arguments| arguments.into_iter().next())
        .and_then(|predicate| syn::parse2::<Meta>(predicate).ok());
    !predicate.is_some_and(|predicate| excludes_production(&predicate))
}

/// Each disagreement between `declared` and `rows`, as a sentence. The k-th
/// declaration of a name in a file pairs with the k-th row of that file and
/// name; the unit of a pair must suit the width of the declaration, and the
/// target that a [`Isolation::Process`] row names must be a test target
/// whose text, as `read` gives it, [`calls_process_fresh`].
pub(super) fn disagreements(
    declared: &[Declared],
    rows: &[(&str, &str, Isolation)],
    read: impl Fn(&str) -> Option<String>,
) -> Vec<String> {
    let mut found = Vec::new();
    let mut paired = vec![false; rows.len()];
    for state in declared {
        let place = format!("{}, line {}: `{}`", state.file, state.line, state.name);
        let row = rows
            .iter()
            .zip(paired.iter_mut())
            .find(|((file, name, _), paired)| {
                !**paired && *file == state.file && *name == state.name
            });
        let Some(((_, _, unit), paired)) = row else {
            found.push(format!("{place} is declared and has no row"));
            continue;
        };
        *paired = true;
        match (unit, state.width) {
            (Isolation::Thread, Width::Thread)
            | (
                Isolation::Key | Isolation::Identities | Isolation::Waits | Isolation::Process(_),
                Width::Process,
            ) => {}
            (Isolation::Thread, Width::Process) => found.push(format!(
                "{place} is one for the process, and its row gives each thread its own"
            )),
            (
                Isolation::Key | Isolation::Identities | Isolation::Waits | Isolation::Process(_),
                Width::Thread,
            ) => found.push(format!(
                "{place} is one for each thread, and its row says otherwise"
            )),
        }
    }
    for ((file, name, unit), paired) in rows.iter().zip(paired) {
        if !paired {
            found.push(format!("{file} `{name}` has a row and is not declared"));
        }
        if let Isolation::Process(target) = unit {
            let in_tests = target
                .strip_prefix("tests/")
                .and_then(|rest| rest.strip_suffix(".rs"))
                .is_some_and(|stem| !stem.is_empty() && !stem.contains('/'));
            let problem = match read(target) {
                _ if !in_tests => Some("is not a test target"),
                None => Some("is not a file"),
                Some(text) if !calls_process_fresh(target, &text) => {
                    Some("starts no fresh process")
                }
                Some(_) => None,
            };
            if let Some(problem) = problem {
                found.push(format!("{file} `{name}` names {target}, which {problem}"));
            }
        }
    }
    found
}

/// Whether the tokens of `text`, at any depth, hold a call
/// `process::fresh(..)` or `process::fresh_within(..)`.
fn calls_process_fresh(target: &str, text: &str) -> bool {
    fn holds(tokens: TokenStream) -> bool {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        trees.iter().enumerate().any(|(index, tree)| {
            matches!(tree, TokenTree::Ident(ident) if ident == "process")
                && is_punct(trees.get(index + 1), ':')
                && is_punct(trees.get(index + 2), ':')
                && matches!(
                    trees.get(index + 3),
                    Some(TokenTree::Ident(ident)) if ident == "fresh" || ident == "fresh_within"
                )
                && matches!(
                    trees.get(index + 4),
                    Some(TokenTree::Group(arguments)) if arguments.delimiter() == Delimiter::Parenthesis
                )
        }) || trees.iter().any(|tree| matches!(tree, TokenTree::Group(group) if holds(group.stream())))
    }
    holds(tokens_of(target, text))
}
