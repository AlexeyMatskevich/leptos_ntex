//! What becomes of a header field that the application set through
//! `ResponseOptions`, by the name of the field: [`field_rule`].

use ntex::http::header::{HeaderMap, HeaderName};

/// What the adapter does with the values of a header field that the
/// application set through `ResponseOptions`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldRule {
    /// A field of the HTTP transport or of the WebSocket handshake: its
    /// values join no response.
    Protocol,
    /// A field whose values join a response by `merge`, unless that
    /// response leaves out the fields of `class`.
    Captured { class: FieldClass, merge: Merge },
}

enumerated! {
    /// What a header field that joins a response describes.
    pub(crate) enum FieldClass {
        /// The bytes of the content: their type, coding, range, validators or
        /// digest.
        Content,
        /// The selected representation as a whole: its language, location,
        /// disposition or digest.
        Selection,
        /// How long the response stays fresh in a cache.
        Freshness,
        /// Anything else: cookies, redirects, policies, the fields of the
        /// application itself.
        Application,
    }
}

/// How the values of a header field that the application set join the
/// values of that field already on a response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Merge {
    /// The last value set replaces the values on the response.
    ReplaceOne,
    /// The values set replace the values on the response.
    ReplaceList,
    /// The values set follow the values on the response.
    Append,
}

/// The rule of the header field `name`: the rule that the section "Header
/// fields" of the rustdoc of [`ResponseOptions`](crate::ResponseOptions)
/// states for that name.
pub(crate) fn field_rule(name: &HeaderName) -> FieldRule {
    use FieldClass::{Application, Content, Freshness, Selection};
    use Merge::{Append, ReplaceList, ReplaceOne};
    let captured = |class, merge| FieldRule::Captured { class, merge };
    let name = name.as_str();
    match name {
        "connection" | "keep-alive" | "proxy-connection" | "te" | "trailer"
        | "transfer-encoding" | "upgrade" | "content-length" => FieldRule::Protocol,
        _ if name.starts_with("sec-websocket-") => FieldRule::Protocol,
        "content-language" | "repr-digest" => captured(Selection, ReplaceList),
        "content-location" | "content-disposition" => captured(Selection, ReplaceOne),
        "content-security-policy" | "content-security-policy-report-only" => {
            captured(Application, Append)
        }
        "content-type" | "content-range" | "etag" | "last-modified" => {
            captured(Content, ReplaceOne)
        }
        "accept-ranges" | "digest" => captured(Content, ReplaceList),
        _ if name.starts_with("content-") => captured(Content, ReplaceList),
        "cache-control" => captured(Freshness, ReplaceList),
        "expires" => captured(Freshness, ReplaceOne),
        "referrer-policy" => captured(Application, ReplaceList),
        "location"
        | "retry-after"
        | "age"
        | "date"
        | "server"
        | "strict-transport-security"
        | "x-frame-options"
        | "x-content-type-options"
        | "access-control-allow-origin"
        | "access-control-allow-credentials"
        | "access-control-max-age"
        | "cross-origin-opener-policy"
        | "cross-origin-embedder-policy"
        | "cross-origin-resource-policy" => captured(Application, ReplaceOne),
        _ => captured(Application, Append),
    }
}

/// Merges into `headers` the values of `fields`, which the application set
/// through `ResponseOptions`: of each field whose [`field_rule`] is a
/// [`FieldRule::Captured`] for whose name and class `joins` holds, by its
/// [`Merge`].
/// The values of a field of [`FieldRule::Protocol`] join nothing, and the
/// first such field in a process is reported once.
pub(crate) fn merge(
    headers: &mut HeaderMap,
    fields: &HeaderMap,
    joins: impl Fn(&HeaderName, FieldClass) -> bool,
) {
    static PROTOCOL_FIELD: crate::diag::ReportOnce = crate::diag::ReportOnce::new();
    for key in fields.keys() {
        let merge = match field_rule(key) {
            FieldRule::Protocol => {
                PROTOCOL_FIELD.report(crate::diag::Level::Warn, || {
                    format!(
                        "leptos_ntex_unofficial: `ResponseOptions` set the header field \
                         `{key}`, which belongs to the HTTP transport or to the WebSocket \
                         handshake; the adapter does not copy such fields into a response"
                    )
                });
                continue;
            }
            FieldRule::Captured { class, merge } if joins(key, class) => merge,
            FieldRule::Captured { .. } => continue,
        };
        let values = fields.get_all(key);
        match merge {
            Merge::ReplaceOne => {
                if let Some(value) = values.last() {
                    headers.insert(key.clone(), value.clone());
                }
            }
            Merge::ReplaceList => {
                headers.remove(key);
                for value in values {
                    headers.append(key.clone(), value.clone());
                }
            }
            Merge::Append => {
                for value in values {
                    headers.append(key.clone(), value.clone());
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "fields_specs.rs"]
mod specs;
