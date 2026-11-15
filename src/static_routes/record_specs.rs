//! The metadata record of a stored page at the length of 1 MiB and above:
//! what a read of a record and the encoding of a record give, what requests
//! of a page whose render gives a record of such a length get, and what
//! `try_generate` returns for such a page.

use super::record::MetadataRecord;
use super::*;
use lets_expect::*;

/// [`StaticStorageError::MetadataTooLarge`] of a record of `required` bytes.
fn too_large(required: u64) -> StaticStorageError {
    StaticStorageError::MetadataTooLarge {
        limit: 1_048_576,
        required,
    }
}

mod unit {
    use super::*;

    /// The bytes that a read takes from.
    #[derive(Clone, Copy, Debug)]
    enum Source {
        /// That many spaces, and then its end.
        Spaces(u64),
        /// An error at the first read.
        Failing,
    }

    /// What [`MetadataRecord::read`] gave.
    #[derive(Debug, PartialEq, Eq)]
    enum Read {
        /// A record of that many bytes.
        Record(u64),
        /// [`Unread::Damaged`] with the text of its error.
        Damaged(String),
        /// [`Unread::Failed`] with the text of its error.
        Failed(String),
    }

    /// A reader of `source` that counts the bytes it gave.
    struct Counting {
        source: Source,
        given: u64,
    }

    impl std::io::Read for Counting {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let Source::Spaces(length) = self.source else {
                return Err(io::Error::other("the disk fails"));
            };
            let size = buf
                .len()
                .min(usize::try_from(length - self.given).unwrap_or(usize::MAX));
            buf[..size].fill(b' ');
            self.given += size as u64;
            Ok(size)
        }
    }

    /// What [`MetadataRecord::read`] of `source` gives, and how many bytes
    /// it took from `source`.
    fn read(source: Source) -> (Read, u64) {
        let mut counting = Counting { source, given: 0 };
        let read = match MetadataRecord::read(&mut counting) {
            Ok(record) => Read::Record(record.length()),
            Err(Unread::Damaged(error)) => Read::Damaged(error.to_string()),
            Err(Unread::Failed(error)) => Read::Failed(error.to_string()),
            Err(Unread::Absent(error)) => panic!("a read of a record found it absent: {error}"),
        };
        (read, counting.given)
    }

    /// The length of the record that [`MetadataRecord::encode`] gives for
    /// the version `1`, a digest of `digest` times `a`, no status and no
    /// header field: `14` bytes more than `digest`.
    fn encode(digest: usize) -> Result<u64, StaticStorageError> {
        MetadataRecord::encode(&(1, "a".repeat(digest), None, Vec::new()))
            .map(|record| record.length())
    }

    const LONGER: &str = "the metadata record is longer than 1048576 bytes";

    lets_expect! {
        expect(read(source)) as a_read_of_a_metadata_record {
            when the_file_holds_1_mib {
                let source = Source::Spaces(1_048_576);
                to gives_the_record_of_its_bytes { equal((Read::Record(1_048_576), 1_048_576)) }
            }
            when the_file_holds_1_mib_and_1_byte {
                let source = Source::Spaces(1_048_577);
                to refuses_it_as_damaged { equal((Read::Damaged(LONGER.to_owned()), 1_048_577)) }
            }
            when the_file_holds_3_mib {
                let source = Source::Spaces(3_145_728);
                to refuses_it_as_damaged_after_1_mib_and_1_byte { equal((Read::Damaged(LONGER.to_owned()), 1_048_577)) }
            }
            when the_read_fails {
                let source = Source::Failing;
                to fails { equal((Read::Failed("the disk fails".to_owned()), 0)) }
            }
        }

        expect(encode(digest)) as the_encoding_of_a_metadata_record {
            when its_json_is_1_mib_long {
                let digest = 1_048_562;
                to gives_the_record { equal(Ok(1_048_576)) }
            }
            when its_json_is_1_mib_and_1_byte_long {
                let digest = 1_048_563;
                to refuses_it { equal(Err(too_large(1_048_577))) }
            }
        }
    }
}

mod page {
    use super::*;
    use crate::LeptosRoutes;
    use leptos::prelude::*;
    use leptos_router::{
        SsrMode,
        components::{Route as LeptosRoute, Router, Routes},
        path,
        static_routes::{StaticParamsMap, StaticRoute},
    };
    use ntex::web::{App, test};
    use std::sync::atomic::AtomicUsize;

    /// The text of the render of the page.
    const RENDERED: &str = "rendered-page";
    /// The value of the field `x-render` that the render sets.
    const MARKER: &str = "rendered";
    /// The value of the field `Location` that the render sets with `302`.
    const ELSEWHERE: &str = "/elsewhere";

    /// The length of the metadata record that the render of the page gives:
    /// the render sets the field `x-render` and the field `x-pad`, whose
    /// value the JSON of the record holds as an array of its bytes, `1` in
    /// two digits and `x` in three.
    #[derive(Clone, Copy, Debug)]
    enum Pad {
        /// `349480` times `1`: without a status, a record of `1048576`
        /// bytes.
        To1Mib,
        /// `349479` times `1` and one `x`: without a status, a record of
        /// `1048577` bytes.
        To1MibAnd1Byte,
        /// `400000` times `1`: a record of more than `1200000` bytes.
        To1Point2Mib,
    }

    impl Pad {
        fn value(self) -> Vec<u8> {
            let (ones, xs) = match self {
                Self::To1Mib => (349_480, 0),
                Self::To1MibAnd1Byte => (349_479, 1),
                Self::To1Point2Mib => (400_000, 0),
            };
            let mut value = vec![b'1'; ones];
            value.resize(ones + xs, b'x');
            value
        }
    }

    /// The status that the render sets through `ResponseOptions`.
    #[derive(Clone, Copy, Debug)]
    enum Status {
        /// None.
        Unset,
        /// `203`.
        NonAuthoritative,
        /// `302`, with the field `Location`.
        Found,
    }

    /// The route `/pages/:slug`, whose one prerendered path is
    /// `/pages/live`, counting its renders.
    fn view(renders: Arc<AtomicUsize>, status: Status, pad: Pad) -> impl IntoView + use<> {
        let slugs = StaticRoute::new().prerender_params(|| async {
            let mut params = StaticParamsMap::new();
            params.insert("slug", vec!["live".to_owned()]);
            params
        });
        view! {
            <Router><Routes fallback=|| "missing">
                <LeptosRoute path=path!("/pages/:slug") ssr=SsrMode::Static(slugs)
                    view=move || {
                        renders.fetch_add(1, Ordering::SeqCst);
                        let response = expect_context::<ResponseOptions>();
                        match status {
                            Status::Unset => {}
                            Status::NonAuthoritative => {
                                response.set_status(StatusCode::NON_AUTHORITATIVE_INFORMATION);
                            }
                            Status::Found => {
                                response.set_status(StatusCode::FOUND);
                                response.insert_header(
                                    header::LOCATION,
                                    header::HeaderValue::from_static(ELSEWHERE),
                                );
                            }
                        }
                        response.insert_header(
                            header::HeaderName::from_static("x-render"),
                            header::HeaderValue::from_static(MARKER),
                        );
                        response.insert_header(
                            header::HeaderName::from_static("x-pad"),
                            header::HeaderValue::from_bytes(&pad.value()).unwrap(),
                        );
                        RENDERED
                    }/>
            </Routes></Router>
        }
    }

    fn options(root: &Path) -> LeptosOptions {
        LeptosOptions::builder()
            .output_name("metadata_record_limit")
            .site_root(root.to_string_lossy().into_owned())
            .build()
    }

    /// The entries below `root`, each by its path below `root`, sorted.
    fn entries(root: &Path) -> Vec<String> {
        fn walk(root: &Path, dir: &Path, found: &mut Vec<String>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                found.push(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                );
                if fs::symlink_metadata(&path).unwrap().is_dir() {
                    walk(root, &path, found);
                }
            }
        }
        let mut found = Vec::new();
        walk(root, root, &mut found);
        found.sort();
        found
    }

    /// The length of the metadata record of `/pages/live` below `root`,
    /// when it is a file.
    fn record_length(root: &Path) -> Option<u64> {
        fs::metadata(
            root.join("pages")
                .join(METADATA_DIRECTORY)
                .join("live.html"),
        )
        .ok()
        .map(|metadata| metadata.len())
    }

    /// What the first of two requests of `/pages/live` gets, and what the
    /// two leave.
    #[derive(Debug, PartialEq, Eq)]
    struct Answer {
        status: StatusCode,
        /// Whether the body holds [`RENDERED`].
        rendered: bool,
        /// The field `x-render`.
        marker: Option<String>,
        /// The field `Location`.
        location: Option<String>,
        /// The length of the metadata record of the page once the first
        /// request is answered.
        record: Option<u64>,
        /// The entries that the site root holds once the first request is
        /// answered and did not hold before it.
        new_entries: Vec<String>,
        /// The renders of the page that the two requests started.
        renders: usize,
        /// The lines of the static runtime of the route.
        reports: Vec<String>,
    }

    /// Two requests of `/pages/live`, the second once the first is
    /// answered, served by a static route without a policy whose render sets
    /// `status` and `pad`.
    async fn answer(status: Status, pad: Pad) -> Answer {
        let root = crate::tests::support::root::TempRoot::new("metadata_record_limit_request");
        let renders = Arc::new(AtomicUsize::new(0));
        let app_fn = {
            let renders = renders.clone();
            move || view(renders.clone(), status, pad)
        };
        let routes = crate::generate_route_list(app_fn.clone());
        let reports =
            crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &routes[0].runtime);
        let app = test::init_service(
            App::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options(&root)))
                .leptos_routes(routes, app_fn),
        )
        .await;
        let before = entries(&root);
        let request = || test::TestRequest::with_uri("/pages/live").to_request();
        let response = test::call_service(&app, request()).await;
        let field = |name: header::HeaderName| {
            response
                .headers()
                .get(name)
                .map(|value| value.to_str().unwrap().to_owned())
        };
        let (marker, location) = (
            field(header::HeaderName::from_static("x-render")),
            field(header::LOCATION),
        );
        let status = response.status();
        let body = test::read_body(response).await;
        let record = record_length(&root);
        let new_entries = entries(&root)
            .into_iter()
            .filter(|entry| !before.contains(entry))
            .collect();
        test::read_body(test::call_service(&app, request()).await).await;
        Answer {
            status,
            rendered: String::from_utf8_lossy(&body).contains(RENDERED),
            marker,
            location,
            record,
            new_entries,
            renders: renders.load(Ordering::SeqCst),
            reports: reports.notes(),
        }
    }

    /// What `try_generate` returned and left.
    #[derive(Debug, PartialEq, Eq)]
    struct Generated {
        completed: usize,
        /// Each failed path with the [`StaticStorageError`] of its failure,
        /// or the text of a failure of another kind.
        failures: Vec<(String, Result<StaticStorageError, String>)>,
        /// The length of the metadata record of the page.
        record: Option<u64>,
        /// The entries that the site root holds after `try_generate` and did
        /// not hold before it.
        new_entries: Vec<String>,
    }

    /// `try_generate` without a policy over the route whose render sets
    /// `pad`.
    async fn generated(pad: Pad) -> Generated {
        let root = crate::tests::support::root::TempRoot::new("metadata_record_limit_startup");
        let renders = Arc::new(AtomicUsize::new(0));
        let app_fn = move || view(renders.clone(), Status::Unset, pad);
        let (_routes, generator) = crate::generate_route_list_with_ssg(app_fn);
        let before = entries(&root);
        let (completed, failures) = match generator.try_generate(&options(&root)).await {
            Ok(report) => (report.completed, Vec::new()),
            Err(error) => (
                error.completed(),
                error
                    .failures()
                    .iter()
                    .map(|(path, error)| {
                        let error = match error {
                            StaticPolicyError::Storage(error) => Ok(error.clone()),
                            other => Err(other.to_string()),
                        };
                        (path.clone(), error)
                    })
                    .collect(),
            ),
        };
        Generated {
            completed,
            failures,
            record: record_length(&root),
            new_entries: entries(&root)
                .into_iter()
                .filter(|entry| !before.contains(entry))
                .collect(),
        }
    }

    /// The line of a failed generation of `/pages/live` whose record is
    /// `required` bytes long.
    fn failed_line(required: u64) -> String {
        format!(
            "static generation of /pages/live failed: static page metadata record of {required} bytes exceeds the limit of 1048576 bytes"
        )
    }

    lets_expect! {
        expect(crate::tests::support::runtime::run(move || answer(status, pad))) as two_requests_of_a_page_whose_render_gives_a_long_metadata_record {
            let status = Status::Unset;

            when the_record_is_1_mib_long {
                let pad = Pad::To1Mib;
                to publishes_the_page_with_it { have(record) equal(Some(1_048_576)) }
                to serves_the_second_request_without_a_render { have(renders) equal(1) }
                to reports_nothing { have(reports) equal(Vec::<String>::new()) }
            }
            when the_record_is_1_mib_and_1_byte_long {
                let pad = Pad::To1MibAnd1Byte;
                to answers_with_the_render {
                    have(status) equal(StatusCode::OK),
                    have(rendered) equal(true),
                    have(marker) equal(Some(MARKER.to_owned())),
                }
                to leaves_the_site_root_as_it_was {
                    have(record) equal(None),
                    have(new_entries) equal(Vec::<String>::new()),
                }
                to renders_the_page_again_for_the_second_request { have(renders) equal(2) }
                to reports_each_failed_generation { have(reports) equal(vec![failed_line(1_048_577); 2]) }
            }
            when the_record_is_longer_than_1_mib_and_1_byte {
                let pad = Pad::To1Point2Mib;
                to answers_with_the_render {
                    have(status) equal(StatusCode::OK),
                    have(rendered) equal(true),
                    have(marker) equal(Some(MARKER.to_owned())),
                }
                to leaves_the_site_root_as_it_was {
                    have(record) equal(None),
                    have(new_entries) equal(Vec::<String>::new()),
                }
                when the_render_sets_the_status_203 {
                    let status = Status::NonAuthoritative;
                    to answers_with_the_render_and_its_status {
                        have(status) equal(StatusCode::NON_AUTHORITATIVE_INFORMATION),
                        have(rendered) equal(true),
                        have(marker) equal(Some(MARKER.to_owned())),
                    }
                    to leaves_the_site_root_as_it_was {
                        have(record) equal(None),
                        have(new_entries) equal(Vec::<String>::new()),
                    }
                }
                when the_render_sets_the_status_302_with_a_location {
                    let status = Status::Found;
                    to answers_with_the_render_its_status_and_its_location {
                        have(status) equal(StatusCode::FOUND),
                        have(rendered) equal(true),
                        have(marker) equal(Some(MARKER.to_owned())),
                        have(location) equal(Some(ELSEWHERE.to_owned())),
                    }
                    to leaves_the_site_root_as_it_was {
                        have(record) equal(None),
                        have(new_entries) equal(Vec::<String>::new()),
                    }
                }
            }
        }

        expect(crate::tests::support::runtime::run(move || generated(pad))) as try_generate_of_a_page_whose_render_gives_a_long_metadata_record {
            when the_record_is_1_mib_long {
                let pad = Pad::To1Mib;
                to publishes_the_page {
                    have(completed) equal(1),
                    have(failures) equal(Vec::new()),
                    have(record) equal(Some(1_048_576)),
                }
            }
            when the_record_is_1_mib_and_1_byte_long {
                let pad = Pad::To1MibAnd1Byte;
                to lists_the_path_among_its_failures {
                    have(completed) equal(0),
                    have(failures) equal(vec![(
                        "/pages/live".to_owned(),
                        Ok(too_large(1_048_577)),
                    )]),
                }
                to leaves_the_site_root_as_it_was {
                    have(record) equal(None),
                    have(new_entries) equal(Vec::<String>::new()),
                }
            }
        }
    }
}
