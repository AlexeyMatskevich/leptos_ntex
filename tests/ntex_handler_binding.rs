//! Which functions of `ntex::web` take a handler, a service that answers
//! requests, the function of a middleware, a service as it is or a path
//! pattern, in the release of `ntex` that Cargo resolves for this package.
//!
//! [`functions_taking`] reads the sources of that release in its src/web
//! directory, which Cargo names (`cargo metadata`), with `syn`. Its area is
//! the functions declared in the files of that directory: at the top level,
//! in inline modules, in impl blocks and in traits. The walk does not expand
//! macros, so the functions that a macro declares there are outside the
//! area; [`item_macros`] names the macros written there as items, and its
//! leaf fails when those names change, since the rule then has to be checked
//! against what a new macro declares.
//!
//! The public functions among them that take a handler, a service that
//! answers requests, the function of a middleware, a service as it is or a
//! path pattern, and the public functions among them
//! whose body calls
//! `take_guards`, a private method of `Route` ([`calls_take_guards`] gives
//! the area of that reading), are compared with the entries of the
//! `disallowed-methods` of ci/clippy-production/clippy.toml under
//! `ntex::web`, which [`disallowed_methods`] reads with `toml`.
//!
//! The functions written in src/request.rs whose return type names
//! `Request`, which [`request_constructors`] reads with `syn` in the area
//! that [`request_file`] gives, are compared with the entries of that list
//! under `leptos_ntex_unofficial::request`, which
//! [`disallowed_request_functions`] reads. [`entry`] gives the area of the
//! reading of that list.

use lets_expect::*;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
};
use syn::{
    FnArg, GenericArgument, Generics, ImplItem, Item, PathArguments, TraitItem, Type,
    TypeParamBound, WherePredicate, visit::Visit,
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

/// The part of `Cargo.lock` read here.
#[derive(Deserialize)]
struct Lockfile {
    package: Vec<Locked>,
}

/// A package that `Cargo.lock` records; each dependency is written as
/// `name`, `name version` or `name version (source)`.
#[derive(Deserialize)]
struct Locked {
    name: String,
    #[serde(default)]
    dependencies: Vec<String>,
}

/// What a function takes, read from the bounds on its type parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Takes {
    /// A parameter bound by `Handler` or `HandlerSt`.
    Handler,
    /// A parameter bound by `IntoServiceFactory<S, St, WebRequest<..>>`,
    /// where `S` is bound by `ServiceFactory<.., Res = WebResponse>`.
    AnsweringService,
    /// As [`Takes::AnsweringService`], with `Res = WebRequest<..>`.
    PassingService,
    /// A parameter bound by `AsyncFn(WebRequest<..>, ..)`: the function of a
    /// middleware, which may answer a request itself.
    MiddlewareFunction,
    /// A parameter that reaches a bound `Service<St, WebRequest<..>, ..>` or
    /// `ServiceFactory<St, WebRequest<..>, ..>`: a service taken as it is,
    /// without `IntoServiceFactory`.
    WrappedService,
    /// A parameter bound by `IntoPattern`, a path pattern of ntex-router.
    Pattern,
}

/// The Cargo that built this test, the only program this file runs.
fn cargo() -> Command {
    Command::new(env!("CARGO"))
}

/// The target triple that `cargo -vV` of the [`cargo`] prints on its line
/// `host: `; panics when it does not start or prints no such line. It runs
/// no rustc, so it does not depend on how that Cargo finds its compiler.
/// When that Cargo runs a rustc built for another platform, or this test is
/// built for another target, the triple can name a platform whose packages
/// the build did not resolve, and the offline [`metadata`] can then fail.
fn host() -> String {
    let output = cargo().arg("-vV").output().expect("cargo runs");
    assert!(
        output.status.success(),
        "cargo -vV: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .expect("cargo -vV prints the host")
        .to_owned()
}

/// The packages that Cargo resolves for this package without features on
/// the platform of the [`host`]. A build of this test needed each of them,
/// since it resolved this package with some features for some targets and
/// the host, so Cargo answers `--offline` from what it already has.
fn metadata() -> Metadata {
    let output = cargo()
        .args([
            "metadata",
            "--locked",
            "--offline",
            "--no-default-features",
            "--filter-platform",
            &host(),
            "--format-version",
            "1",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo metadata runs");
    assert!(
        output.status.success(),
        "cargo metadata: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("cargo metadata prints format 1")
}

/// The src/web directory of the `ntex` package that Cargo resolves.
fn ntex_web() -> PathBuf {
    let metadata = metadata();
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

/// Whether `bound` is `IntoServiceFactory` with a `WebRequest` as its third
/// type argument, the request of the service after its state.
fn reads_a_service(bound: &syn::Path) -> bool {
    last(bound) == "IntoServiceFactory"
        && type_arguments(bound)
            .get(2)
            .map(|ty| type_name(ty))
            .as_deref()
            == Some("WebRequest")
}

/// What `path`, a trait bound among `bounds`, says that a function takes:
/// [`Takes::Handler`] for a bound whose last segment is `Handler` or
/// `HandlerSt`; [`Takes::Pattern`] for a bound whose last segment is
/// `IntoPattern`; for a bound for which [`reads_a_service`] holds,
/// `IntoServiceFactory<S, St, WebRequest<..>>`, the `Res` of the first
/// `ServiceFactory` bound of `S` that has one: [`Takes::AnsweringService`]
/// for a path whose last segment is `WebResponse`, [`Takes::PassingService`]
/// for `WebRequest`, and a panic for any other `Res` or for none; `None` for
/// any other bound. A bound for which [`reads_a_middleware_function`] holds
/// is [`Takes::MiddlewareFunction`].
fn reading(path: &syn::Path, bounds: &BTreeMap<String, Vec<&syn::Path>>) -> Option<Takes> {
    match last(path).as_str() {
        "Handler" | "HandlerSt" => Some(Takes::Handler),
        "AsyncFn" if reads_a_middleware_function(path) => Some(Takes::MiddlewareFunction),
        "IntoPattern" => Some(Takes::Pattern),
        "IntoServiceFactory" if reads_a_service(path) => {
            let service = type_arguments(path)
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
                            GenericArgument::AssocType(assoc) if assoc.ident == "Res" => {
                                Some(type_name(&assoc.ty))
                            }
                            _ => None,
                        })
                    }
                    _ => None,
                });
            Some(match response.as_deref() {
                Some("WebResponse") => Takes::AnsweringService,
                Some("WebRequest") => Takes::PassingService,
                other => panic!(
                    "the rule assumes that a service of a WebRequest answers with \
                     WebResponse or WebRequest, not {other:?}; revisit it"
                ),
            })
        }
        _ => None,
    }
}

/// Whether `bound` is `AsyncFn` whose first input is a `WebRequest`.
fn reads_a_middleware_function(bound: &syn::Path) -> bool {
    last(bound) == "AsyncFn"
        && matches!(
            bound.segments.last().map(|segment| &segment.arguments),
            Some(PathArguments::Parenthesized(arguments))
                if arguments.inputs.first().map(|input| type_name(&input.ty)).as_deref() == Some("WebRequest")
        )
}

/// Whether `bound` is `Service` or `ServiceFactory` with a `WebRequest` as
/// its second type argument, the request of the service after its state.
fn wraps_a_service(bound: &syn::Path) -> bool {
    matches!(last(bound).as_str(), "Service" | "ServiceFactory")
        && type_arguments(bound)
            .get(1)
            .map(|ty| type_name(ty))
            .as_deref()
            == Some("WebRequest")
}

/// The identifiers by which [`reading`] recognizes what it reads.
const READ_NAMES: [&str; 4] = ["Handler", "HandlerSt", "IntoPattern", "WebRequest"];

/// The first segment of each path without a qualified self in `ty`.
fn first_segments(ty: &Type) -> BTreeSet<String> {
    struct Names(BTreeSet<String>);
    impl<'ast> Visit<'ast> for Names {
        fn visit_type_path(&mut self, ty: &'ast syn::TypePath) {
            if ty.qself.is_none()
                && let Some(first) = ty.path.segments.first()
            {
                self.0.insert(first.ident.to_string());
            }
            syn::visit::visit_type_path(self, ty);
        }
    }
    let mut names = Names(BTreeSet::new());
    names.visit_type(ty);
    names.0
}

/// The walk of the type of a parameter that [`takes`] describes.
struct Reach<'a, 'b> {
    generics: &'b [&'a Generics],
    /// The bounds that [`reading`] reads.
    read: &'b [&'a syn::Path],
    /// The type parameters reached so far.
    reached: BTreeSet<String>,
    /// How many trait bounds, fn-pointer types and bounded types of
    /// where-predicates enclose the visited node.
    depth: usize,
    /// Whether the walk reached a bound for which [`wraps_a_service`] holds.
    wrapped: bool,
}

impl<'a> Reach<'a, '_> {
    /// Visits the declared bounds of the type parameter `name` of
    /// `generics`, and each where-predicate whose bounded type has `name` as
    /// one of its [`first_segments`], once for each name.
    fn reach(&mut self, name: &syn::Ident) {
        if !self.reached.insert(name.to_string()) {
            return;
        }
        let generics = self.generics;
        for generics in generics {
            for param in generics.type_params().filter(|param| param.ident == *name) {
                for bound in &param.bounds {
                    self.visit_type_param_bound(bound);
                }
            }
            for predicate in generics.where_clause.iter().flat_map(|w| &w.predicates) {
                if let WherePredicate::Type(predicate) = predicate
                    && first_segments(&predicate.bounded_ty).contains(&name.to_string())
                {
                    self.depth += 1;
                    self.visit_type(&predicate.bounded_ty);
                    self.depth -= 1;
                    for bound in &predicate.bounds {
                        self.visit_type_param_bound(bound);
                    }
                }
            }
        }
    }
}

impl<'a> Visit<'a> for Reach<'a, '_> {
    fn visit_trait_bound(&mut self, bound: &'a syn::TraitBound) {
        if self
            .read
            .iter()
            .any(|read| std::ptr::eq(*read, &bound.path))
        {
            return;
        }
        if wraps_a_service(&bound.path) {
            self.wrapped = true;
            return;
        }
        self.depth += 1;
        syn::visit::visit_trait_bound(self, bound);
        self.depth -= 1;
    }

    fn visit_type_fn_ptr(&mut self, ty: &'a syn::TypeFnPtr) {
        self.depth += 1;
        syn::visit::visit_type_fn_ptr(self, ty);
        self.depth -= 1;
    }

    fn visit_type_path(&mut self, ty: &'a syn::TypePath) {
        if ty.qself.is_none()
            && let Some(first) = ty.path.segments.first()
        {
            self.reach(&first.ident);
        }
        syn::visit::visit_type_path(self, ty);
    }

    fn visit_path(&mut self, path: &'a syn::Path) {
        if self.depth == 0 && last(path) == "WebRequest" {
            return;
        }
        syn::visit::visit_path(self, path);
    }

    fn visit_path_segment(&mut self, segment: &'a syn::PathSegment) {
        let name = segment.ident.to_string();
        if READ_NAMES.contains(&name.as_str()) {
            panic!(
                "a parameter reaches {name} outside the forms that the rule reads; \
                 the area of the rule is in the documentation of takes; revisit it"
            );
        }
        syn::visit::visit_path_segment(self, segment);
    }
}

/// What a function with `generics` and `inputs` takes: [`reading`] of each
/// trait bound that [`bounds`] collects from them, and
/// [`Takes::WrappedService`] when the walk below reaches a trait bound for
/// which [`wraps_a_service`] holds.
///
/// The area of this reading is the type of each typed parameter in
/// `inputs`, walked by the visitor of `syn` together with what it reaches:
/// for each type parameter of `generics` that the first segment of a path
/// without a qualified self names, its declared bounds and each
/// where-predicate whose bounded type names it so, transitively. The walk
/// does not enter a trait bound that is one of the bounds collected by
/// [`bounds`] and that [`reading`] reads, nor a trait bound for which
/// [`wraps_a_service`] holds, nor a path whose last segment is
/// `WebRequest` and that no trait bound, no fn-pointer type and no bounded
/// type of a where-predicate encloses. A path segment of [`READ_NAMES`]
/// that the walk reaches panics, so that the rule is revisited.
fn takes<'a>(
    generics: &[&'a Generics],
    inputs: &'a syn::punctuated::Punctuated<FnArg, syn::Token![,]>,
) -> Vec<Takes> {
    let bounds = bounds(generics.iter().copied(), inputs);
    let read: Vec<&syn::Path> = bounds
        .values()
        .flatten()
        .copied()
        .filter(|path| reading(path, &bounds).is_some())
        .collect();
    let mut wrapped = false;
    for input in inputs {
        if let FnArg::Typed(input) = input {
            let mut reach = Reach {
                generics,
                read: &read,
                reached: BTreeSet::new(),
                depth: 0,
                wrapped: false,
            };
            reach.visit_type(&input.ty);
            wrapped |= reach.wrapped;
        }
    }
    bounds
        .values()
        .flatten()
        .filter_map(|path| reading(path, &bounds))
        .chain(wrapped.then_some(Takes::WrappedService))
        .collect()
}

/// The visibility of an item as written.
fn visibility(vis: &syn::Visibility) -> &'static str {
    match vis {
        syn::Visibility::Public(_) => "pub",
        syn::Visibility::Restricted(_) => "pub(..)",
        syn::Visibility::Inherited => "private",
    }
}

/// A function declared in src/web of `ntex`.
struct Function {
    /// The path of its file, relative to src/web.
    file: String,
    /// The type of its impl block, `<Type as Trait>` for an impl of a trait,
    /// or its trait; `None` for a function outside both.
    owner: Option<String>,
    name: String,
    /// `pub`, `pub(..)` or `private` as [`visibility`] writes it, or `trait`
    /// for a function of a trait.
    visibility: &'static str,
}

impl Function {
    /// `<owner>::<name>`; without an owner, `<name>` for a function of a
    /// file directly in src/web, and `<directory>::<name>` for one of a file
    /// in a subdirectory, the module through whose `mod.rs` it is public.
    fn path(&self) -> String {
        match (&self.owner, self.file.rsplit_once('/')) {
            (Some(owner), _) => format!("{owner}::{}", self.name),
            (None, Some((directory, _))) => {
                format!("{}::{}", directory.replace('/', "::"), self.name)
            }
            (None, None) => self.name.clone(),
        }
    }

    /// `<file> <path> (<visibility>)`.
    fn listed(&self) -> String {
        format!("{} {} ({})", self.file, self.path(), self.visibility)
    }
}

/// A selection of the functions of a walk: by the generics in scope, the
/// signature and the body of a function.
type Select<'a> = &'a dyn Fn(&[&Generics], &syn::Signature, Option<&syn::Block>) -> bool;

/// Each function of `items` in `file` that `select` selects.
fn walk(file: &str, items: &[Item], select: Select<'_>, found: &mut Vec<Function>) {
    for item in items {
        match item {
            Item::Fn(function) => {
                if select(
                    &[&function.sig.generics],
                    &function.sig,
                    Some(&function.block),
                ) {
                    found.push(Function {
                        file: file.to_owned(),
                        owner: None,
                        name: function.sig.ident.to_string(),
                        visibility: visibility(&function.vis),
                    });
                }
            }
            Item::Impl(block) => {
                let owner = match &block.trait_ {
                    Some((path, _)) => {
                        format!("<{} as {}>", type_name(&block.self_ty), last(path))
                    }
                    None => type_name(&block.self_ty),
                };
                for item in &block.items {
                    if let ImplItem::Fn(function) = item {
                        let generics = [&block.generics, &function.sig.generics];
                        if select(&generics, &function.sig, Some(&function.block)) {
                            found.push(Function {
                                file: file.to_owned(),
                                owner: Some(owner.clone()),
                                name: function.sig.ident.to_string(),
                                visibility: visibility(&function.vis),
                            });
                        }
                    }
                }
            }
            Item::Trait(definition) => {
                for item in &definition.items {
                    if let TraitItem::Fn(function) = item {
                        let generics = [&definition.generics, &function.sig.generics];
                        if select(&generics, &function.sig, function.default.as_ref()) {
                            found.push(Function {
                                file: file.to_owned(),
                                owner: Some(definition.ident.to_string()),
                                name: function.sig.ident.to_string(),
                                visibility: "trait",
                            });
                        }
                    }
                }
            }
            Item::Mod(module) => {
                if let Some((_, items)) = &module.content {
                    walk(file, items, select, found);
                }
            }
            _ => {}
        }
    }
}

/// The selection of the functions that take `kind`.
fn taking(kind: Takes) -> impl Fn(&[&Generics], &syn::Signature, Option<&syn::Block>) -> bool {
    move |generics, signature, _| takes(generics, &signature.inputs).contains(&kind)
}

/// Each function declared in src/web of the resolved `ntex` that takes
/// `kind`, as `<file> <owner>::<name> (<visibility>)`, in the order of the
/// files and of the declarations. The area of the walk is in the module
/// documentation.
fn functions_taking(kind: Takes) -> Vec<String> {
    declared_functions_taking(kind)
        .iter()
        .map(Function::listed)
        .collect()
}

/// Each function declared in src/web of the resolved `ntex` that takes
/// `kind`.
fn declared_functions_taking(kind: Takes) -> Vec<Function> {
    declared_functions(&taking(kind))
}

/// Each function declared in src/web of the resolved `ntex` that `select`
/// selects.
fn declared_functions(select: Select<'_>) -> Vec<Function> {
    let mut found = Vec::new();
    for (file, source) in web_sources() {
        walk(&file, &source.items, select, &mut found);
    }
    found
}

/// The calls of `take_guards` in a body.
struct GuardsTaken {
    calls: usize,
}

impl<'ast> Visit<'ast> for GuardsTaken {
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if call.method == "take_guards" {
            self.calls += 1;
        }
        syn::visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_path(&mut self, path: &'ast syn::ExprPath) {
        assert!(
            last(&path.path) != "take_guards",
            "the rule reads the calls of take_guards written as method calls; revisit it for a \
             call by path"
        );
        syn::visit::visit_expr_path(self, path);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        assert!(
            !mac.tokens.to_string().contains("take_guards"),
            "the rule reads the calls of take_guards outside macros; revisit it for a call in \
             the macro {}!",
            last(&mac.path)
        );
        syn::visit::visit_macro(self, mac);
    }
}

/// Whether `body` calls `take_guards`, a private method of `Route`.
///
/// The area of this reading: the calls written in `body` as method calls,
/// `.take_guards(..)`. It panics for a path that names `take_guards`, such
/// as `Route::take_guards(..)`, and for a macro whose tokens name it, so that
/// the rule is revisited.
fn calls_take_guards(body: &syn::Block) -> bool {
    let mut taken = GuardsTaken { calls: 0 };
    taken.visit_block(body);
    taken.calls > 0
}

/// Each function declared in src/web of the resolved `ntex` whose body
/// calls `take_guards`, which [`calls_take_guards`] reads, as
/// `<file> <owner>::<name> (<visibility>)`, in the order of the files and of
/// the declarations.
fn functions_taking_route_guards() -> Vec<String> {
    declared_functions_taking_route_guards()
        .iter()
        .map(Function::listed)
        .collect()
}

/// Each function declared in src/web of the resolved `ntex` whose body
/// calls `take_guards`.
fn declared_functions_taking_route_guards() -> Vec<Function> {
    declared_functions(&|_, _, body| body.is_some_and(calls_take_guards))
}

/// The functions of `source`, the text of a file, whose body calls
/// `take_guards`, as [`functions_taking_route_guards`] lists them for a file
/// named `declared.rs`.
fn functions_of_taking_route_guards(source: &str) -> Vec<String> {
    let file = syn::parse_file(source).expect("syn parses the source");
    let mut found = Vec::new();
    walk(
        "declared.rs",
        &file.items,
        &|_, _, body| body.is_some_and(calls_take_guards),
        &mut found,
    );
    found.iter().map(Function::listed).collect()
}

/// The functions of `source`, the text of a file, that take `kind`, as
/// [`functions_taking`] lists them for a file named `declared.rs`.
fn functions_of(source: &str, kind: Takes) -> Vec<String> {
    let file = syn::parse_file(source).expect("syn parses the source");
    let mut found = Vec::new();
    walk("declared.rs", &file.items, &taking(kind), &mut found);
    found.iter().map(Function::listed).collect()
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
}

/// A function that a `disallowed-methods` entry of
/// ci/clippy-production/clippy.toml names.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Named {
    /// A function of `ntex::web`, as [`Function::path`] writes it:
    /// `<Owner>::<name>`, or `<name>`.
    NtexWeb(String),
    /// A function of src/request.rs of this crate, as
    /// [`request_constructors`] writes it: `<Type>::<name>`, or
    /// `request::<name>`.
    Request(String),
}

/// The packages over whose functions the `disallowed-methods` of
/// ci/clippy-production/clippy.toml are compared: `ntex` and this package.
const COMPARED: [&str; 2] = ["ntex", "leptos-ntex-unofficial"];

/// The name of each package that `Cargo.lock` records, for all features and
/// platforms, with the names of the packages that a package of that name
/// depends on.
fn locked_packages() -> BTreeMap<String, BTreeSet<String>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.lock");
    let text = std::fs::read_to_string(&path).expect("read Cargo.lock");
    let lockfile: Lockfile = toml::from_str(&text).expect("Cargo.lock is TOML");
    let mut packages: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for package in lockfile.package {
        packages
            .entry(package.name)
            .or_default()
            .extend(package.dependencies.iter().map(|dependency| {
                dependency
                    .split_once(' ')
                    .map_or(dependency.as_str(), |(name, _)| name)
                    .to_owned()
            }));
    }
    packages
}

/// The names of [`locked_packages`] that name a package of [`COMPARED`] or
/// a package that depends on one, directly or through other packages.
fn packages_reaching_compared() -> BTreeSet<String> {
    let packages = locked_packages();
    let reaches = |start: &str| {
        let mut seen = BTreeSet::new();
        let mut next = vec![start];
        while let Some(name) = next.pop() {
            if !seen.insert(name) {
                continue;
            }
            if COMPARED.contains(&name) {
                return true;
            }
            next.extend(packages.get(name).into_iter().flatten().map(String::as_str));
        }
        false
    };
    packages
        .keys()
        .filter(|name| reaches(name))
        .cloned()
        .collect()
}

/// The packages of [`packages_reaching_compared`] outside [`COMPARED`]. When
/// a package joins them, check the `[lib] name` of its manifest: a library
/// named otherwise than its package escapes [`library_roots`].
fn packages_depending_on_compared() -> Vec<String> {
    packages_reaching_compared()
        .into_iter()
        .filter(|name| !COMPARED.contains(&name.as_str()))
        .collect()
}

/// The name of each package of [`locked_packages`] with `-` written as `_`,
/// which is the name by which a path begins with its library when the
/// library takes the name of its package, with whether that name is one of
/// [`packages_reaching_compared`].
fn library_roots() -> BTreeMap<String, bool> {
    let reaching = packages_reaching_compared();
    let mut roots = BTreeMap::new();
    for name in locked_packages().keys() {
        *roots.entry(name.replace('-', "_")).or_insert(false) |= reaching.contains(name);
    }
    roots
}

/// What the reading of ci/clippy-production/clippy.toml takes from a
/// `disallowed-methods` entry.
#[derive(Debug, PartialEq, Eq)]
enum Entry {
    /// The entry names a function that is compared.
    Compared(Named),
    /// The entry names a function of a library that is not a package of
    /// [`COMPARED`] and does not depend on one, so it can name no function
    /// of either; the entry is not compared.
    Unrelated,
}

/// How the reading takes the `disallowed-methods` entry `path`, given the
/// names `roots` of [`library_roots`].
///
/// The area of this reading: paths `ntex::web::<name>`,
/// `ntex::web::<Owner>::<name>`, `ntex::web::dev::<Owner>::<name>`,
/// `leptos_ntex_unofficial::request::<name>` and
/// `leptos_ntex_unofficial::request::<Type>::<name>`, which are compared,
/// and paths whose first segment is `std`, the standard library, which is
/// not a package of [`COMPARED`] and depends on none, or a name that
/// `roots` maps to `false`, and paths `leptos_ntex_unofficial::<module>::<Type>::<name>` of a
/// module other than `request` for which [`writes_method`] holds, which are
/// not; each path is parsed by `syn`. It panics for any other path, so that the rule
/// is revisited.
fn entry(path: &str, roots: &BTreeMap<String, bool>) -> Entry {
    let parsed: syn::Path =
        syn::parse_str(path).unwrap_or_else(|error| panic!("syn parses {path}: {error}"));
    let segments: Vec<String> = parsed
        .segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect();
    let names: Vec<&str> = segments.iter().map(String::as_str).collect();
    match names.as_slice() {
        ["ntex", "web", name] => Entry::Compared(Named::NtexWeb((*name).to_owned())),
        ["leptos_ntex_unofficial", "request", name] => {
            Entry::Compared(Named::Request(format!("request::{name}")))
        }
        ["leptos_ntex_unofficial", "request", owner, name] => {
            Entry::Compared(Named::Request(format!("{owner}::{name}")))
        }
        ["ntex", "web", "dev", owner, name] | ["ntex", "web", owner, name] => {
            Entry::Compared(Named::NtexWeb(format!("{owner}::{name}")))
        }
        ["std", ..] => Entry::Unrelated,
        ["leptos_ntex_unofficial", module, owner, name]
            if *module != "request" && writes_method(module, owner, name) =>
        {
            Entry::Unrelated
        }
        [root, ..] if roots.get(*root) == Some(&false) => Entry::Unrelated,
        _ => panic!(
            "the rule reads the disallowed methods that the rustdoc of `entry` in \
             tests/ntex_handler_binding.rs names; revisit it for {path}"
        ),
    }
}

/// Whether src/<module>.rs of this package, read with `syn`, writes the
/// function `name` in an inherent impl block of `owner`, with or without
/// generic arguments, at its top level, outside test code. Such a function is written in that file and in no
/// other, since a second inherent function of that name for `owner` does
/// not compile. Without that file, it does not hold.
fn writes_method(module: &str, owner: &str, name: &str) -> bool {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join(format!("{module}.rs"));
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
        Err(error) => panic!("read {}: {error}", path.display()),
    };
    let file = syn::parse_file(&text)
        .unwrap_or_else(|error| panic!("syn parses {}: {error}", path.display()));
    file.items.iter().any(|item| {
        let Item::Impl(block) = item else {
            return false;
        };
        let of_owner = matches!(
            &*block.self_ty,
            Type::Path(ty) if ty.qself.is_none()
                && ty.path.leading_colon.is_none()
                && ty.path.segments.len() == 1
                && ty.path.segments[0].ident == owner
        );
        !is_test(&block.attrs)
            && block.trait_.is_none()
            && of_owner
            && block.items.iter().any(|item| {
                !is_test(impl_item_attrs(item))
                    && matches!(item, ImplItem::Fn(function) if function.sig.ident == name)
            })
    })
}

/// [`entry`] of `path` with the [`library_roots`] of `Cargo.lock`.
fn entry_of(path: &str) -> Entry {
    entry(path, &library_roots())
}

/// The compared function that each `disallowed-methods` entry of
/// ci/clippy-production/clippy.toml names, read by [`entry`].
fn named_by_disallowed_methods() -> BTreeSet<Named> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("ci/clippy-production/clippy.toml");
    let text = std::fs::read_to_string(&path).expect("read the clippy configuration");
    let config: ClippyConfig = toml::from_str(&text).expect("the clippy configuration is TOML");
    let roots = library_roots();
    config
        .disallowed_methods
        .iter()
        .filter_map(|disallowed| match entry(&disallowed.path, &roots) {
            Entry::Compared(named) => Some(named),
            Entry::Unrelated => None,
        })
        .collect()
}

/// The functions of `ntex::web` that the `disallowed-methods` of
/// ci/clippy-production/clippy.toml name, as [`Function::path`] writes them.
fn disallowed_methods() -> BTreeSet<String> {
    named_by_disallowed_methods()
        .into_iter()
        .filter_map(|named| match named {
            Named::NtexWeb(function) => Some(function),
            Named::Request(_) => None,
        })
        .collect()
}

/// The functions of src/request.rs that the `disallowed-methods` of
/// ci/clippy-production/clippy.toml name, as [`request_constructors`]
/// writes them.
fn disallowed_request_functions() -> Vec<String> {
    named_by_disallowed_methods()
        .into_iter()
        .filter_map(|named| match named {
            Named::Request(function) => Some(function),
            Named::NtexWeb(_) => None,
        })
        .collect()
}

/// Each function of [`request_constructors`] that no `disallowed-methods`
/// entry names, and each function of src/request.rs that an entry names and
/// [`request_constructors`] does not list.
fn request_functions_against_the_lint() -> Vec<String> {
    let constructors = request_constructors();
    let disallowed = disallowed_request_functions();
    let allowed = constructors
        .iter()
        .filter(|function| !disallowed.contains(function))
        .map(|function| format!("{function}: not disallowed"));
    let stray = disallowed
        .iter()
        .filter(|function| !constructors.contains(function))
        .map(|function| format!("{function}: disallowed, but it returns no request"));
    allowed.chain(stray).collect()
}

/// Whether a type names `Request`, or `Self` when `self_is_request`.
struct NamesRequest {
    self_is_request: bool,
    named: bool,
}

impl<'ast> Visit<'ast> for NamesRequest {
    fn visit_ident(&mut self, ident: &'ast syn::Ident) {
        self.named |= ident == "Request" || (self.self_is_request && ident == "Self");
    }
}

/// Whether `output`, a return type, names `Request`, or `Self` when
/// `self_is_request`.
fn returns_request(output: &syn::ReturnType, self_is_request: bool) -> bool {
    let mut names = NamesRequest {
        self_is_request,
        named: false,
    };
    names.visit_return_type(output);
    names.named
}

/// Whether `attrs` hold `#[cfg(test)]`.
fn is_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .parse_args::<syn::Path>()
                .is_ok_and(|path| path.is_ident("test"))
    })
}

/// The attributes of `item`.
fn item_attrs(item: &Item) -> &[syn::Attribute] {
    match item {
        Item::Const(item) => &item.attrs,
        Item::Enum(item) => &item.attrs,
        Item::ExternCrate(item) => &item.attrs,
        Item::Fn(item) => &item.attrs,
        Item::ForeignMod(item) => &item.attrs,
        Item::Impl(item) => &item.attrs,
        Item::Macro(item) => &item.attrs,
        Item::Mod(item) => &item.attrs,
        Item::Static(item) => &item.attrs,
        Item::Struct(item) => &item.attrs,
        Item::Trait(item) => &item.attrs,
        Item::TraitAlias(item) => &item.attrs,
        Item::Type(item) => &item.attrs,
        Item::Union(item) => &item.attrs,
        Item::Use(item) => &item.attrs,
        _ => &[],
    }
}

/// The attributes of `item`.
fn impl_item_attrs(item: &ImplItem) -> &[syn::Attribute] {
    match item {
        ImplItem::Const(item) => &item.attrs,
        ImplItem::Fn(item) => &item.attrs,
        ImplItem::Type(item) => &item.attrs,
        ImplItem::Macro(item) => &item.attrs,
        _ => &[],
    }
}

/// The attributes of `item`.
fn trait_item_attrs(item: &TraitItem) -> &[syn::Attribute] {
    match item {
        TraitItem::Const(item) => &item.attrs,
        TraitItem::Fn(item) => &item.attrs,
        TraitItem::Type(item) => &item.attrs,
        TraitItem::Macro(item) => &item.attrs,
        _ => &[],
    }
}

/// The owner of the functions being read by [`RequestFile`].
#[derive(Clone)]
enum Owner {
    /// An impl block of the type or the trait named `label`, whose self type
    /// is `Request` when `self_is_request`.
    Impl {
        label: String,
        self_is_request: bool,
    },
    /// A trait named `label`.
    Trait { label: String },
    /// No impl block or trait: a module, or the body of a function; `path`
    /// names it, as `request::<module or function>::..`.
    Free { path: String },
}

/// The reading of src/request.rs by [`request_file`].
struct RequestFile {
    /// The owner of the items being visited, innermost last.
    owners: Vec<Owner>,
    /// The functions found, as [`request_constructors`] writes them.
    constructors: Vec<String>,
    /// The macros found, as [`request_item_macros`] writes them.
    macros: BTreeSet<String>,
}

impl RequestFile {
    fn owner(&self) -> Owner {
        self.owners.last().cloned().unwrap_or(Owner::Free {
            path: "request".to_owned(),
        })
    }

    /// Visits `visit` with the owner `owner` around it.
    fn within(&mut self, owner: Owner, visit: impl FnOnce(&mut Self)) {
        self.owners.push(owner);
        visit(self);
        self.owners.pop();
    }

    /// Records `name`, a function whose return type is `output`, under the
    /// current owner, and visits its body as a free owner.
    fn function(
        &mut self,
        name: &syn::Ident,
        output: &syn::ReturnType,
        visit: impl FnOnce(&mut Self),
    ) {
        let (label, self_is_request, path) = match self.owner() {
            Owner::Impl {
                label,
                self_is_request,
            } => (
                format!("{label}::{name}"),
                self_is_request,
                format!("request::{label}::{name}"),
            ),
            Owner::Trait { label } => (
                format!("{label}::{name}"),
                false,
                format!("request::{label}::{name}"),
            ),
            Owner::Free { path } => (format!("{path}::{name}"), false, format!("{path}::{name}")),
        };
        if returns_request(output, self_is_request) {
            self.constructors.push(label);
        }
        self.within(Owner::Free { path }, visit);
    }
}

impl<'ast> Visit<'ast> for RequestFile {
    fn visit_item(&mut self, item: &'ast Item) {
        if !is_test(item_attrs(item)) {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_impl_item(&mut self, item: &'ast ImplItem) {
        if !is_test(impl_item_attrs(item)) {
            syn::visit::visit_impl_item(self, item);
        }
    }

    fn visit_trait_item(&mut self, item: &'ast TraitItem) {
        if !is_test(trait_item_attrs(item)) {
            syn::visit::visit_trait_item(self, item);
        }
    }

    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        if module.content.is_none() {
            panic!(
                "the rule reads the functions written in src/request.rs, which declares the \
                 module {} in another file outside tests; revisit it",
                module.ident
            );
        }
        let path = match self.owner() {
            Owner::Free { path } => format!("{path}::{}", module.ident),
            _ => format!("request::{}", module.ident),
        };
        self.within(Owner::Free { path }, |reading| {
            syn::visit::visit_item_mod(reading, module)
        });
    }

    fn visit_item_impl(&mut self, block: &'ast syn::ItemImpl) {
        let label = match &block.trait_ {
            Some((path, _)) => format!("<{} as {}>", type_name(&block.self_ty), last(path)),
            None => type_name(&block.self_ty),
        };
        let owner = Owner::Impl {
            label,
            self_is_request: type_name(&block.self_ty) == "Request",
        };
        self.within(owner, |reading| syn::visit::visit_item_impl(reading, block));
    }

    fn visit_item_trait(&mut self, definition: &'ast syn::ItemTrait) {
        let owner = Owner::Trait {
            label: definition.ident.to_string(),
        };
        self.within(owner, |reading| {
            syn::visit::visit_item_trait(reading, definition)
        });
    }

    fn visit_item_fn(&mut self, function: &'ast syn::ItemFn) {
        self.function(&function.sig.ident, &function.sig.output, |reading| {
            syn::visit::visit_item_fn(reading, function)
        });
    }

    fn visit_impl_item_fn(&mut self, function: &'ast syn::ImplItemFn) {
        self.function(&function.sig.ident, &function.sig.output, |reading| {
            syn::visit::visit_impl_item_fn(reading, function)
        });
    }

    fn visit_trait_item_fn(&mut self, function: &'ast syn::TraitItemFn) {
        self.function(&function.sig.ident, &function.sig.output, |reading| {
            syn::visit::visit_trait_item_fn(reading, function)
        });
    }

    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        self.macros.insert(match &item.ident {
            Some(ident) => format!("macro_rules! {ident}"),
            None => format!("{}!", last(&item.mac.path)),
        });
    }

    fn visit_impl_item_macro(&mut self, item: &'ast syn::ImplItemMacro) {
        self.macros.insert(format!("{}!", last(&item.mac.path)));
    }

    fn visit_trait_item_macro(&mut self, item: &'ast syn::TraitItemMacro) {
        self.macros.insert(format!("{}!", last(&item.mac.path)));
    }
}

/// The reading of src/request.rs with `syn`.
///
/// The field of `Request` is private to the module of src/request.rs, so a
/// `Request` is made in a function written there or in a module declared
/// there. The area of this reading is the text of src/request.rs: each item
/// at any depth that `syn` parses there, at the top level, in inline
/// modules, impl blocks, traits and the bodies of functions, except the
/// items, impl items and trait items under `#[cfg(test)]` and what they
/// hold. It panics when that file declares a module in another file outside
/// tests, so that the rule is revisited. It does not expand macros:
/// [`request_item_macros`] names the macros written there as items.
fn request_file() -> RequestFile {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/request.rs");
    let text = std::fs::read_to_string(&path).expect("read src/request.rs");
    let file = syn::parse_file(&text).expect("syn parses src/request.rs");
    let mut reading = RequestFile {
        owners: Vec::new(),
        constructors: Vec::new(),
        macros: BTreeSet::new(),
    };
    reading.visit_file(&file);
    reading
}

/// The functions that [`request_file`] reads whose return type names
/// `Request`, or `Self` in an impl block whose self type is `Request`, in
/// the order of the declarations: as `<Type>::<name>` in an impl block of
/// `Type`, `<<Type> as <Trait>>::<name>` in an impl block of `Trait` for
/// `Type`, `<Trait>::<name>` in a trait, and `request::<path>::<name>`
/// otherwise, where `<path>` names the inline modules and functions around
/// the function.
fn request_constructors() -> Vec<String> {
    request_file().constructors
}

/// The macros written as items where [`request_file`] reads:
/// `macro_rules! <name>` for a definition, `<name>!` for an invocation, in
/// sorted order.
fn request_item_macros() -> Vec<String> {
    request_file().macros.into_iter().collect()
}

/// The public functions declared in src/web of the resolved `ntex` that
/// take a handler, a service that answers requests, the function of a
/// middleware or a service taken as it is, as [`Function::path`] writes
/// them.
fn public_binding_functions() -> BTreeSet<String> {
    [
        Takes::Handler,
        Takes::AnsweringService,
        Takes::MiddlewareFunction,
        Takes::WrappedService,
    ]
    .into_iter()
    .flat_map(declared_functions_taking)
    .filter(|function| function.visibility == "pub")
    .map(|function| function.path())
    .collect()
}

/// The public functions of [`public_binding_functions`] that no
/// `disallowed-methods` entry names.
fn binding_functions_allowed() -> Vec<String> {
    public_binding_functions()
        .difference(&disallowed_methods())
        .cloned()
        .collect()
}

/// The public functions declared in src/web of the resolved `ntex` that
/// take a path pattern, as [`Function::path`] writes them.
fn public_pattern_functions() -> BTreeSet<String> {
    declared_functions_taking(Takes::Pattern)
        .into_iter()
        .filter(|function| function.visibility == "pub")
        .map(|function| function.path())
        .collect()
}

/// The public functions of [`public_pattern_functions`] that no
/// `disallowed-methods` entry names.
fn pattern_functions_allowed() -> Vec<String> {
    public_pattern_functions()
        .difference(&disallowed_methods())
        .cloned()
        .collect()
}

/// The public functions declared in src/web of the resolved `ntex` whose
/// body calls `take_guards`, as [`Function::path`] writes them.
fn public_functions_taking_route_guards() -> BTreeSet<String> {
    declared_functions_taking_route_guards()
        .into_iter()
        .filter(|function| function.visibility == "pub")
        .map(|function| function.path())
        .collect()
}

/// The public functions of [`public_functions_taking_route_guards`] that no
/// `disallowed-methods` entry names.
fn functions_taking_route_guards_allowed() -> Vec<String> {
    public_functions_taking_route_guards()
        .difference(&disallowed_methods())
        .cloned()
        .collect()
}

/// The functions of [`disallowed_methods`] that are not functions of
/// [`public_binding_functions`], [`public_pattern_functions`] or
/// [`public_functions_taking_route_guards`].
fn disallowed_methods_binding_nothing() -> Vec<String> {
    let named: BTreeSet<String> = public_binding_functions()
        .into_iter()
        .chain(public_pattern_functions())
        .chain(public_functions_taking_route_guards())
        .collect();
    disallowed_methods().difference(&named).cloned().collect()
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

        to are_eight_public_ones_and_the_functions_of_the_two_private_wrappers_that_call_a_handler {
            equal(vec![
                "handler.rs HandlerStWrapper::create (pub(..))".to_owned(),
                "handler.rs <HandlerStWrapper as HandlerFn>::call (private)".to_owned(),
                "handler.rs HandlerWrapper::create (pub(..))".to_owned(),
                "handler.rs <HandlerWrapper as HandlerFn>::call (private)".to_owned(),
                "resource.rs Resource::to (pub)".to_owned(),
                "resource.rs Resource::to_with_state (pub)".to_owned(),
                "resource.rs ResourceServices::to (pub)".to_owned(),
                "resource.rs ResourceServices::to_with_state (pub)".to_owned(),
                "route.rs Route::to (pub)".to_owned(),
                "route.rs Route::to_with_state (pub)".to_owned(),
                "util.rs to (pub)".to_owned(),
                "util.rs to_with_state (pub)".to_owned(),
            ])
        }

        when they_take_a_service_that_answers_requests {
            let kind = Takes::AnsweringService;

            to are_six_default_services_build_and_register_service {
                equal(vec![
                    "app.rs App::default_service (pub)".to_owned(),
                    "app.rs AppServices::default_service (pub)".to_owned(),
                    "resource.rs Resource::default_service (pub)".to_owned(),
                    "resource.rs ResourceServices::default_service (pub)".to_owned(),
                    "scope.rs Scope::default_service (pub)".to_owned(),
                    "scope.rs ScopeServices::default_service (pub)".to_owned(),
                    "service.rs WebServiceConfig::register_service (pub)".to_owned(),
                    "service.rs WebServiceAdapter::build (pub)".to_owned(),
                ])
            }
        }

        when they_take_a_path_pattern {
            let kind = Takes::Pattern;

            to are_the_constructors_of_a_resource_a_scope_and_a_service_and_their_functions {
                equal(vec![
                    "resource.rs Resource::new (pub)".to_owned(),
                    "scope.rs Scope::new (pub)".to_owned(),
                    "service.rs WebServiceAdapter::new (pub)".to_owned(),
                    "util.rs resource (pub)".to_owned(),
                    "util.rs scope (pub)".to_owned(),
                    "util.rs service (pub)".to_owned(),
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

        when they_take_the_function_of_a_middleware {
            let kind = Takes::MiddlewareFunction;

            to are_from_fn_and_the_functions_of_its_middleware {
                equal(vec![
                    "middleware/from_fn.rs middleware::from_fn (pub)".to_owned(),
                    "middleware/from_fn.rs <FromFn as Middleware>::create (private)".to_owned(),
                    "middleware/from_fn.rs <FromFnService as Service>::call (private)".to_owned(),
                    "middleware/from_fn.rs <FromFnService as Service>::bind (private)".to_owned(),
                    "middleware/from_fn.rs <FromFnService as Service>::ready (private)".to_owned(),
                    "middleware/from_fn.rs <FromFnService as Service>::shutdown (private)".to_owned(),
                    "middleware/from_fn.rs <NextService as Service>::call (private)".to_owned(),
                ])
            }
        }

        when they_take_a_service_as_it_is {
            let kind = Takes::WrappedService;

            to are_the_constructor_of_the_application_factory_and_the_middleware_of_from_fn {
                equal(vec![
                    "app_service.rs AppFactory::new (pub(..))".to_owned(),
                    "middleware/from_fn.rs <FromFn as Middleware>::create (private)".to_owned(),
                ])
            }
        }
    }

    expect(binding_functions_allowed()) as the_public_functions_of_ntex_web_that_take_a_handler_an_answering_service_the_function_of_a_middleware_or_a_service_as_it_is {
        to are_each_a_disallowed_method_of_the_production_lint { equal(Vec::<String>::new()) }
    }

    expect(pattern_functions_allowed()) as the_public_functions_of_ntex_web_that_take_a_path_pattern {
        to are_each_a_disallowed_method_of_the_production_lint { equal(Vec::<String>::new()) }
    }

    expect(request_functions_against_the_lint()) as the_functions_written_in_src_request_rs_that_return_a_request {
        to are_each_a_disallowed_method_of_the_production_lint_and_no_other_function_of_src_request_rs_is {
            equal(Vec::<String>::new())
        }
    }

    expect(request_item_macros()) as the_macros_written_as_items_in_src_request_rs {
        to are_the_thread_locals_that_the_reading_of_the_file_was_written_for {
            equal(vec!["thread_local!".to_owned()])
        }
    }

    expect(request_constructors()) as the_functions_whose_return_type_names_a_request_in_src_request_rs {
        to are_the_three_that_register_a_native_request {
            equal(vec![
                "Request::new".to_owned(),
                "Request::try_new".to_owned(),
                "Request::try_new_in".to_owned(),
            ])
        }
    }

    expect(disallowed_methods_binding_nothing()) as the_disallowed_methods_of_ntex_web_in_the_production_lint {
        to name_each_a_public_function_of_ntex_web_that_takes_a_handler_an_answering_service_the_function_of_a_middleware_a_service_as_it_is_a_path_pattern_or_the_guards_of_a_route {
            equal(Vec::<String>::new())
        }
    }

    expect(functions_taking_route_guards()) as the_functions_of_ntex_web_that_call_take_guards {
        to are_the_route_methods_of_the_app_the_service_config_the_scope_and_the_builders_of_their_services {
            equal(vec![
                "app.rs App::route (pub)".to_owned(),
                "app.rs AppServices::route (pub)".to_owned(),
                "config.rs ServiceConfig::route (pub)".to_owned(),
                "scope.rs Scope::route (pub)".to_owned(),
                "scope.rs ScopeServices::route (pub)".to_owned(),
            ])
        }
    }

    expect(functions_taking_route_guards_allowed()) as the_public_functions_of_ntex_web_that_call_take_guards {
        to are_each_a_disallowed_method_of_the_production_lint { equal(Vec::<String>::new()) }
    }

    expect(library_roots().get("tracing").copied()) as the_library_that_the_tracing_feature_of_this_package_brings {
        to is_resolved_as_one_that_depends_neither_on_ntex_nor_on_this_package { equal(Some(false)) }
    }

    expect(packages_depending_on_compared()) as the_packages_of_cargo_lock_that_depend_on_ntex_or_on_this_package {
        to are_ntex_files_whose_library_takes_the_name_of_its_package { equal(vec!["ntex-files".to_owned()]) }
    }

    expect(entry_of(path)) as a_disallowed_method_of_the_production_lint {
        let path = "ntex::web::to";

        to is_compared_as_a_function_of_ntex_web { equal(Entry::Compared(Named::NtexWeb("to".to_owned()))) }

        when it_names_a_method_of_ntex_web {
            let path = "ntex::web::App::route";
            to is_compared_as_that_method { equal(Entry::Compared(Named::NtexWeb("App::route".to_owned()))) }
        }
        when it_names_a_method_of_ntex_web_dev {
            let path = "ntex::web::dev::WebServiceAdapter::build";
            to is_compared_as_that_method { equal(Entry::Compared(Named::NtexWeb("WebServiceAdapter::build".to_owned()))) }
        }
        when it_names_a_function_of_a_module_of_ntex_web {
            let path = "ntex::web::middleware::from_fn";
            to is_compared_as_that_function_of_its_module { equal(Entry::Compared(Named::NtexWeb("middleware::from_fn".to_owned()))) }
        }
        when it_names_a_function_of_the_request_module {
            let path = "leptos_ntex_unofficial::request::f";
            to is_compared_as_that_function { equal(Entry::Compared(Named::Request("request::f".to_owned()))) }
        }
        when it_names_a_method_of_the_request_module {
            let path = "leptos_ntex_unofficial::request::Request::new";
            to is_compared_as_that_method { equal(Entry::Compared(Named::Request("Request::new".to_owned()))) }
        }
        when it_names_a_library_that_does_not_depend_on_ntex_or_on_this_package {
            let path = "leptos_router::location::RequestUrl::new";
            to is_not_compared { equal(Entry::Unrelated) }
        }
        when it_names_a_library_that_only_a_feature_of_this_package_brings {
            let path = "tracing::Span::enter";
            to is_not_compared { equal(Entry::Unrelated) }
        }
        when it_names_a_function_of_the_standard_library {
            let path = "std::fs::create_dir_all";
            to is_not_compared { equal(Entry::Unrelated) }
        }
        when it_names_another_module_of_ntex {
            let path = "ntex::http::Response::new";
            to panic
        }
        when it_names_another_module_of_this_package {
            let path = "leptos_ntex_unofficial::render::f";
            to panic
            when it_names_a_method_that_the_file_of_that_module_writes {
                let path = "leptos_ntex_unofficial::fs_boundary::Located::open";
                to is_not_compared { equal(Entry::Unrelated) }
            }
            when it_names_a_method_that_the_file_of_that_module_does_not_write {
                let path = "leptos_ntex_unofficial::fs_boundary::Located::close";
                to panic
            }
            when it_names_a_method_that_src_request_rs_writes_through_that_module {
                let path = "leptos_ntex_unofficial::fs_boundary::Request::new";
                to panic
            }
            when it_names_a_module_without_a_file {
                let path = "leptos_ntex_unofficial::missing::Located::open";
                to panic
            }
        }
        when it_names_a_library_that_depends_on_ntex {
            let path = "ntex_files::NamedFile::open";
            to panic
        }
        when it_names_no_library_that_cargo_resolves {
            let path = "alloc::vec::Vec::new";
            to panic
        }
    }

    expect(functions_of_taking_route_guards(source)) as a_declared_function_that_calls_take_guards {
        let source = "impl<St> App<St> { pub fn route(self, path: &str, mut route: Route<St>) -> AppServices<St> { self.service(Resource::new(path).add_guards(route.take_guards()).route(route)) } }";

        to is_read_through_its_method_call { equal(vec!["declared.rs App::route (pub)".to_owned()]) }

        when the_call_is_nested_in_a_closure {
            let source = "pub fn route(routes: Vec<Route>) { routes.into_iter().for_each(|mut route| { route.take_guards(); }); }";
            to is_read_through_that_call { equal(vec!["declared.rs route (pub)".to_owned()]) }
        }
        when the_body_calls_another_method {
            let source = "impl Resource { pub fn route(mut self, route: Route) -> Self { self.routes.push(route); self } }";
            to calls_no_take_guards { equal(Vec::<String>::new()) }
        }
        when the_call_is_written_by_path {
            let source = "pub fn route(mut route: Route) { Route::take_guards(&mut route); }";
            to panic
        }
        when the_call_is_written_in_a_macro {
            let source = "pub fn route(mut route: Route) { forward!(route.take_guards()); }";
            to panic
        }
    }

    expect(functions_of(source, Takes::AnsweringService)) as a_declared_function_that_takes_a_service_of_a_web_request {
        let source = "pub fn service<F, S, St, In>(service: F) where F: IntoServiceFactory<S, St, WebRequest<In>>, S: ServiceFactory<St, WebRequest<In>, Res = WebResponse> {}";

        to is_read_through_its_into_service_factory_bound {
            equal(vec!["declared.rs service (pub)".to_owned()])
        }

        when its_parameter_is_bound_by_service_factory_itself {
            let source = "pub fn service<S, St, In>(service: S) where S: ServiceFactory<St, WebRequest<In>, Res = WebResponse> {}";
            to takes_no_service_through_into_service_factory { equal(Vec::<String>::new()) }
        }
        when the_bound_of_its_parameter_names_a_web_request_only_as_its_response {
            let source = "pub fn filter<S, St, In>(service: S) where S: ServiceFactory<St, Request, Res = WebRequest<In>> {}";
            to panic
        }
        when the_bound_of_its_parameter_names_a_web_request_as_the_argument_of_a_closure {
            let source = "pub fn service<F, In>(service: F) where F: Fn(WebRequest<In>) -> WebResponse {}";
            to panic
        }
        when the_bound_of_its_parameter_names_no_web_request {
            let source = "pub fn service<F>(service: F) where F: Fn(Request) -> Response {}";
            to takes_no_service_of_a_web_request { equal(Vec::<String>::new()) }
        }
        when its_parameter_is_an_impl_argument_of_the_into_service_factory_form {
            let source = "pub fn service<U, St, In>(service: impl IntoServiceFactory<U, St, WebRequest<In>>) where U: ServiceFactory<St, WebRequest<In>, Res = WebResponse> {}";
            to is_read_through_that_bound { equal(vec!["declared.rs service (pub)".to_owned()]) }
        }
        when its_parameters_are_a_web_request_and_the_context_of_its_state {
            let source = "impl<S, St, In> Service<St, WebRequest<In>> for WebMiddleware<S, St> where S: Service<St, WebRequest<In>, Res = WebResponse>, S::Error: WebResponseError<St, St::Error>, St: State { async fn call(&self, req: WebRequest<In>, ctx: Ctx<'_, Self, St>) -> Result<Self::Res, Self::Error> { todo!() } }";
            to takes_no_service_of_a_web_request { equal(Vec::<String>::new()) }
        }

        when the_type_of_its_parameter_writes_the_bound_itself {
            when as_a_trait_object_of_the_into_service_factory_form {
                let source = "pub fn service<U, St, In>(service: Box<dyn IntoServiceFactory<U, St, WebRequest<In>>>) where U: ServiceFactory<St, WebRequest<In>, Res = WebResponse> {}";
                to panic
            }
            when as_a_trait_object_of_handler {
                let source = "pub fn service<St, Args>(service: Box<dyn Handler<St, Args>>) {}";
                to panic
            }
            when as_the_input_of_a_function_pointer {
                let source = "pub fn service<In>(service: fn(WebRequest<In>) -> WebResponse) {}";
                to panic
            }
        }
    }

    expect(functions_of(source, Takes::WrappedService)) as a_declared_function_that_takes_a_service_of_a_web_request_as_it_is {
        let source = "pub fn service<S, St, In>(service: S) where S: ServiceFactory<St, WebRequest<In>, Res = WebResponse> {}";

        to is_read_through_the_service_factory_bound_of_its_parameter {
            equal(vec!["declared.rs service (pub)".to_owned()])
        }

        when its_parameter_is_bound_by_service {
            let source = "pub fn service<S, St, In>(service: S) where S: Service<St, WebRequest<In>, Res = WebResponse> {}";
            to is_read_through_that_bound { equal(vec!["declared.rs service (pub)".to_owned()]) }
        }
        when its_parameter_is_an_impl_argument_bound_by_service {
            let source = "pub fn service<St, In>(service: impl Service<St, WebRequest<In>, Res = WebResponse>) {}";
            to is_read_through_that_bound { equal(vec!["declared.rs service (pub)".to_owned()]) }
        }
        when its_parameter_is_a_reference_to_a_type_bound_by_service {
            let source = "pub fn service<S, St, In>(service: &S) where S: Service<St, WebRequest<In>, Res = WebResponse> {}";
            to is_read_through_that_bound { equal(vec!["declared.rs service (pub)".to_owned()]) }
        }
        when its_parameter_is_a_boxed_trait_object {
            let source = "pub fn service<St, In>(service: Box<dyn Service<St, WebRequest<In>, Res = WebResponse>>) {}";
            to is_read_through_that_trait_object { equal(vec!["declared.rs service (pub)".to_owned()]) }
        }
        when its_parameter_is_a_reference_to_a_trait_object {
            let source = "pub fn service<St, In>(service: &dyn ServiceFactory<St, WebRequest<In>, Res = WebResponse>) {}";
            to is_read_through_that_trait_object { equal(vec!["declared.rs service (pub)".to_owned()]) }
        }
        when its_parameter_names_in_an_impl_argument_a_type_bound_by_service {
            let source = "pub fn service<S, St, In>(service: impl Fn(S)) where S: Service<St, WebRequest<In>, Res = WebResponse> {}";
            to is_read_through_that_bound { equal(vec!["declared.rs service (pub)".to_owned()]) }
        }
        when its_parameter_reaches_the_bound_through_the_bound_of_another_type_parameter {
            let source = "pub fn service<F, S, St, In>(service: F) where F: Fn(S), S: Service<St, WebRequest<In>, Res = WebResponse> {}";
            to is_read_through_that_bound { equal(vec!["declared.rs service (pub)".to_owned()]) }
        }
        when its_parameter_is_an_associated_type_of_a_type_bound_by_service_factory {
            let source = "pub fn service<T, St, In>(service: T::Service) where T: ServiceFactory<St, WebRequest<In>> {}";
            to is_read_through_that_bound { equal(vec!["declared.rs service (pub)".to_owned()]) }
        }
        when its_parameter_is_bound_by_a_where_predicate_on_a_reference_to_it {
            let source = "pub fn service<S, St, In>(service: S) where for<'a> &'a S: Service<St, WebRequest<In>> {}";
            to is_read_through_that_bound { equal(vec!["declared.rs service (pub)".to_owned()]) }
        }
        when the_service_takes_another_request {
            let source = "pub fn service<S, St>(service: S) where S: Service<St, Request, Res = Response> {}";
            to takes_no_service_of_a_web_request { equal(Vec::<String>::new()) }
        }
    }

    expect(functions_of(source, Takes::MiddlewareFunction)) as a_declared_function_that_takes_the_function_of_a_middleware {
        let source = "pub fn from_fn<F, S, St, In>(f: F) -> FromFn<F, S, St, In> where F: AsyncFn(WebRequest<In>, Next<'_, S, St>) -> Result<WebResponse, WebError<St, St::Error>> {}";

        to is_read_through_its_async_fn_bound { equal(vec!["declared.rs from_fn (pub)".to_owned()]) }

        when the_async_fn_takes_no_web_request {
            let source = "pub fn to<F, R>(handler: F) where F: AsyncFn() -> R {}";
            to takes_no_function_of_a_middleware { equal(Vec::<String>::new()) }
        }
    }

    expect(item_macros()) as the_macros_written_as_items_in_ntex_web {
        to are_the_sixteen_known_names {
            equal(vec![
                "all_tuples!".to_owned(),
                "all_tuples_enumerated!".to_owned(),
                "assert_handler!".to_owned(),
                "assert_handler_st!".to_owned(),
                "forward!".to_owned(),
                "forward_to_deserialize_any!".to_owned(),
                "macro_rules! assert_handler".to_owned(),
                "macro_rules! assert_handler_st".to_owned(),
                "macro_rules! factory_tuple".to_owned(),
                "macro_rules! factory_tuple_no_state".to_owned(),
                "macro_rules! parse_fields".to_owned(),
                "macro_rules! tuple_from_req".to_owned(),
                "macro_rules! tuple_routes".to_owned(),
                "macro_rules! tuple_web_service".to_owned(),
                "parse_fields!".to_owned(),
                "thread_local!".to_owned(),
            ])
        }
    }
}
