use super::*;
use futures::StreamExt;
use lets_expect::lets_expect;
use ntex::util::{Bytes as NBytes, BytesMut as NBytesMut};
use ntex::web::test;
use server_fn::error::ServerFnError;

type E = ServerFnError;

/// How the last chunk of a body leaves the read buffer that it is cut
/// from.
#[derive(Clone, Copy)]
enum LastCut {
    /// `take`: the chunk is all that the buffer holds.
    AllThatIsLeft,
    /// `split_to`: bytes that are not part of the body stay behind.
    LeavingBytesBehind,
}

#[derive(Debug)]
struct StreamedStorage {
    held: Vec<(Vec<u8>, bool)>,
    capacities: Vec<usize>,
}

/// The items of the stream of a body that arrives as chunks of `sizes`
/// bytes, chunk `i` made of the byte `b'a' + i`, all cut from one read
/// buffer: each with `split_to`, and the last one as `last` says, under a
/// payload limit of `limit` bytes. `held` pairs the bytes of each item
/// with whether they lie in the allocation of the read buffer;
/// `capacities` reads the buffer of each item through `Vec::from`.
fn streamed_storage(sizes: &[usize], last: LastCut, limit: usize) -> StreamedStorage {
    let sizes = sizes.to_vec();
    crate::tests::support::runtime::run(move || async move {
        let http_req = test::TestRequest::default()
            .app_value(crate::LeptosServerFnConfig::new().with_payload_limit(limit))
            .to_http_request();
        let mut buffer = NBytesMut::with_capacity(4096);
        for (i, size) in sizes.iter().enumerate() {
            buffer.extend_from_slice(&vec![b'a' + i as u8; *size]);
        }
        if let LastCut::LeavingBytesBehind = last {
            buffer.extend_from_slice(b"zzzzzzz");
        }
        let allocation = buffer.as_ptr() as usize;
        let capacity = buffer.capacity();
        let (last_size, first) = sizes
            .split_last()
            .expect("the fixture is written for bodies of one or more chunks");
        let mut chunks: Vec<NBytes> = first.iter().map(|size| buffer.split_to(*size)).collect();
        chunks.push(match last {
            LastCut::AllThatIsLeft => buffer.take(),
            LastCut::LeavingBytesBehind => buffer.split_to(*last_size),
        });
        let body = Payload::from_stream(futures::stream::iter(
            chunks
                .into_iter()
                .map(Ok::<_, ntex::http::error::PayloadError>),
        ));
        let req = NtexRequest::from((http_req, body));
        let items: Vec<SfBytes> = <NtexRequest as Req<E, E, E>>::try_into_stream(req)
            .expect("request stream construction must succeed")
            .map(|item| item.expect("the stream hands over every chunk"))
            .collect()
            .await;
        let held = items
            .iter()
            .map(|item| {
                let address = item.as_ptr() as usize;
                (
                    item.to_vec(),
                    (allocation..allocation + capacity).contains(&address),
                )
            })
            .collect();
        // Keep the read buffer alive until after comparing addresses, so a
        // copy cannot reuse its allocation.
        drop(buffer);
        let capacities = items
            .into_iter()
            .map(|item| Vec::<u8>::from(item).capacity())
            .collect();
        StreamedStorage { held, capacities }
    })
}

lets_expect! {
    expect(streamed_storage(&sizes, last, limit)) as streamed_chunk_storage {
        let sizes = vec![65];
        let last = LastCut::AllThatIsLeft;
        let limit = 1024;
        to shares_no_storage_with_the_read_buffer { have(held) equal(vec![(vec![b'a'; 65], false)]) }
        to keeps_a_buffer_of_its_length { have(capacities) equal(vec![65]) }
        when the_chunk_is_empty {
            let sizes = vec![0];
            to shares_no_storage_with_the_read_buffer { have(held) equal(vec![(vec![b'a'; 0], false)]) }
            to keeps_a_buffer_of_its_length { have(capacities) equal(vec![0]) }
        }
        when the_chunk_fits_inline {
            let sizes = vec![5];
            to shares_no_storage_with_the_read_buffer { have(held) equal(vec![(vec![b'a'; 5], false)]) }
            to keeps_a_buffer_of_its_length { have(capacities) equal(vec![5]) }
        }
        when the_chunk_is_at_the_inline_boundary {
            let sizes = vec![23];
            to shares_no_storage_with_the_read_buffer { have(held) equal(vec![(vec![b'a'; 23], false)]) }
            to keeps_a_buffer_of_its_length { have(capacities) equal(vec![23]) }
        }
        when the_chunk_exceeds_the_inline_boundary {
            let sizes = vec![24];
            to shares_no_storage_with_the_read_buffer { have(held) equal(vec![(vec![b'a'; 24], false)]) }
            to keeps_a_buffer_of_its_length { have(capacities) equal(vec![24]) }
        }
        when the_chunk_reaches_the_limit {
            let limit = 65;
            to shares_no_storage_with_the_read_buffer { have(held) equal(vec![(vec![b'a'; 65], false)]) }
            to keeps_a_buffer_of_its_length { have(capacities) equal(vec![65]) }
        }
        when the_chunk_leaves_bytes_in_the_read_buffer {
            let last = LastCut::LeavingBytesBehind;
            to shares_no_storage_with_the_read_buffer { have(held) equal(vec![(vec![b'a'; 65], false)]) }
            to keeps_a_buffer_of_its_length { have(capacities) equal(vec![65]) }
            when the_chunk_is_empty {
                let sizes = vec![0];
                to shares_no_storage_with_the_read_buffer { have(held) equal(vec![(vec![b'a'; 0], false)]) }
                to keeps_a_buffer_of_its_length { have(capacities) equal(vec![0]) }
            }
            when the_chunk_fits_inline {
                let sizes = vec![5];
                to shares_no_storage_with_the_read_buffer { have(held) equal(vec![(vec![b'a'; 5], false)]) }
                to keeps_a_buffer_of_its_length { have(capacities) equal(vec![5]) }
            }
            when the_chunk_is_at_the_inline_boundary {
                let sizes = vec![23];
                to shares_no_storage_with_the_read_buffer { have(held) equal(vec![(vec![b'a'; 23], false)]) }
                to keeps_a_buffer_of_its_length { have(capacities) equal(vec![23]) }
            }
            when the_chunk_exceeds_the_inline_boundary {
                let sizes = vec![24];
                to shares_no_storage_with_the_read_buffer { have(held) equal(vec![(vec![b'a'; 24], false)]) }
                to keeps_a_buffer_of_its_length { have(capacities) equal(vec![24]) }
            }
        }
        when the_body_arrives_in_several_chunks {
            let sizes = vec![24, 0, 5, 23, 65];
            to shares_no_storage_with_the_read_buffer {
                have(held) equal(vec![(vec![b'a'; 24], false), (vec![b'b'; 0], false), (vec![b'c'; 5], false), (vec![b'd'; 23], false), (vec![b'e'; 65], false)])
            }
            to keeps_a_buffer_of_its_length { have(capacities) equal(vec![24, 0, 5, 23, 65]) }
            when the_last_chunk_leaves_bytes_in_the_read_buffer {
                let last = LastCut::LeavingBytesBehind;
                to shares_no_storage_with_the_read_buffer {
                    have(held) equal(vec![(vec![b'a'; 24], false), (vec![b'b'; 0], false), (vec![b'c'; 5], false), (vec![b'd'; 23], false), (vec![b'e'; 65], false)])
                }
                to keeps_a_buffer_of_its_length { have(capacities) equal(vec![24, 0, 5, 23, 65]) }
            }
            when the_body_reaches_the_limit {
                let limit = 117;
                to shares_no_storage_with_the_read_buffer {
                    have(held) equal(vec![(vec![b'a'; 24], false), (vec![b'b'; 0], false), (vec![b'c'; 5], false), (vec![b'd'; 23], false), (vec![b'e'; 65], false)])
                }
                to keeps_a_buffer_of_its_length { have(capacities) equal(vec![24, 0, 5, 23, 65]) }
            }
        }
    }
}
