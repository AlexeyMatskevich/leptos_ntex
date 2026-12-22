//! Streaming and connection lifetime: the reference for an operator.
//!
//! The rustdoc of [`LeptosServerFnConfig::payload_limit`] says what the payload
//! limit bounds, which requests get `413`, and what a later input
//! error of a streaming server function remains once its response is
//! returned. On HTTP/1 the adapter terminates a failed response connection;
//! HTTP/2 keeps ntex's native stream-error handling. Clients must treat a
//! truncated body as a failed response.
//!
//! For a request over HTTP/1.1 whose `Expect` field lists `100-continue`, the
//! HTTP/1 service of ntex 4.13 writes `100 Continue` to the connection before it
//! calls the application, unless a control service given to
//! `HttpService::h1_control` answers the expectation itself
//! (`h1::Control::Expect`); `web::server` gives none. The HTTP/2 service does the same on the stream of a
//! request that does not end with its head (`HttpService::h2_control`). An answer
//! that a route of the adapter gives from the head of a request alone, such as the `413` for
//! a declared `Content-Length` above `payload_limit`, therefore reaches a client
//! that ntex has already told to send the body; for a request over HTTP/1, the
//! rustdoc of [`LeptosServerFnConfig::payload_limit`] says what becomes of that body
//! and of the connection. ntex acts on no other expectation, and on none in a
//! request over HTTP/1.0, which it hands on without a `100 Continue`.
//!
//! HEAD still constructs the response, including SSR setup and any required
//! prefetch, and the adapter hands out its body as it hands out the body of any
//! other response. The HTTP/1 and HTTP/2 services of ntex 4.13 write no byte of
//! that body and do not poll it. A middleware of the application that reads the
//! body of a response to HEAD reads what the handler built for that request.
//!
//! The rustdoc of `try_into_websocket` of [`NtexRequest`] says how far the task
//! of a WebSocket connection reads the client ahead of the function, when the
//! connection is switched and when the handshake is answered over HTTP instead,
//! what the function still receives from its input stream once the exchange of
//! the connection ends, and how long the connection waits for the function
//! then. That rustdoc also says whether the adapter sends a client a Close
//! frame for a stop of the server, and what ntex does, once the adapter closes
//! the transport of a client, with the bytes that it has not written to that
//! client yet: that depends on the `shutdown_timeout` of the `IoConfig` of the
//! server, a setting of ntex that the operator sets. The rustdoc of
//! [`LeptosServerFnConfig::ws_channel_buffer`] says what that setting counts
//! and what of the memory of a connection it does not bound, and the rustdoc of
//! [`NtexServerFnBackend`] says when observing a transport close can be
//! delayed; there is no automatic application inactivity timeout.
//!
//! The adapter has two time limits of its own on a request, of 5 seconds and of
//! one second: the rustdoc of [`LeptosServerFnConfig::payload_limit`] says which
//! wait for a request body the first ends and what follows, and the rustdoc of
//! `try_into_websocket` of [`NtexRequest`] says which waits of a WebSocket
//! connection the second ends. It sets no time limit on the work of a handler
//! before its answer, such as the wait of a page for a resource or the run of a
//! server function, and none on the wait of a response body for its next chunk,
//! such as that of a streamed page or of a stream that a server function returns:
//! bound such work in the application, for example with a timeout around the wait
//! for a resource. The rustdoc of [`NtexExecutor`] says what of that work ends when
//! the client of a request ends or resets its connection, or resets the stream of
//! a request over HTTP/2.
//!
//! The HTTP/1 service of ntex 4.13 bounds by default the read of the head of a
//! request (`HttpServiceConfig::set_headers_read_rate`) and, to 10 seconds, each
//! write backpressure of a connection (`HttpServiceConfig::set_write_timeout`):
//! it ends the connection of a client that does not read enough of the response in
//! that time. That backpressure begins at about 256 KiB of unwritten output and
//! ends at half of it, unless `IoConfig::set_write_backpressure` is called. What
//! the client reads meanwhile does not extend the time. Over HTTP/1, the adapter
//! hands ntex a chunk of the body longer than that threshold in pieces of at most
//! 64 KiB and a last one as long as the threshold, so a client has to take at most
//! about half the threshold and the longer of the two within a backpressure that
//! begins while the body is sent, whatever the length of the response, unless a
//! middleware of the application joins the pieces. That counts what the socket of
//! the server takes, which can pause while the client reads what the socket
//! buffers hold. `Seconds::ZERO` turns the limit off.
//! `HttpServiceConfig::set_payload_read_rate`, for a request body that arrives
//! slower than the setting allows, is off by default.
//! These settings are given in the `SharedCfg` of the listener, and the rustdoc of
//! each says what it does. Those of `HttpServiceConfig` do not change HTTP/2. There,
//! ntex-h2 4.10 has a capacity timeout, 5 seconds by default, for a stream that
//! waits for flow-control send capacity; the rustdoc of
//! `Http2ServiceConfig::set_capacity_timeout` of `ntex::http::h2` says when it
//! resets the stream. The rustdoc of [`NtexExecutor`] says what bounds the write of
//! a response over HTTP/2 whose client does not read the connection.
//!
//! A request for which [`file_and_error_handler`],
//! [`file_and_error_handler_with_context`] or [`site_pkg_dir_service`] looks up
//! a file waits for a task of `ntex::rt::spawn_blocking`; a request for a static
//! route can also wait for such a task, for a lock on a lock file of static
//! pages and, at a cache miss, for the render of its page; the page
//! [`guide::static_routes`](crate::guide::static_routes)
//! says whether and by what each of these waits is bounded.
//!
//! [`file_and_error_handler`]: crate::file_and_error_handler
//! [`file_and_error_handler_with_context`]: crate::file_and_error_handler_with_context
//! [`site_pkg_dir_service`]: crate::site_pkg_dir_service
//! [`LeptosServerFnConfig::payload_limit`]: crate::LeptosServerFnConfig::payload_limit
//! [`LeptosServerFnConfig::ws_channel_buffer`]: crate::LeptosServerFnConfig::ws_channel_buffer
//! [`NtexRequest`]: crate::NtexRequest
//! [`NtexServerFnBackend`]: crate::NtexServerFnBackend
//! [`NtexExecutor`]: crate::NtexExecutor
