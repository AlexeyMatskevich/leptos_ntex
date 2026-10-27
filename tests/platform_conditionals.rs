//! Where the library sources test the target they are built for.
//!
//! The area of these specifications is the `.rs` files under src/
//! ([`library_sources`]), read as tokens with `proc-macro2`, so the walk
//! also reaches the bodies of macro calls. In that area it reads the
//! predicate of each `cfg` attribute, of each `cfg_attr` attribute,
//! including a `cfg` or `cfg_attr` among the attributes that a `cfg_attr`
//! applies, and of each `cfg!` call ([`walk`]); [`allowed`] states which of
//! them may stand outside src/platform.rs.
//!
//! Outside the area, and reported by [`Walk::outside`] so that a leaf fails
//! when one appears: a predicate that `syn` does not parse as a meta item,
//! such as one that a macro builds from its arguments, a `cfg_attr` without
//! arguments, a `cfg_attr` whose arguments `syn` does not parse, a `path`
//! attribute without a string value, and an `include!` call. A module file that a `#[path]` attribute names outside src/ is not
//! walked; [`Walk::modules_outside`] lists them.

use lets_expect::*;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use std::path::{Path, PathBuf};
use syn::{Meta, MetaList, MetaNameValue, Token, parse::ParseStream, punctuated::Punctuated};

/// The atoms of a predicate, besides `feature = ".."`, that name how the
/// library is built rather than the target it is built for.
const BUILD_ATOMS: [&str; 4] = ["test", "doctest", "debug_assertions", "docsrs"];

/// The only file of src/ whose predicates may name the target.
const PLATFORM_MODULE: &str = "src/platform.rs";

/// What the walk of the library sources found.
#[derive(Default)]
struct Walk {
    /// Each predicate as `<file>:<line> <predicate>`, with the whitespace of
    /// the predicate removed, and whether [`allowed`] allows it.
    conditionals: Vec<(String, bool)>,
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
    let mut walk = Walk::default();
    for file in library_sources() {
        let text = std::fs::read_to_string(root().join(&file)).expect("a source is UTF-8");
        let tokens: TokenStream = text
            .parse()
            .unwrap_or_else(|error| panic!("{file} is not a token stream: {error}"));
        walk.tokens(&file, tokens);
    }
    walk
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

impl Walk {
    fn tokens(&mut self, file: &str, tokens: TokenStream) {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        let mut index = 0;
        while index < trees.len() {
            let tree = &trees[index];
            let line = tree.span().start().line;
            match tree {
                TokenTree::Punct(punct) if punct.as_char() == '#' => {
                    let mut next = index + 1;
                    if let Some(TokenTree::Punct(bang)) = trees.get(next)
                        && bang.as_char() == '!'
                    {
                        next += 1;
                    }
                    if let Some(TokenTree::Group(group)) = trees.get(next)
                        && group.delimiter() == Delimiter::Bracket
                    {
                        self.attribute(file, line, group.stream());
                        index = next + 1;
                        continue;
                    }
                }
                TokenTree::Ident(ident) if ident == "cfg" => {
                    if let (Some(TokenTree::Punct(bang)), Some(TokenTree::Group(group))) =
                        (trees.get(index + 1), trees.get(index + 2))
                        && bang.as_char() == '!'
                    {
                        self.predicate(file, line, group.stream());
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
                TokenTree::Group(group) => self.tokens(file, group.stream()),
                _ => {}
            }
            index += 1;
        }
    }

    /// The content of `#[..]` or `#![..]`.
    fn attribute(&mut self, file: &str, line: usize, tokens: TokenStream) {
        let trees: Vec<TokenTree> = tokens.clone().into_iter().collect();
        match trees.as_slice() {
            [TokenTree::Ident(name), TokenTree::Group(group)]
                if name == "cfg" && group.delimiter() == Delimiter::Parenthesis =>
            {
                self.predicate(file, line, group.stream());
            }
            [TokenTree::Ident(name), TokenTree::Group(group)]
                if name == "cfg_attr" && group.delimiter() == Delimiter::Parenthesis =>
            {
                match syn::parse::Parser::parse2(cfg_attr_arguments, group.stream()) {
                    Ok(arguments) if !arguments.is_empty() => {
                        let mut arguments = arguments.into_iter();
                        self.predicate(file, line, arguments.next().expect("not empty"));
                        for attribute in arguments {
                            self.attribute(file, line, attribute);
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
            _ => self.tokens(file, tokens),
        }
    }

    fn predicate(&mut self, file: &str, line: usize, tokens: TokenStream) {
        match syn::parse2::<Meta>(tokens.clone()) {
            Ok(predicate) => self.record(file, line, &predicate, tokens),
            Err(error) => self.outside.push(format!(
                "{file}:{line} predicate that syn does not parse: {error}"
            )),
        }
    }

    fn record(&mut self, file: &str, line: usize, predicate: &Meta, tokens: TokenStream) {
        let text: String = tokens.to_string().split_whitespace().collect();
        self.conditionals
            .push((format!("{file}:{line} {text}"), allowed(predicate)));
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

fn shapes_outside_the_area() -> Vec<String> {
    walk_library().outside
}

fn modules_outside_src() -> Vec<String> {
    walk_library().modules_outside
}

/// The members of `predicates` that [`allowed`] refuses, in their order.
fn refused<'a>(predicates: &[&'a str]) -> Vec<&'a str> {
    predicates
        .iter()
        .copied()
        .filter(|predicate| {
            !allowed(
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
}
