//! The read of the stored page of a static route: what a request of the
//! page gets for states of the files of the page that the read meets, and
//! which generation of a legacy page a lockless read keeps when a
//! publication overlaps it.

use super::*;
use crate::tests::support::{self, root::TempRoot};
use lets_expect::*;

async fn legacy_transition() -> (String, Option<StatusCode>) {
    use std::io::Read;
    let root = TempRoot::new("legacy_transition");
    let options = LeptosOptions::builder()
        .output_name("legacy_transition")
        .site_root(root.to_string_lossy().into_owned())
        .build();
    let path = root.join("page.html");
    fs::write(&path, "legacy-body").unwrap();
    let (entered_tx, entered_rx) = futures::channel::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let _legacy = crate::checkpoint::arm_blocking(
        crate::checkpoint::BlockingStep::LegacyClassified,
        crate::checkpoint::Key::Path(path.canonicalize().unwrap()),
        crate::checkpoint::BlockingAction::Run(Box::new(move || {
            let _ = entered_tx.send(());
            release_rx.recv().map_err(io::Error::other)
        })),
    );
    let reading_root = root.clone();
    let reader = ntex::rt::spawn_blocking(move || {
        let (mut file, parts) = read_page(&reading_root, &path).unwrap();
        let mut body = String::new();
        file.read_to_string(&mut body).unwrap();
        (body, parts.and_then(|parts| parts.status))
    });
    let reader = match futures::future::select(Box::pin(entered_rx), Box::pin(reader)).await {
        futures::future::Either::Left((Ok(()), reader)) => reader,
        futures::future::Either::Left((Err(error), _)) => {
            panic!("legacy checkpoint ended: {error}")
        }
        futures::future::Either::Right((result, _)) => {
            panic!("reader ended before the legacy checkpoint: {result:?}")
        }
    };
    let response = ResponseOptions::default();
    response.set_status(StatusCode::CREATED);
    publish(&options, Some(response), "/page", "new-body".into())
        .await
        .unwrap();
    release_tx.send(()).unwrap();
    reader.await.unwrap()
}

lets_expect! {
    expect(support::runtime::run(legacy_transition)) as the_legacy_to_generated_transition {
        to keeps_the_opened_legacy_generation { equal(("legacy-body".to_owned(), None)) }
    }
}

#[cfg(all(test, unix))]
mod outcome {
    use super::*;
    use crate::LeptosRoutes;
    use leptos::prelude::*;
    use leptos_router::{
        SsrMode,
        components::{Route as LeptosRoute, Router, Routes},
        path,
        static_routes::StaticRoute,
    };
    use ntex::http::Method;
    use ntex::web::{App, test};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicUsize;

    use super::super::report_specs::AtRead;

    /// The text of the page that the fixture stores before the request.
    const STORED: &str = "stored-page";
    /// The text that a render of the page gives.
    const RENDERED: &str = "rendered-page";
    /// The text that the fixture writes over the HTML of a stored pair.
    const TAMPERED: &str = "tampered-html";

    /// What the fixture leaves at the files of the page before the request.
    #[derive(Clone, Copy, Debug)]
    enum Planted {
        /// Nothing: the site root is empty.
        Nothing,
        /// A regular file at the name of the directory of the page.
        ARegularFileAtTheDirectory,
        /// The HTML and the metadata that the publisher wrote.
        ThePair,
        /// The HTML alone, as a publisher without metadata left it.
        TheHtmlWithoutMetadata,
        /// [`Planted::TheHtmlWithoutMetadata`], with the mode of its HTML
        /// `000`.
        TheHtmlWithoutMetadataWithoutPermissions,
        /// [`Planted::TheHtmlWithoutMetadata`], with a link to a regular file
        /// at the name of the metadata directory.
        TheHtmlWithoutMetadataBesideALinkToARegularFile,
        /// [`Planted::TheHtmlWithoutMetadata`], with a link to a missing
        /// entry at the name of the metadata directory.
        TheHtmlWithoutMetadataBesideALinkThatDoesNotResolve,
        /// [`Planted::TheHtmlWithoutMetadata`], with a regular file at the
        /// name of the metadata directory.
        TheHtmlWithoutMetadataBesideARegularFile,
        /// [`Planted::ThePair`], with [`TAMPERED`] written over its HTML.
        TheHtmlNoLongerMatchingItsMetadata,
        /// [`Planted::ThePair`], with text that is not JSON written over its
        /// metadata record.
        AMetadataRecordThatDoesNotParse,
        /// [`Planted::ThePair`], with spaces after the JSON of its metadata
        /// record up to the length of the record in bytes.
        AMetadataRecordPaddedTo(u64),
        /// An empty directory at the name of the HTML.
        ADirectoryAtTheHtml,
        /// [`Planted::ThePair`], with an empty directory in place of its
        /// metadata record.
        ADirectoryAtTheMetadataRecord,
        /// [`Planted::ADirectoryAtTheMetadataRecord`], with the mode of that
        /// directory `000`.
        ADirectoryWithoutPermissionsAtTheMetadataRecord,
        /// [`Planted::ThePair`], with the mode of its HTML `000`.
        ThePairWithAnHtmlWithoutPermissions,
        /// [`Planted::ThePair`], with the mode of its metadata record `000`.
        ThePairWithAMetadataRecordWithoutPermissions,
        /// [`Planted::ThePair`], with the mode of the publication lock of
        /// its directory `000`.
        ThePairWithAPublicationLockWithoutPermissions,
        /// [`Planted::ThePair`], with the mode of its directory `000`.
        ThePairInADirectoryWithoutPermissions,
    }

    /// The directory at `site_root`, a directory `site` in the temporary
    /// directory of the fixture.
    #[derive(Clone, Copy, Debug)]
    enum Site {
        /// The directory exists.
        Existing,
        /// Nothing is at its path yet.
        NotYetMade,
        /// It exists in a directory whose mode is `000`.
        InADirectoryWithoutPermissions,
        /// Its path is below a regular file.
        BelowARegularFile,
        /// Its path is below a name, 256 times `r`, longer than the file
        /// systems of the fixture hold.
        BelowANameLongerThanTheFileSystemHolds,
    }

    /// The path of the page that the request names.
    #[derive(Clone, Copy, Debug)]
    enum Name {
        /// `/pages/live`.
        Live,
        /// `/pages/` and 251 times `a`: the name of its HTML is longer than
        /// the file systems of the fixture hold.
        LongerThanTheFileSystemHolds,
        /// `/pages/`, 256 times `d` and `/live`: the name of the directory
        /// of its HTML is longer than the file systems of the fixture hold.
        InADirectoryLongerThanTheFileSystemHolds,
        /// `/pages/%6Cive`, which `RoutePath::canonical` spells `/pages/live`.
        LiveNotInItsCanonicalSpelling,
    }

    impl Name {
        fn path(self) -> String {
            match self {
                Self::Live => "/pages/live".to_owned(),
                Self::LongerThanTheFileSystemHolds => format!("/pages/{}", "a".repeat(251)),
                Self::InADirectoryLongerThanTheFileSystemHolds => {
                    format!("/pages/{}/live", "d".repeat(256))
                }
                Self::LiveNotInItsCanonicalSpelling => "/pages/%6Cive".to_owned(),
            }
        }

        /// The file of the page below the site root.
        fn file(self) -> String {
            match self {
                Self::Live | Self::LiveNotInItsCanonicalSpelling => "pages/live.html".to_owned(),
                Self::LongerThanTheFileSystemHolds => format!("pages/{}.html", "a".repeat(251)),
                Self::InADirectoryLongerThanTheFileSystemHolds => {
                    format!("pages/{}/live.html", "d".repeat(256))
                }
            }
        }
    }

    /// Which of the texts of the fixture a body or a file holds.
    #[derive(Debug, PartialEq, Eq)]
    enum Text {
        /// No body, or no regular file.
        None,
        Stored,
        Rendered,
        Tampered,
        Other(String),
    }

    impl Text {
        fn of(bytes: Option<&[u8]>) -> Self {
            let Some(bytes) = bytes.filter(|bytes| !bytes.is_empty()) else {
                return Self::None;
            };
            let text = String::from_utf8_lossy(bytes);
            if text.contains(RENDERED) {
                Self::Rendered
            } else if text.contains(STORED) {
                Self::Stored
            } else if text.contains(TAMPERED) {
                Self::Tampered
            } else {
                Self::Other(text.into_owned())
            }
        }
    }

    /// What the request gets, and what it leaves.
    #[derive(Debug, PartialEq, Eq)]
    struct Answer {
        status: StatusCode,
        body: Text,
        /// The renders of the page that the request started.
        renders: usize,
        /// The regeneration streams of the page that its renders installed.
        streams: usize,
        /// What the file of the page holds once the request is answered.
        file: Text,
        /// The lines of the static runtime of the route.
        reports: Vec<String>,
    }

    /// Gives the mode `0o755` back to each path when it drops, so that the
    /// site root of the fixture can be removed.
    struct Permitted(Vec<PathBuf>);

    impl Drop for Permitted {
        fn drop(&mut self) {
            for path in &self.0 {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
            }
        }
    }

    /// Takes every permission from `path`, and fails the specification when
    /// the process can still open it.
    fn deny(path: &Path, permitted: &mut Permitted) {
        permitted.0.push(path.to_path_buf());
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(
            fs::File::open(path)
                .map(|_| ())
                .map_err(|error| error.kind()),
            Err(io::ErrorKind::PermissionDenied),
            "the fixture must deny {} to the process",
            path.display()
        );
    }

    /// The route `/pages/*tail` with one regeneration stream, counting its
    /// renders and the streams that they install.
    fn view(renders: Arc<AtomicUsize>, streams: Arc<AtomicUsize>) -> impl IntoView + use<> {
        let route = StaticRoute::new().regenerate(move |_| {
            streams.fetch_add(1, Ordering::SeqCst);
            futures::stream::pending::<()>()
        });
        view! {
            <Router><Routes fallback=|| "missing">
                <LeptosRoute path=path!("/pages/*tail") ssr=SsrMode::Static(route)
                    view=move || {
                        renders.fetch_add(1, Ordering::SeqCst);
                        RENDERED
                    }/>
            </Routes></Router>
        }
    }

    /// Publishes [`STORED`] as the page `/pages/live` in the directory
    /// `pages`, whose metadata record is `metadata`.
    async fn store_pair(options: &LeptosOptions, pages: &Path, metadata: &Path) {
        publish(options, None, &Name::Live.path(), STORED.to_owned())
            .await
            .unwrap();
        assert!(metadata.is_file() && pages.join(PUBLICATION_LOCK).is_file());
    }

    async fn answer(
        site: Site,
        planted: Planted,
        name: Name,
        listed: leptos_router::Method,
        method: Method,
        at_read: AtRead,
    ) -> Answer {
        let temp = TempRoot::new("stored_page_outcome");
        let mut permitted = Permitted(Vec::new());
        let root = match site {
            Site::Existing => {
                fs::create_dir(temp.join("site")).unwrap();
                temp.join("site")
            }
            Site::NotYetMade => temp.join("site"),
            Site::InADirectoryWithoutPermissions => {
                fs::create_dir_all(temp.join("locked/site")).unwrap();
                temp.join("locked/site")
            }
            Site::BelowARegularFile => {
                fs::write(temp.join("file"), STORED).unwrap();
                temp.join("file/site")
            }
            Site::BelowANameLongerThanTheFileSystemHolds => temp.join("r".repeat(256)).join("site"),
        };
        let options = LeptosOptions::builder()
            .output_name("stored_page_outcome")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let pages = root.join("pages");
        // The files of the page `/pages/live`, which the fixture plants, and
        // the file of the page that the request names.
        let live = root.join(Name::Live.file());
        let metadata = pages.join(METADATA_DIRECTORY).join("live.html");
        let file = root.join(name.file());
        let pair = || store_pair(&options, &pages, &metadata);
        // Armed before the files are planted: the path that names the start
        // of a read resolves through the directory of the page.
        let _reads = AtRead::at_reads(&file, &[at_read]);
        match planted {
            Planted::Nothing => {}
            Planted::ARegularFileAtTheDirectory => fs::write(&pages, STORED).unwrap(),
            Planted::ThePair => pair().await,
            Planted::TheHtmlWithoutMetadata => {
                fs::create_dir(&pages).unwrap();
                fs::write(&live, STORED).unwrap();
            }
            Planted::TheHtmlWithoutMetadataWithoutPermissions => {
                fs::create_dir(&pages).unwrap();
                fs::write(&live, STORED).unwrap();
                deny(&live, &mut permitted);
            }
            Planted::TheHtmlWithoutMetadataBesideALinkToARegularFile => {
                fs::create_dir(&pages).unwrap();
                fs::write(&live, STORED).unwrap();
                fs::write(pages.join("not-a-directory"), STORED).unwrap();
                std::os::unix::fs::symlink("not-a-directory", pages.join(METADATA_DIRECTORY))
                    .unwrap();
            }
            Planted::TheHtmlWithoutMetadataBesideALinkThatDoesNotResolve => {
                fs::create_dir(&pages).unwrap();
                fs::write(&live, STORED).unwrap();
                std::os::unix::fs::symlink("missing", pages.join(METADATA_DIRECTORY)).unwrap();
            }
            Planted::TheHtmlWithoutMetadataBesideARegularFile => {
                fs::create_dir(&pages).unwrap();
                fs::write(&live, STORED).unwrap();
                fs::write(pages.join(METADATA_DIRECTORY), STORED).unwrap();
            }
            Planted::TheHtmlNoLongerMatchingItsMetadata => {
                pair().await;
                fs::write(&live, TAMPERED).unwrap();
            }
            Planted::AMetadataRecordThatDoesNotParse => {
                pair().await;
                fs::write(&metadata, "not a record").unwrap();
            }
            Planted::AMetadataRecordPaddedTo(length) => {
                pair().await;
                let mut record = fs::read(&metadata).unwrap();
                record.resize(usize::try_from(length).unwrap(), b' ');
                fs::write(&metadata, &record).unwrap();
                assert_eq!(fs::metadata(&metadata).unwrap().len(), length);
            }
            Planted::ADirectoryAtTheHtml => fs::create_dir_all(&live).unwrap(),
            Planted::ADirectoryAtTheMetadataRecord => {
                pair().await;
                fs::remove_file(&metadata).unwrap();
                fs::create_dir(&metadata).unwrap();
            }
            Planted::ADirectoryWithoutPermissionsAtTheMetadataRecord => {
                pair().await;
                fs::remove_file(&metadata).unwrap();
                fs::create_dir(&metadata).unwrap();
                deny(&metadata, &mut permitted);
            }
            Planted::ThePairWithAnHtmlWithoutPermissions => {
                pair().await;
                deny(&live, &mut permitted);
            }
            Planted::ThePairWithAMetadataRecordWithoutPermissions => {
                pair().await;
                deny(&metadata, &mut permitted);
            }
            Planted::ThePairWithAPublicationLockWithoutPermissions => {
                pair().await;
                deny(&pages.join(PUBLICATION_LOCK), &mut permitted);
            }
            Planted::ThePairInADirectoryWithoutPermissions => {
                pair().await;
                deny(&pages, &mut permitted);
            }
        }
        if let Site::InADirectoryWithoutPermissions = site {
            deny(&temp.join("locked"), &mut permitted);
        }
        let renders = Arc::new(AtomicUsize::new(0));
        let streams = Arc::new(AtomicUsize::new(0));
        let app_fn = {
            let (renders, streams) = (renders.clone(), streams.clone());
            move || view(renders.clone(), streams.clone())
        };
        let mut routes = crate::generate_route_list(app_fn.clone());
        for route in &mut routes {
            route.methods = vec![listed];
        }
        let reports =
            crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &routes[0].runtime);
        let app = test::init_service(
            App::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options.clone()))
                .leptos_routes(routes, app_fn),
        )
        .await;
        let before = renders.load(Ordering::SeqCst);
        let response = test::call_service(
            &app,
            test::TestRequest::with_uri(&name.path())
                .method(method)
                .to_request(),
        )
        .await;
        let status = response.status();
        let body = test::read_body(response).await;
        drop(permitted);
        Answer {
            status,
            body: Text::of(Some(&body)),
            renders: renders.load(Ordering::SeqCst) - before,
            streams: streams.load(Ordering::SeqCst),
            file: Text::of(fs::read(&file).ok().as_deref()),
            reports: reports.notes(),
        }
    }

    /// The answer of a read that failed: an empty `500` without a render,
    /// the files as the fixture left them, and the line `reported`.
    fn a_500_without_a_render(file: Text, reported: &str) -> Answer {
        Answer {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            body: Text::None,
            renders: 0,
            streams: 0,
            file,
            reports: vec![format!(
                "static page /pages/live could not be served: {reported}"
            )],
        }
    }

    /// The answer of one render of the page whose publication fails: an
    /// empty `500`, and the lines `reported`.
    fn a_500_after_a_render(reported: &[&str]) -> Answer {
        Answer {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            body: Text::None,
            renders: 1,
            streams: 1,
            file: Text::None,
            reports: reported.iter().map(|line| (*line).to_owned()).collect(),
        }
    }

    /// [`a_500_after_a_render`], with the stored page left in its file.
    fn a_500_after_a_render_over_the_stored_page(reported: &[&str]) -> Answer {
        Answer {
            file: Text::Stored,
            ..a_500_after_a_render(reported)
        }
    }

    /// The answer of one render of the page that its publication stores,
    /// after the lines `reported`.
    fn a_published_render(reported: &[&str]) -> Answer {
        Answer {
            status: StatusCode::OK,
            body: Text::Rendered,
            renders: 1,
            streams: 1,
            file: Text::Rendered,
            reports: reported.iter().map(|line| (*line).to_owned()).collect(),
        }
    }

    /// The answer of a page whose name the file system cannot hold: an empty
    /// `404` without a render or a line, the files as the fixture left them.
    fn a_404_without_a_render() -> Answer {
        Answer {
            status: StatusCode::NOT_FOUND,
            body: Text::None,
            renders: 0,
            streams: 0,
            file: Text::None,
            reports: Vec::new(),
        }
    }

    /// The line of the failed generation of the page [`Name::LongerThanTheFileSystemHolds`],
    /// whose publication failed with `error`.
    fn long_page_failed(error: &dyn std::fmt::Display) -> String {
        format!(
            "static generation of /pages/{} failed: {error}",
            "a".repeat(251)
        )
    }

    /// The error of a name longer than the file system holds.
    fn name_too_long() -> io::Error {
        io::Error::from_raw_os_error(rustix::io::Errno::NAMETOOLONG.raw_os_error())
    }

    /// The answer of the stored page, without a render.
    fn the_stored_page() -> Answer {
        Answer {
            status: StatusCode::OK,
            body: Text::Stored,
            renders: 0,
            streams: 0,
            file: Text::Stored,
            reports: Vec::new(),
        }
    }

    /// Holds when the answer is `expected` in every field but its body.
    fn repeats_without_its_content(expected: Answer) -> impl Fn(&Answer) -> AssertionResult {
        move |answer| {
            let differing: Vec<String> = [
                ("status", answer.status != expected.status),
                ("renders", answer.renders != expected.renders),
                ("streams", answer.streams != expected.streams),
                ("file", answer.file != expected.file),
                ("reports", answer.reports != expected.reports),
            ]
            .into_iter()
            .filter(|(_, differs)| *differs)
            .map(|(field, _)| format!("{field} differs: expected {expected:?}, got {answer:?}"))
            .collect();
            if differing.is_empty() {
                Ok(())
            } else {
                Err(AssertionError::new(differing))
            }
        }
    }

    const DENIED: &str = "Permission denied (os error 13)";
    const NOT_A_DIRECTORY: &str = "Not a directory (os error 20)";
    /// The line of a publication of `/pages/live` that cannot make the
    /// metadata directory over the entry at its name.
    const EXISTS: &str = "static generation of /pages/live failed: File exists (os error 17)";
    const INCOMPLETE: &str =
        "static page read did not complete: its blocking task panicked or its thread pool stopped";

    lets_expect! {
        expect(support::runtime::run(move || answer(site, planted, name, listed, method, at_read))) as the_stored_page_outcome {
            let site = Site::Existing;
            let planted = Planted::Nothing;
            let name = Name::Live;
            let listed = leptos_router::Method::Get;
            let method = Method::GET;
            let at_read = AtRead::Nothing;

            to renders_and_publishes_the_page { equal(a_published_render(&[])) }
            when the_method_is_head {
                let method = Method::HEAD;
                to renders_and_publishes_the_page { repeats_without_its_content(a_published_render(&[])) }
            }
            when the_method_is_post_of_a_route_listed_for_post {
                let listed = leptos_router::Method::Post;
                let method = Method::POST;
                to renders_and_publishes_the_page { equal(a_published_render(&[])) }
            }
            when the_page_is_named_longer_than_the_file_system_holds {
                let name = Name::LongerThanTheFileSystemHolds;
                to is_a_404_without_a_render { equal(a_404_without_a_render()) }
                when the_method_is_head {
                    let method = Method::HEAD;
                    to is_a_404_without_a_render { equal(a_404_without_a_render()) }
                }
                when the_method_is_post_of_a_route_listed_for_post {
                    let listed = leptos_router::Method::Post;
                    let method = Method::POST;
                    to is_a_404_without_a_render { equal(a_404_without_a_render()) }
                }
            }
            when a_directory_of_the_page_is_named_longer_than_the_file_system_holds {
                let name = Name::InADirectoryLongerThanTheFileSystemHolds;
                to is_a_404_without_a_render { equal(a_404_without_a_render()) }
                when the_method_is_head {
                    let method = Method::HEAD;
                    to is_a_404_without_a_render { equal(a_404_without_a_render()) }
                }
                when the_method_is_post_of_a_route_listed_for_post {
                    let listed = leptos_router::Method::Post;
                    let method = Method::POST;
                    to is_a_404_without_a_render { equal(a_404_without_a_render()) }
                }
            }
            when the_site_root_is_not_made_yet {
                let site = Site::NotYetMade;
                to renders_and_publishes_the_page { equal(a_published_render(&[])) }
                when the_method_is_head {
                    let method = Method::HEAD;
                    to renders_and_publishes_the_page { repeats_without_its_content(a_published_render(&[])) }
                }
                when the_method_is_post_of_a_route_listed_for_post {
                    let listed = leptos_router::Method::Post;
                    let method = Method::POST;
                    to renders_and_publishes_the_page { equal(a_published_render(&[])) }
                }
                when the_page_is_named_longer_than_the_file_system_holds {
                    let name = Name::LongerThanTheFileSystemHolds;
                    to is_a_404_without_a_render { equal(a_404_without_a_render()) }
                }
            }
            when the_site_root_is_below_a_name_longer_than_the_file_system_holds {
                let site = Site::BelowANameLongerThanTheFileSystemHolds;
                let name = Name::LongerThanTheFileSystemHolds;
                to fails_before_the_page_renders {
                    equal(Answer {
                        status: StatusCode::INTERNAL_SERVER_ERROR,
                        body: Text::None,
                        renders: 0,
                        streams: 0,
                        file: Text::None,
                        reports: vec![long_page_failed(&name_too_long())],
                    })
                }
                when the_method_is_head {
                    let method = Method::HEAD;
                    to fails_before_the_page_renders {
                        equal(Answer {
                            status: StatusCode::INTERNAL_SERVER_ERROR,
                            body: Text::None,
                            renders: 0,
                            streams: 0,
                            file: Text::None,
                            reports: vec![long_page_failed(&name_too_long())],
                        })
                    }
                }
                when the_method_is_post_of_a_route_listed_for_post {
                    let listed = leptos_router::Method::Post;
                    let method = Method::POST;
                    to fails_before_the_page_renders {
                        equal(Answer {
                            status: StatusCode::INTERNAL_SERVER_ERROR,
                            body: Text::None,
                            renders: 0,
                            streams: 0,
                            file: Text::None,
                            reports: vec![long_page_failed(&name_too_long())],
                        })
                    }
                }
            }
            when the_site_root_is_in_a_directory_without_permissions {
                let site = Site::InADirectoryWithoutPermissions;
                to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::None, DENIED)) }
                when the_method_is_head {
                    let method = Method::HEAD;
                    to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::None, DENIED)) }
                }
                when the_method_is_post_of_a_route_listed_for_post {
                    let listed = leptos_router::Method::Post;
                    let method = Method::POST;
                    to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::None, DENIED)) }
                }
            }
            when the_site_root_is_below_a_regular_file {
                let site = Site::BelowARegularFile;
                to fails_before_the_page_renders {
                    equal(Answer {
                        status: StatusCode::INTERNAL_SERVER_ERROR,
                        body: Text::None,
                        renders: 0,
                        streams: 0,
                        file: Text::None,
                        reports: vec!["static generation of /pages/live failed: Not a directory (os error 20)".to_owned()],
                    })
                }
                when the_method_is_head {
                    let method = Method::HEAD;
                    to fails_before_the_page_renders {
                        equal(Answer {
                            status: StatusCode::INTERNAL_SERVER_ERROR,
                            body: Text::None,
                            renders: 0,
                            streams: 0,
                            file: Text::None,
                            reports: vec!["static generation of /pages/live failed: Not a directory (os error 20)".to_owned()],
                        })
                    }
                }
                when the_method_is_post_of_a_route_listed_for_post {
                    let listed = leptos_router::Method::Post;
                    let method = Method::POST;
                    to fails_before_the_page_renders {
                        equal(Answer {
                            status: StatusCode::INTERNAL_SERVER_ERROR,
                            body: Text::None,
                            renders: 0,
                            streams: 0,
                            file: Text::None,
                            reports: vec!["static generation of /pages/live failed: Not a directory (os error 20)".to_owned()],
                        })
                    }
                }
            }
            when a_regular_file_is_at_the_name_of_the_directory_of_the_page {
                let planted = Planted::ARegularFileAtTheDirectory;
                to renders_the_page_and_fails_its_publication {
                    equal(a_500_after_a_render(&["static generation of /pages/live failed: Not a directory (os error 20)"]))
                }
                when the_method_is_head {
                    let method = Method::HEAD;
                    to renders_the_page_and_fails_its_publication {
                        equal(a_500_after_a_render(&["static generation of /pages/live failed: Not a directory (os error 20)"]))
                    }
                }
                when the_method_is_post_of_a_route_listed_for_post {
                    let listed = leptos_router::Method::Post;
                    let method = Method::POST;
                    to renders_the_page_and_fails_its_publication {
                        equal(a_500_after_a_render(&["static generation of /pages/live failed: Not a directory (os error 20)"]))
                    }
                }
                when the_page_is_named_longer_than_the_file_system_holds {
                    let name = Name::LongerThanTheFileSystemHolds;
                    to renders_the_page_and_fails_its_publication {
                        equal(a_500_after_a_render(&[&long_page_failed(&NOT_A_DIRECTORY)]))
                    }
                }
            }
            when the_pair_is_stored {
                let planted = Planted::ThePair;
                to serves_it_without_a_render { equal(the_stored_page()) }
                when the_method_is_head {
                    let method = Method::HEAD;
                    to serves_it_without_a_render { repeats_without_its_content(the_stored_page()) }
                }
                when the_method_is_post_of_a_route_listed_for_post {
                    let listed = leptos_router::Method::Post;
                    let method = Method::POST;
                    to serves_it_without_a_render { equal(the_stored_page()) }
                }
                when another_page_is_named_longer_than_the_file_system_holds {
                    let name = Name::LongerThanTheFileSystemHolds;
                    to is_a_404_without_a_render { equal(a_404_without_a_render()) }
                }
                when a_directory_of_another_page_is_named_longer_than_the_file_system_holds {
                    let name = Name::InADirectoryLongerThanTheFileSystemHolds;
                    to is_a_404_without_a_render { equal(a_404_without_a_render()) }
                }
                when the_blocking_task_of_the_read_panics {
                    let at_read = AtRead::ItsTaskPanics;
                    to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::Stored, INCOMPLETE)) }
                    when the_method_is_head {
                        let method = Method::HEAD;
                        to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::Stored, INCOMPLETE)) }
                    }
                    when the_method_is_post_of_a_route_listed_for_post {
                        let listed = leptos_router::Method::Post;
                        let method = Method::POST;
                        to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::Stored, INCOMPLETE)) }
                    }
                }
            }
            when the_html_is_stored_without_metadata {
                let planted = Planted::TheHtmlWithoutMetadata;
                to serves_it_without_a_render { equal(the_stored_page()) }
                when it_has_no_permissions {
                    let planted = Planted::TheHtmlWithoutMetadataWithoutPermissions;
                    to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::Stored, DENIED)) }
                    when the_method_is_head {
                        let method = Method::HEAD;
                        to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::Stored, DENIED)) }
                    }
                }
                // A directory, or a link to one, at the name of the metadata
                // directory is read as no metadata, as its absence is
                // (`tests/static_namespace.rs`). The other entries there make
                // the page damaged: it renders, and its publication, which
                // cannot make that directory, fails.
                when a_link_to_a_regular_file_is_at_the_name_of_the_metadata_directory {
                    let planted = Planted::TheHtmlWithoutMetadataBesideALinkToARegularFile;
                    to renders_the_page_and_fails_its_publication {
                        equal(a_500_after_a_render_over_the_stored_page(&[&format!("static page /pages/live could not be served: {NOT_A_DIRECTORY}"), EXISTS]))
                    }
                }
                when a_link_that_does_not_resolve_is_at_the_name_of_the_metadata_directory {
                    let planted = Planted::TheHtmlWithoutMetadataBesideALinkThatDoesNotResolve;
                    to renders_the_page_and_fails_its_publication {
                        equal(a_500_after_a_render_over_the_stored_page(&["static page /pages/live could not be served: No such file or directory (os error 2)", EXISTS]))
                    }
                }
                when a_regular_file_is_at_the_name_of_the_metadata_directory {
                    let planted = Planted::TheHtmlWithoutMetadataBesideARegularFile;
                    to renders_the_page_and_fails_its_publication {
                        equal(a_500_after_a_render_over_the_stored_page(&[&format!("static page /pages/live could not be served: {NOT_A_DIRECTORY}"), EXISTS]))
                    }
                }
            }
            when the_html_no_longer_matches_its_metadata {
                let planted = Planted::TheHtmlNoLongerMatchingItsMetadata;
                to renders_and_publishes_the_page_over_it {
                    equal(a_published_render(&["static page /pages/live could not be served: inconsistent static representation"]))
                }
                when the_method_is_head {
                    let method = Method::HEAD;
                    to renders_and_publishes_the_page_over_it {
                        repeats_without_its_content(a_published_render(&["static page /pages/live could not be served: inconsistent static representation"]))
                    }
                }
                when the_method_is_post_of_a_route_listed_for_post {
                    let listed = leptos_router::Method::Post;
                    let method = Method::POST;
                    to renders_and_publishes_the_page_over_it {
                        equal(a_published_render(&["static page /pages/live could not be served: inconsistent static representation"]))
                    }
                }
            }
            when the_metadata_record_does_not_parse {
                let planted = Planted::AMetadataRecordThatDoesNotParse;
                to renders_and_publishes_the_page_over_it {
                    equal(a_published_render(&["static page /pages/live could not be served: expected ident at line 1 column 2"]))
                }
            }
            when the_metadata_record_is_1_mib_long {
                let planted = Planted::AMetadataRecordPaddedTo(1_048_576);
                to serves_it_without_a_render { equal(the_stored_page()) }
            }
            when the_metadata_record_is_1_mib_and_1_byte_long {
                let planted = Planted::AMetadataRecordPaddedTo(1_048_577);
                to renders_and_publishes_the_page_over_it {
                    equal(a_published_render(&["static page /pages/live could not be served: the metadata record is longer than 1048576 bytes"]))
                }
            }
            when a_directory_is_at_the_name_of_the_html {
                let planted = Planted::ADirectoryAtTheHtml;
                to renders_the_page_and_fails_its_publication {
                    equal(a_500_after_a_render(&["static page /pages/live could not be served: not a regular file", "static generation of /pages/live failed: a directory is at the name of the static page live.html"]))
                }
            }
            when a_directory_is_at_the_name_of_the_metadata_record {
                let planted = Planted::ADirectoryAtTheMetadataRecord;
                to renders_and_publishes_the_page_over_it {
                    equal(a_published_render(&["static page /pages/live could not be served: not a regular file"]))
                }
                when the_directory_has_no_permissions {
                    let planted = Planted::ADirectoryWithoutPermissionsAtTheMetadataRecord;
                    to renders_and_publishes_the_page_over_it {
                        equal(a_published_render(&["static page /pages/live could not be served: not a regular file"]))
                    }
                }
            }
            when the_html_has_no_permissions {
                let planted = Planted::ThePairWithAnHtmlWithoutPermissions;
                to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::Stored, DENIED)) }
                when the_method_is_head {
                    let method = Method::HEAD;
                    to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::Stored, DENIED)) }
                }
                when the_method_is_post_of_a_route_listed_for_post {
                    let listed = leptos_router::Method::Post;
                    let method = Method::POST;
                    to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::Stored, DENIED)) }
                }
                when the_path_is_not_in_its_canonical_spelling {
                    let name = Name::LiveNotInItsCanonicalSpelling;
                    to is_a_404_without_a_read {
                        equal(Answer { status: StatusCode::NOT_FOUND, body: Text::None, renders: 0, streams: 0, file: Text::Stored, reports: Vec::new() })
                    }
                    when the_method_is_head {
                        let method = Method::HEAD;
                        to is_a_404_without_a_read {
                            equal(Answer { status: StatusCode::NOT_FOUND, body: Text::None, renders: 0, streams: 0, file: Text::Stored, reports: Vec::new() })
                        }
                    }
                    when the_method_is_post_of_a_route_listed_for_post {
                        let listed = leptos_router::Method::Post;
                        let method = Method::POST;
                        to is_a_404_without_a_read {
                            equal(Answer { status: StatusCode::NOT_FOUND, body: Text::None, renders: 0, streams: 0, file: Text::Stored, reports: Vec::new() })
                        }
                    }
                }
            }
            when the_metadata_record_has_no_permissions {
                let planted = Planted::ThePairWithAMetadataRecordWithoutPermissions;
                to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::Stored, DENIED)) }
                when the_method_is_head {
                    let method = Method::HEAD;
                    to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::Stored, DENIED)) }
                }
            }
            when the_publication_lock_has_no_permissions {
                let planted = Planted::ThePairWithAPublicationLockWithoutPermissions;
                to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::Stored, DENIED)) }
                when the_method_is_head {
                    let method = Method::HEAD;
                    to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::Stored, DENIED)) }
                }
            }
            when the_directory_of_the_page_has_no_permissions {
                let planted = Planted::ThePairInADirectoryWithoutPermissions;
                to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::Stored, DENIED)) }
                when the_method_is_head {
                    let method = Method::HEAD;
                    to is_a_reported_500_without_a_render { equal(a_500_without_a_render(Text::Stored, DENIED)) }
                }
            }
        }
    }
}

/// What the read of a stored page gives when its HTML, its metadata record
/// or its directory change after a step of the read: a value of `Taken`
/// after the lookup of the HTML, a value of `Taken` after a step of the
/// read of a page whose directory has no publication lock, and a change of
/// such a page after the open of its HTML, or before it.
#[cfg(all(test, unix))]
mod taken_after_the_lookup {
    use super::*;
    use crate::checkpoint::{BlockingAction, arm_blocking};
    use crate::tests::support::taken::Taken;
    use std::io::Read;

    /// What a read gives: the HTML and the status of the parts of the page,
    /// or the [`Unread`] that it ends with, by its name.
    type Page = Result<(String, Option<u16>), &'static str>;

    /// A step of the read of a page whose directory has no publication
    /// lock.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Lockless {
        /// [`BlockingStep::LocklessReadStarted`]: the lock is not found.
        LockNotFound,
        /// [`BlockingStep::LocklessHtmlPinned`]: the HTML is open.
        HtmlOpen,
        /// [`BlockingStep::LocklessSnapshotValidated`]: the HTML and its
        /// metadata record are read.
        PairRead,
    }

    impl Lockless {
        /// Each value.
        const ALL: [Self; 3] = [Self::LockNotFound, Self::HtmlOpen, Self::PairRead];
    }

    /// What `/folder/page` is before the change of
    /// [`Change::TakenWithoutTheLockAfter`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Pair {
        /// The page as it is published.
        Sound,
        /// The page whose `folder/page.html` holds an HTML that its
        /// metadata record does not describe.
        ItsHtmlUnlikeItsRecord,
    }

    /// What changes in the site root `site` of [`changed_read`], and after
    /// which steps of the read.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Change {
        /// The value takes `folder/page.html` or `folder` after the lookup
        /// of `folder/page.html`.
        Taken(Taken),
        /// The value takes `folder/page.html` or `folder` of the pair after
        /// the step of a read without the publication lock.
        TakenWithoutTheLockAfter(Pair, Lockless, Taken),
        /// After the open of the HTML of a read without the publication
        /// lock: a symlink to `target.html` takes `folder/page.html`, and a
        /// directory takes the name of its metadata record.
        TheHtmlRelinkedAndItsRecordADirectoryAfterItsOpen,
        /// After the open of the HTML of a read without the publication
        /// lock: a symlink to `target.html` takes `folder/page.html`, and
        /// its metadata record loses the permission to be read.
        TheHtmlRelinkedAndItsRecordUnreadableAfterItsOpen,
        /// Before the open of the HTML of a read without the publication
        /// lock: a symlink to `../other/target.html` takes
        /// `folder/page.html`, and a directory takes the name of the
        /// publication lock of `folder`.
        TheHtmlRelinkedOutOfItsDirectoryAndTheLockADirectoryBeforeItsOpen,
        /// Before the open of the HTML of a read without the publication
        /// lock, a symlink to `target.html` takes `folder/page.html`; before
        /// the open of the HTML of the next such read of the page,
        /// `folder/target.html` is removed and a directory takes the name
        /// of the publication lock of `folder`.
        TheHtmlRelinkedThenItsTargetRemovedAndTheLockADirectoryBeforeItsOpens,
    }

    /// One step of a [`Change`].
    #[derive(Clone, Copy)]
    enum Made {
        /// A symlink to the path takes `folder/page.html`.
        TheHtmlRelinkedTo(&'static str),
        /// A directory takes the name of the metadata record of
        /// `folder/page.html`.
        ItsRecordADirectory,
        /// The metadata record of `folder/page.html` loses the permission to
        /// be read.
        ItsRecordUnreadable,
        /// A directory takes the name of the publication lock of `folder`.
        TheLockADirectory,
        /// `folder/target.html` is removed.
        TheTargetRemoved,
    }

    impl Made {
        /// Makes the step in `folder`.
        fn make(self, folder: &Path) -> io::Result<()> {
            use std::os::unix::fs::PermissionsExt;
            let record = folder.join(metadata_name(Path::new("page.html")));
            match self {
                Self::TheHtmlRelinkedTo(to) => {
                    fs::remove_file(folder.join("page.html"))?;
                    std::os::unix::fs::symlink(to, folder.join("page.html"))
                }
                Self::ItsRecordADirectory => {
                    fs::remove_file(&record)?;
                    fs::create_dir(&record)
                }
                Self::ItsRecordUnreadable => {
                    fs::set_permissions(&record, fs::Permissions::from_mode(0o0))
                }
                Self::TheLockADirectory => fs::create_dir(folder.join(PUBLICATION_LOCK)),
                Self::TheTargetRemoved => fs::remove_file(folder.join("target.html")),
            }
        }
    }

    impl Change {
        /// The step of the read after which each part of the change is made,
        /// keyed by the path of `folder/page.html`, in the order of the
        /// parts; a part whose step is passed again is made at its next
        /// pass.
        fn steps(self) -> &'static [(BlockingStep, &'static [Made])] {
            match self {
                Self::Taken(_) => &[(BlockingStep::EntryLocated, &[])],
                Self::TakenWithoutTheLockAfter(_, step, _) => match step {
                    Lockless::LockNotFound => &[(BlockingStep::LocklessReadStarted, &[])],
                    Lockless::HtmlOpen => &[(BlockingStep::LocklessHtmlPinned, &[])],
                    Lockless::PairRead => &[(BlockingStep::LocklessSnapshotValidated, &[])],
                },
                Self::TheHtmlRelinkedAndItsRecordADirectoryAfterItsOpen => &[(
                    BlockingStep::LocklessHtmlPinned,
                    &[
                        Made::TheHtmlRelinkedTo("target.html"),
                        Made::ItsRecordADirectory,
                    ],
                )],
                Self::TheHtmlRelinkedAndItsRecordUnreadableAfterItsOpen => &[(
                    BlockingStep::LocklessHtmlPinned,
                    &[
                        Made::TheHtmlRelinkedTo("target.html"),
                        Made::ItsRecordUnreadable,
                    ],
                )],
                Self::TheHtmlRelinkedOutOfItsDirectoryAndTheLockADirectoryBeforeItsOpen => &[(
                    BlockingStep::LocklessReadStarted,
                    &[
                        Made::TheHtmlRelinkedTo("../other/target.html"),
                        Made::TheLockADirectory,
                    ],
                )],
                Self::TheHtmlRelinkedThenItsTargetRemovedAndTheLockADirectoryBeforeItsOpens => &[
                    (
                        BlockingStep::LocklessReadStarted,
                        &[Made::TheHtmlRelinkedTo("target.html")],
                    ),
                    (
                        BlockingStep::LocklessReadStarted,
                        &[Made::TheTargetRemoved, Made::TheLockADirectory],
                    ),
                ],
            }
        }

        /// Lays `site` out before the read: the HTML of the pair, then
        /// [`Taken::prepare`] for a value of `Taken`, and then, but for
        /// [`Change::Taken`], the removal of the publication lock of
        /// `folder`.
        fn prepare(self, site: &Path) -> io::Result<()> {
            match self {
                Self::Taken(taken) => return taken.prepare(site),
                Self::TakenWithoutTheLockAfter(pair, _, taken) => {
                    if pair == Pair::ItsHtmlUnlikeItsRecord {
                        fs::write(site.join("folder/page.html"), "unrecorded-html")?;
                    }
                    taken.prepare(site)?;
                }
                _ => {}
            }
            fs::remove_file(site.join("folder").join(PUBLICATION_LOCK))
        }

        /// Makes the part `part` of the change in `site`, next to the
        /// directory `outside`.
        fn make(self, part: usize, site: &Path, outside: &Path) -> io::Result<()> {
            if let Self::Taken(taken) | Self::TakenWithoutTheLockAfter(_, _, taken) = self {
                return taken.take(site, outside, "page.html", "target.html");
            }
            let folder = site.join("folder");
            self.steps()[part]
                .1
                .iter()
                .try_for_each(|made| made.make(&folder))
        }

        /// Undoes what keeps `site` from being removed: [`Taken::restore`]
        /// for a value of `Taken`.
        fn restore(self, site: &Path) -> io::Result<()> {
            match self {
                Self::Taken(taken) | Self::TakenWithoutTheLockAfter(_, _, taken) => {
                    taken.restore(site)
                }
                _ => Ok(()),
            }
        }
    }

    /// When [`changed_read`] makes its change.
    #[derive(Clone, Copy)]
    enum Timing {
        /// After its steps of the read.
        DuringTheRead,
        /// Before the read.
        BeforeTheRead,
        /// Not at all.
        Never,
    }

    /// What [`read_paired_static_file`] of `folder/page.html` gives in a site
    /// root `site` below a new temporary root `parent`, when `change` is
    /// made as `timing` says, and the number of the parts of `change` that
    /// were made. [`Change::prepare`] lays `site` out before that.
    ///
    /// The pages `/folder/page`, `/folder/target`, `/other/page` and
    /// `/other/target` are published in `site` with the HTML `<path>-html`
    /// and the statuses 201, 202, 203 and 204; `outside`, next to `site`,
    /// holds `page.html` ("outside-html").
    async fn changed_read(change: Change, timing: Timing) -> (Page, usize) {
        let parent = TempRoot::new("taken_page");
        let site = parent.join("site");
        let options = LeptosOptions::builder()
            .output_name("taken_page")
            .site_root(site.to_string_lossy().into_owned())
            .build();
        for (page, status) in [
            ("/folder/page", StatusCode::CREATED),
            ("/folder/target", StatusCode::ACCEPTED),
            ("/other/page", StatusCode::NON_AUTHORITATIVE_INFORMATION),
            ("/other/target", StatusCode::NO_CONTENT),
        ] {
            let response = ResponseOptions::default();
            response.set_status(status);
            publish(&options, Some(response), page, format!("{page}-html"))
                .await
                .expect("the page is published");
        }
        let outside = parent.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("page.html"), "outside-html").unwrap();
        change.prepare(&site).expect("the site is laid out");
        let (made, makes) = std::sync::mpsc::channel();
        let make = |part: usize| {
            let (site, outside, made) = (site.clone(), outside.clone(), made.clone());
            move || {
                change.make(part, &site, &outside)?;
                made.send(()).map_err(io::Error::other)
            }
        };
        let key = Key::path(&site.canonicalize().unwrap().join("folder/page.html"));
        let mut armed = Vec::new();
        for (part, &(step, _)) in change.steps().iter().enumerate() {
            match timing {
                Timing::DuringTheRead => armed.push(arm_blocking(
                    step,
                    key.clone(),
                    BlockingAction::Run(Box::new(make(part))),
                )),
                Timing::BeforeTheRead => make(part)().expect("the site changes before the read"),
                Timing::Never => {}
            }
        }
        let crate::fs_boundary::Resolution::Open(root, ()) =
            crate::fs_boundary::SiteRoot::of(&site).expect("the site root resolves")
        else {
            panic!("the site root exists");
        };
        let asset = crate::path::AssetPath::parse("folder/page.html", 0).expect("an accepted path");
        let read = read_paired_static_file(
            root.directory(),
            asset.relative(),
            publication_fixture::settled_read_moment(),
        );
        let parts_made = makes.try_iter().count();
        change.restore(&site).expect("the site is restored");
        let page = match read {
            Ok((mut html, parts)) => {
                let mut body = String::new();
                html.read_to_string(&mut body).expect("the HTML reads");
                Ok((
                    body,
                    parts
                        .and_then(|parts| parts.status)
                        .map(|status| status.as_u16()),
                ))
            }
            Err(Unread::Absent(_)) => Err("Absent"),
            Err(Unread::Damaged(_)) => Err("Damaged"),
            Err(Unread::Failed(_)) => Err("Failed"),
        };
        (page, parts_made)
    }

    /// The changes, each value of `Taken` and the changes of a page without
    /// the publication lock, for which [`changed_read`] during the read
    /// gives what it does not give before the read.
    async fn unlike_a_later_read() -> Vec<Change> {
        let changes = Taken::ALL.into_iter().map(Change::Taken).chain([
            Change::TheHtmlRelinkedAndItsRecordADirectoryAfterItsOpen,
            Change::TheHtmlRelinkedAndItsRecordUnreadableAfterItsOpen,
            Change::TheHtmlRelinkedOutOfItsDirectoryAndTheLockADirectoryBeforeItsOpen,
            Change::TheHtmlRelinkedThenItsTargetRemovedAndTheLockADirectoryBeforeItsOpens,
        ]);
        let mut unlike = Vec::new();
        for change in changes {
            if changed_read(change, Timing::DuringTheRead).await
                != changed_read(change, Timing::BeforeTheRead).await
            {
                unlike.push(change);
            }
        }
        unlike
    }

    /// The steps of a read without the publication lock and the values of
    /// `Taken` for which [`changed_read`] of the value after the step, with
    /// `pair`, makes the change once and gives what it does not give before
    /// the read, nor, for a value that does not remove the directory of the
    /// page, without the change.
    async fn unlike_a_read_before_or_after(pair: Pair) -> Vec<(Lockless, Taken)> {
        let mut unlike = Vec::new();
        for step in Lockless::ALL {
            for taken in Taken::ALL {
                let change = Change::TakenWithoutTheLockAfter(pair, step, taken);
                let (during, made) = changed_read(change, Timing::DuringTheRead).await;
                let (later, _) = changed_read(change, Timing::BeforeTheRead).await;
                let earlier = !taken.removes_its_directory()
                    && during == changed_read(change, Timing::Never).await.0;
                if made != 1 || (during != later && !earlier) {
                    unlike.push((step, taken));
                }
            }
        }
        unlike
    }

    lets_expect! {
        expect(support::runtime::run(unlike_a_later_read)) as a_stored_page_whose_html_or_its_directory_is_taken_after_its_lookup {
            to reads_what_a_read_after_the_change_reads { equal(Vec::<Change>::new()) }
        }
        expect(support::runtime::run(move || unlike_a_read_before_or_after(pair))) as a_stored_page_without_the_lock_whose_html_or_its_directory_is_taken_after_a_step_of_its_read {
            let pair = Pair::Sound;
            to reads_what_a_read_after_the_change_reads_or_with_its_directory_kept_what_a_read_before_it_reads { equal(Vec::<(Lockless, Taken)>::new()) }
            when its_html_is_not_the_one_that_its_record_describes {
                let pair = Pair::ItsHtmlUnlikeItsRecord;
                to reads_what_a_read_after_the_change_reads_or_with_its_directory_kept_what_a_read_before_it_reads { equal(Vec::<(Lockless, Taken)>::new()) }
            }
        }
    }
}

/// What the read of a stored page without its metadata record gives, and
/// how many lookups of its HTML it makes, by what is left of the metadata
/// of its directory and whether its directory has the publication lock.
#[cfg(all(test, unix))]
mod lookups_of_a_page_without_its_record {
    use super::*;
    use crate::checkpoint::{BlockingAction, arm_blocking};
    use std::io::Read;

    /// What is left of the metadata of `folder` in [`unpaired_read`].
    #[derive(Clone, Copy)]
    enum Left {
        /// The metadata directory, with the record of `/folder/other`.
        TheMetadataDirectory,
        /// Nothing: the metadata directory is removed.
        Nothing,
    }

    /// What [`read_paired_static_file`] of `folder/page.html` gives, the
    /// HTML and the status of the parts of the page or the debug text of
    /// the [`Unread`] that it ends with, and the number of the lookups of
    /// `folder/page.html` that it makes. The pages `/folder/page` and
    /// `/folder/other` are published below a new temporary root with the
    /// HTML `<path>-html` and the statuses 201 and 202, the metadata record
    /// of `/folder/page` is removed, `left` says what is left of the
    /// metadata of `folder`, and without `locked` the publication lock of
    /// `folder` is removed.
    async fn unpaired_read(
        left: Left,
        locked: bool,
    ) -> (Result<(String, Option<u16>), String>, usize) {
        let site = TempRoot::new("unpaired_page");
        let options = LeptosOptions::builder()
            .output_name("unpaired_page")
            .site_root(site.to_string_lossy().into_owned())
            .build();
        for (page, status) in [
            ("/folder/page", StatusCode::CREATED),
            ("/folder/other", StatusCode::ACCEPTED),
        ] {
            let response = ResponseOptions::default();
            response.set_status(status);
            publish(&options, Some(response), page, format!("{page}-html"))
                .await
                .expect("the page is published");
        }
        let folder = site.join("folder");
        fs::remove_file(folder.join(metadata_name(Path::new("page.html")))).unwrap();
        if let Left::Nothing = left {
            fs::remove_dir_all(folder.join(METADATA_DIRECTORY)).unwrap();
        }
        if !locked {
            fs::remove_file(folder.join(PUBLICATION_LOCK)).unwrap();
        }
        let key = Key::path(&site.canonicalize().unwrap().join("folder/page.html"));
        let (located, lookups) = std::sync::mpsc::channel();
        let _armed: Vec<_> = (0..3)
            .map(|_| {
                let located = located.clone();
                arm_blocking(
                    BlockingStep::EntryLocated,
                    key.clone(),
                    BlockingAction::Run(Box::new(move || {
                        located.send(()).map_err(io::Error::other)
                    })),
                )
            })
            .collect();
        let crate::fs_boundary::Resolution::Open(root, ()) =
            crate::fs_boundary::SiteRoot::of(&site).expect("the site root resolves")
        else {
            panic!("the site root exists");
        };
        let asset = crate::path::AssetPath::parse("folder/page.html", 0).expect("an accepted path");
        let read = read_paired_static_file(
            root.directory(),
            asset.relative(),
            publication_fixture::settled_read_moment(),
        );
        let page = read
            .map(|(mut html, parts)| {
                let mut body = String::new();
                html.read_to_string(&mut body).expect("the HTML reads");
                (
                    body,
                    parts
                        .and_then(|parts| parts.status)
                        .map(|status| status.as_u16()),
                )
            })
            .map_err(|unread| format!("{unread:?}"));
        (page, lookups.try_iter().count())
    }

    /// The HTML of `/folder/page` without parts, after one lookup.
    fn the_html_after_one_lookup() -> (Result<(String, Option<u16>), String>, usize) {
        (Ok(("/folder/page-html".to_owned(), None)), 1)
    }

    lets_expect! {
        expect(support::runtime::run(move || unpaired_read(left, locked))) as the_read_of_a_stored_page_without_its_metadata_record {
            let left = Left::TheMetadataDirectory;
            let locked = true;
            to reads_the_html_without_parts_after_one_lookup { equal(the_html_after_one_lookup()) }
            when its_directory_has_no_publication_lock { let locked = false; to reads_the_html_without_parts_after_one_lookup { equal(the_html_after_one_lookup()) } }
            when no_metadata_directory_is_left {
                let left = Left::Nothing;
                to reads_the_html_without_parts_after_one_lookup { equal(the_html_after_one_lookup()) }
                when its_directory_has_no_publication_lock { let locked = false; to reads_the_html_without_parts_after_one_lookup { equal(the_html_after_one_lookup()) } }
            }
        }
    }
}
