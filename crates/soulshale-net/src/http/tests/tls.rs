//! HTTPS on the game port ([`crate::http::tls`]).

use std::io::{Read as _, Write as _};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};

use super::{ANSWER, HEAD, Recorder, STATUS, exchange, start_with_tls, wait_for};
use crate::Network;
use crate::config::HttpSender;
use crate::http::HttpPlugins;
use crate::http::tls::HttpTls;

fn to_pem(label: &str, der: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut base64 = String::new();
    for three in der.chunks(3) {
        let bits = (0..3).fold(0, |bits, i| {
            bits << 8 | usize::from(three.get(i).copied().unwrap_or(0))
        });
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            let digit = DIGITS.get(bits >> shift & 63).expect("six bits");
            base64.push(if i <= three.len() {
                char::from(*digit)
            } else {
                '='
            });
        }
    }
    format!("-----BEGIN {label}-----\n{base64}\n-----END {label}-----\n")
}

/// The PEM files of a new certificate for `localhost`, and the certificate itself.
fn certificate() -> (String, String, CertificateDer<'static>) {
    let made = rcgen::generate_simple_self_signed(vec!["localhost".into()]).expect("self-signed");
    let key = made.signing_key.serialize_der();
    (
        to_pem("CERTIFICATE", made.cert.der()),
        to_pem("PRIVATE KEY", &key),
        made.cert.der().clone(),
    )
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt")
}

/// Builds a self-signed TLS acceptor and matching client connector for localhost tests.
#[allow(
    deprecated,
    reason = "newer rustls deprecates the ring provider for lacking post-quantum key exchange"
)]
fn test_tls_pair() -> (HttpTls, TlsConnector) {
    let (cert, key, trusted) = certificate();
    let server = HttpTls::from_pem_slices(cert.as_bytes(), key.as_bytes()).expect("tls");
    let mut roots = rustls::RootCertStore::empty();
    roots.add(trusted).expect("add root");
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("versions")
    .with_root_certificates(roots)
    .with_no_client_auth();
    (server, TlsConnector::from(Arc::new(client)))
}

/// Sends `bytes` over TLS; everything the server answers until it closes the connection.
fn tls_exchange(network: &Network, connector: &TlsConnector, bytes: &[u8]) -> Vec<u8> {
    let exchange = async {
        let tcp = TcpStream::connect(network.local_addr())
            .await
            .expect("connect");
        let mut tls = connector
            .connect(localhost(), tcp)
            .await
            .expect("handshake");
        tls.write_all(bytes).await.expect("send");
        let mut got = Vec::new();
        tls.read_to_end(&mut got).await.expect("a clean end");
        got
    };
    runtime()
        .block_on(async { tokio::time::timeout(Duration::from_secs(10), exchange).await })
        .expect("closed in time")
}

fn localhost() -> ServerName<'static> {
    ServerName::try_from("localhost").expect("server name")
}

/// Starts a network of `max` Java connections with HTTPS and a handler that answers every
/// request, or takes none.
fn start_tls(
    takes: bool,
    tls: HttpTls,
    nethernet: Option<HttpSender>,
    max: usize,
) -> (Network, Arc<HttpPlugins>, Arc<Recorder>) {
    let recorder = Arc::new(Recorder {
        take: takes,
        answer: true,
        close: takes,
        ..Recorder::default()
    });
    let plugins = Arc::new(HttpPlugins::default());
    let network = start_with_tls(&recorder, &plugins, nethernet, Some(tls), max);
    (network, plugins, recorder)
}

/// A TLS request is decrypted, marked on every event, and answered over TLS.
#[test]
fn a_taken_tls_request_is_answered() {
    let (tls, connector) = test_tls_pair();
    let (network, plugins, recorder) = start_tls(true, tls, None, 1024);
    let sent = [HEAD, b"body"].concat();
    assert_eq!(tls_exchange(&network, &connector, &sent), ANSWER);
    assert_eq!(
        wait_for(&recorder, 3),
        [
            ("Request".to_owned(), HEAD.to_vec()),
            ("Data".to_owned(), b"body".to_vec()),
            ("Closed".to_owned(), Vec::new()),
        ]
    );
    assert_eq!(recorder.tls_flags(), [true, true, true]);
    assert_eq!(plugins.open(), 0);
    network.shutdown();
}

/// A TLS request no handler takes is closed cleanly and never goes to `NetherNet`.
#[test]
fn a_declined_tls_request_closes_without_nethernet() {
    let (tls, connector) = test_tls_pair();
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let (network, plugins, recorder) = start_tls(false, tls, Some(tx), 1024);
    assert_eq!(tls_exchange(&network, &connector, HEAD), b"");
    assert!(rx.try_recv().is_err(), "TLS must not go to NetherNet");
    assert_eq!(recorder.tls_flags(), [true]);
    assert_eq!(plugins.open(), 0);
    network.shutdown();
}

/// Without a handler a TLS handshake is left to Minecraft although a certificate is there.
#[test]
fn tls_is_ignored_without_handlers() {
    let (tls, _connector) = test_tls_pair();
    let (network, plugins, recorder) = start_tls(true, tls, None, 1024);
    plugins.set_wanted(false);
    let hello = [0x16, 0x03, 0x01, 0x00, 0x05, 1, 2, 3, 4, 5];
    assert_eq!(exchange(&network, &hello), b"");
    assert_eq!(recorder.seen().len(), 0);
    network.shutdown();
}

/// Broken and stalled handshakes end in time and give the only Java place back.
#[test]
fn failed_handshakes_give_their_place_back() {
    let (tls, connector) = test_tls_pair();
    let (network, _plugins, recorder) = start_tls(true, tls, None, 1);
    for hello in [
        &[0x16, 0x03, 0x01, 0x00, 0x05, 0xff, 0xff, 0xff, 0xff, 0xff][..],
        &[0x16, 0x03, 0x01],
        &[0x16],
    ] {
        let started = std::time::Instant::now();
        assert_eq!(exchange(&network, hello), b"");
        assert!(started.elapsed() < Duration::from_millis(950), "{hello:?}");
    }
    assert_eq!(recorder.seen().len(), 0);
    assert_eq!(tls_exchange(&network, &connector, HEAD), ANSWER);
    network.shutdown();
}

/// Files that are no usable pair are refused, and the errors never repeat a key.
#[test]
fn unusable_pem_is_refused() {
    let (cert, key, _) = certificate();
    let (_, other_key, _) = certificate();
    let one_line = "-----BEGIN PRIVATE KEY----- MIIEvQ";
    for (cert, key) in [
        ("", ""),
        ("no certificate", key.as_str()),
        (cert.as_str(), "no key"),
        (cert.as_str(), other_key.as_str()),
        (cert.as_str(), one_line),
        (one_line, key.as_str()),
    ] {
        let error = HttpTls::from_pem_slices(cert.as_bytes(), key.as_bytes()).expect_err("no pair");
        assert!(
            !error.contains("MIIEvQ") && !error.contains("77, 73, 73"),
            "{error}"
        );
    }
}

/// `load_pem` reads files, also through links, and refuses a folder and a file that is too large.
#[test]
fn pem_files_are_loaded() {
    let dir = std::env::temp_dir().join(format!("soulshale-net-tls-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let (cert, key, _) = certificate();
    let file = |name: &str, content: &[u8]| {
        let path = dir.join(name);
        std::fs::write(&path, content).expect("write");
        path
    };
    let (cert, key) = (
        file("fullchain.pem", cert.as_bytes()),
        file("privkey.pem", key.as_bytes()),
    );
    let large = usize::try_from(crate::http::tls::MAX_PEM_BYTES).expect("fits") + 1;
    let large = file("large.pem", &vec![b'a'; large]);
    let loaded = [&cert, &dir, &large].map(|cert| HttpTls::load_pem(cert, &key).is_ok());
    #[cfg(unix)]
    let linked = {
        let link = dir.join("link.pem");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&key, &link).expect("link");
        HttpTls::load_pem(&cert, &link).is_ok()
    };
    std::fs::remove_dir_all(&dir).expect("remove");
    assert_eq!(loaded, [true, false, false]);
    #[cfg(unix)]
    assert!(linked);
}

/// A stalled shutdown honors both the idle deadline and `drop_plugin` (TLS `close_notify`
/// loops on pending writes).
#[tokio::test]
async fn shutdown_honors_idle_and_drop_plugin() {
    // Bytes that wait in front of the end while the client reads nothing.
    let (near, _far) = tokio::io::duplex(1);
    let mut stalled = tokio::io::BufWriter::new(near);
    stalled.write_all(b"unread").await.expect("buffered");

    let conn = crate::http::HttpConn::new();
    let started = std::time::Instant::now();
    let dropped =
        crate::http::shutdown_stream(&mut stalled, &conn, Duration::from_millis(80)).await;
    assert!(!dropped);
    assert!(started.elapsed() < Duration::from_secs(2));

    let conn = Arc::new(crate::http::HttpConn::new());
    let notifier = Arc::clone(&conn);
    let wake = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        notifier.out().dropped = true;
        notifier.wake.notify_one();
    });
    let started = std::time::Instant::now();
    let dropped = crate::http::shutdown_stream(&mut stalled, &conn, Duration::from_secs(10)).await;
    wake.await.expect("wake task");
    assert!(dropped);
    assert!(started.elapsed() < Duration::from_secs(2));
}

/// A request head that is too long gets its 431 over TLS too, before any handler is asked.
#[test]
fn tls_head_too_long_returns_431() {
    let (tls, connector) = test_tls_pair();
    let (network, _plugins, recorder) = start_tls(true, tls, None, 1024);
    let mut long = b"GET /".to_vec();
    long.resize(crate::http::MAX_HEAD + 100, b'a');
    let got = tls_exchange(&network, &connector, &long);
    assert!(got.starts_with(b"HTTP/1.1 431 "), "{got:?}");
    assert_eq!(recorder.seen().len(), 0);
    network.shutdown();
}

/// A TLS connection takes its place among the taken ones before the handshake: without room it is
/// closed at once.
#[test]
fn a_tls_connection_counts_before_its_handshake() {
    let (server_tls, _connector) = test_tls_pair();
    let recorder = Arc::new(Recorder::default());
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let plugins = Arc::new(HttpPlugins::with_room(0));
    let network = start_with_tls(&recorder, &plugins, Some(tx), Some(server_tls), 1024);
    let started = std::time::Instant::now();
    // Half a `ClientHello`: with room the server would wait for the rest.
    assert_eq!(exchange(&network, &[0x16, 0x03, 0x01]), b"");
    assert!(started.elapsed() < Duration::from_millis(400));
    assert!(rx.try_recv().is_err(), "TLS must not go to NetherNet");
    assert_eq!(recorder.seen().len(), 0);
    network.shutdown();
}

/// Handshakes start one after another, never many at once.
#[tokio::test]
async fn handshakes_are_spaced() {
    let handshakes = crate::http::Handshakes::new();
    let started = std::time::Instant::now();
    for _ in 0..11 {
        handshakes.turn().await;
    }
    assert!(started.elapsed() >= crate::http::HANDSHAKE_GAP * 10);
}

/// A handshake that stalls holds no place of a Java connection: with room for one, the server
/// list still answers before the handshake times out.
#[test]
fn a_stalled_handshake_leaves_room_for_players() {
    let (tls, _connector) = test_tls_pair();
    let (network, _plugins, _recorder) = start_tls(true, tls, None, 1);
    let mut stalled = std::net::TcpStream::connect(network.local_addr()).expect("connect");
    stalled.write_all(&[0x16, 0x03, 0x01]).expect("send");
    let started = std::time::Instant::now();
    let answered = || {
        let mut client = std::net::TcpStream::connect(network.local_addr()).expect("connect");
        client
            .set_read_timeout(Some(Duration::from_millis(100)))
            .expect("timeout");
        let _ = client.write_all(STATUS);
        client.read(&mut [0u8; 16]).is_ok_and(|n| n > 0)
    };
    // The first tries may come before the server looked at the stalled one.
    while !answered() {
        assert!(started.elapsed() < Duration::from_millis(400));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(started.elapsed() < Duration::from_millis(450));
    network.shutdown();
}

/// The operator hears of a certificate that is over or ends within two weeks.
#[test]
fn a_certificate_that_ends_is_told() {
    let (tls, _) = test_tls_pair();
    // The end rcgen gives: 4096-01-01.
    let end = tls.ends.expect("an end").to_unix_duration();
    let at = |days: u64| tls.ending(end.saturating_sub(Duration::from_hours(days * 24)));
    assert_eq!(at(15), None);
    let soon = at(13).expect("a warning");
    assert!(soon.contains("ends on 4096-01-01"), "{soon}");
    let over = tls.ending(end + Duration::from_secs(1)).expect("a warning");
    assert!(over.contains("ended on 4096-01-01"), "{over}");
}

/// A certificate set later is what the connections from then on get.
#[test]
fn a_renewed_certificate_is_used_at_once() {
    let (first, _) = test_tls_pair();
    let (second, connector) = test_tls_pair();
    let (network, _plugins, _recorder) = start_tls(true, first, None, 1024);
    network.http_tls().set(Some(second));
    assert_eq!(tls_exchange(&network, &connector, HEAD), ANSWER);
    network.shutdown();
}

/// The tunnel carries Minecraft only: a TLS connection through it is left to Minecraft.
#[test]
fn there_is_no_tls_through_the_tunnel() {
    let (server_tls, connector) = test_tls_pair();
    let (network, _plugins, recorder) = start_tls(true, server_tls, None, 1024);
    let shaken = runtime().block_on(async {
        let relay = soulshale_platform::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = relay.local_addr().expect("addr");
        let tcp = TcpStream::connect(addr).await.expect("connect");
        let (socket, from) = relay.accept().await.expect("accept");
        network.stream_acceptor().accept_tunnel(socket, from, 1);
        tokio::time::timeout(Duration::from_secs(10), connector.connect(localhost(), tcp)).await
    });
    assert!(shaken.expect("closed in time").is_err());
    assert_eq!(recorder.seen().len(), 0);
    network.shutdown();
}

/// A client that reads slowly gets the end of an answer although nothing is written after it and
/// the connection stays open.
#[tokio::test]
async fn the_end_of_a_tls_answer_does_not_wait_for_another_write() {
    const LEN: usize = 100_000;
    let (server_tls, connector) = test_tls_pair();
    // Takes less at once than a TLS record.
    let (near, far) = tokio::io::duplex(4096);
    let server = tokio::spawn(async move {
        let stream = server_tls.accept(far).await.expect("handshake");
        let conn = crate::http::HttpConn::new();
        conn.out().queue.push_back(vec![7; LEN]);
        crate::http::run(&conn, stream, b"", Duration::from_secs(20), &|_, _| {}).await
    });
    let mut tls = connector
        .connect(localhost(), near)
        .await
        .expect("handshake");
    let mut got = vec![0; LEN];
    tokio::time::timeout(Duration::from_secs(5), tls.read_exact(&mut got))
        .await
        .expect("the end of the answer is missing")
        .expect("read");
    drop(tls);
    assert!(!server.await.expect("server"));
}
