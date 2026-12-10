#[path = "support/http_lab.rs"]
mod lab;
use lab::{response, run};
use server_storage_reads::{
    protocol::{Method, TransportFailure},
    response_ipc::Reply,
    LIST_BYTES, TEXT_BYTES,
};

#[test]
fn methods_signed_bytes_status_redirect_and_information() {
    for method in [Method::Get, Method::Propfind] {
        let input = run(
            response(207, "", b"ordinary"),
            1,
            vec![],
            method,
            TEXT_BYTES,
            |r| {
                assert!(
                    matches!(r,Reply::Http{status:207,capped:false,payload}if *payload==b"ordinary")
                )
            },
        );
        let text = std::str::from_utf8(&input).unwrap_or_else(|_| unreachable!());
        assert!(text.starts_with(match method {
            Method::Get => "GET /a%2Fb?X=a%2Fb&X=2 HTTP/1.1\r\n",
            Method::Propfind => "PROPFIND /a%2Fb?X=a%2Fb&X=2 HTTP/1.1\r\n",
            Method::Put | Method::Mkcol | Method::Delete => unreachable!("reads only here"),
        }));
        let text = text.to_ascii_lowercase();
        assert!(
            text.contains("host: signed.synthetic:987\r\n")
                && text.contains("authorization: synthetic only\r\n")
                && text.contains("x-fixed: first\r\n")
                && text.contains("x-fixed: second\r\n")
        );
    }
    for status in [204, 500, 502, 302] {
        run(
            response(status, "", if status == 204 { b"" } else { b"ignored" }),
            1,
            vec![],
            Method::Get,
            TEXT_BYTES,
            |r| {
                assert!(
                    matches!(r,Reply::Http{status:s,capped:false,payload}if *s==status&&payload.is_empty())
                )
            },
        );
    }
    run(
        response(302, "Location: /another\r\n", b""),
        1,
        vec![],
        Method::Get,
        TEXT_BYTES,
        |r| {
            assert!(matches!(
                r,
                Reply::Failure {
                    failure: TransportFailure::Redirect,
                    ..
                }
            ))
        },
    );
    run(
        b"HTTP/1.1 103 Early Hints\r\nLink: </fixed>\r\n\r\n".to_vec(),
        1,
        response(200, "", b"final"),
        Method::Get,
        TEXT_BYTES,
        |r| assert!(matches!(r,Reply::Http{status:200,payload,..}if *payload==b"final")),
    );
}
#[test]
fn decoded_cap_lookahead_and_trailer_limits() {
    for cap in [TEXT_BYTES, LIST_BYTES] {
        for size in [cap, cap + 1, cap + 4096] {
            run(
                response(200, "", &vec![b'x'; size]),
                1,
                vec![],
                Method::Get,
                cap,
                |r| {
                    assert!(
                        matches!(r,Reply::Http{status:200,capped,payload}if *capped==(size>cap)&&payload.len()==size.min(cap+1))
                    )
                },
            );
        }
    }
    run(b"HTTP/1.1 200 Fine\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\nX-Fixed: trailer\r\n\r\n".to_vec(),1,vec![],Method::Get,TEXT_BYTES,|r|assert!(matches!(r,Reply::Http{payload,..}if *payload==b"abc")));
    let mut trailer = b"HTTP/1.1 200 Fine\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nX: ".to_vec();
    trailer.extend_from_slice(&vec![b'a'; 16384]);
    trailer.extend_from_slice(b"\r\n\r\n");
    run(trailer, 1, vec![], Method::Get, TEXT_BYTES, |r| {
        assert!(matches!(
            r,
            Reply::Failure {
                failure: TransportFailure::Body,
                ..
            }
        ))
    });
}
#[test]
fn framing_header_wire_and_encoding_refusals() {
    for message in [
        b"HTTP/1.1 200 Fine\r\nContent-Length: 5\r\n\r\na".to_vec(),
        b"HTTP/1.1 200 Fine\r\nTransfer-Encoding: chunked\r\n\r\ninvalid\r\n".to_vec(),
        response(200, "Content-Encoding: gzip\r\n", b"not decoded"),
    ] {
        run(message, 1, vec![], Method::Get, TEXT_BYTES, |r| {
            assert!(matches!(
                r,
                Reply::Failure {
                    failure: TransportFailure::Body,
                    ..
                }
            ))
        });
    }
    let mut header = b"HTTP/1.1 200 Fine\r\n".to_vec();
    for _ in 0..100 {
        header.extend_from_slice(b"X: a\r\n");
    }
    header.extend_from_slice(b"Content-Length: 0\r\n\r\n");
    run(header, 1, vec![], Method::Get, TEXT_BYTES, |r| {
        assert!(matches!(
            r,
            Reply::Failure {
                failure: TransportFailure::Header,
                ..
            }
        ))
    });
    let mut info = b"HTTP/1.1 103 Hint\r\nX: ".to_vec();
    info.extend_from_slice(&vec![b'a'; 4000]);
    info.extend_from_slice(b"\r\n\r\n");
    run(
        info,
        17000,
        response(200, "", b""),
        Method::Get,
        TEXT_BYTES,
        |r| {
            assert!(matches!(
                r,
                Reply::Failure {
                    failure: TransportFailure::Header,
                    ..
                }
            ))
        },
    );
}
