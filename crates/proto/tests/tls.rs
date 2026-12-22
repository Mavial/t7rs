//! Real handshakes between the two ends of the control connection.

use std::sync::Arc;

use t7_proto::tls::{self, ConnectError, Fingerprint, TlsAcceptor};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::rustls;

use rustls::ServerConfig;
use rustls::crypto::ring::default_provider;
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;

fn new_cert() -> (Vec<u8>, Vec<u8>) {
    let pair = rcgen::generate_simple_self_signed(["t7".to_owned()]).unwrap();
    (pair.cert.der().to_vec(), pair.signing_key.serialize_der())
}

/// Handshakes over an in-memory pipe; returns both exporters and the fingerprint seen.
async fn handshake(
    acceptor: TlsAcceptor,
    pinned: Option<Fingerprint>,
) -> Result<([u8; 32], [u8; 32], Fingerprint), ConnectError> {
    let (client_io, server_io) = tokio::io::duplex(16 * 1024);
    let server = tokio::spawn(async move {
        let mut stream = acceptor.accept(server_io).await.ok()?;
        let mut byte = [0u8; 1];
        stream.read_exact(&mut byte).await.ok()?;
        Some(tls::exporter(stream.get_ref().1))
    });
    let (mut stream, seen) = tls::connect(client_io, pinned).await?;
    stream.write_all(b"x").await.unwrap();
    stream.flush().await.unwrap();
    let client_exporter = tls::exporter(stream.get_ref().1);
    Ok((client_exporter, server.await.unwrap().expect("server side"), seen))
}

fn server(cert: &(Vec<u8>, Vec<u8>)) -> TlsAcceptor {
    tls::acceptor(cert.0.clone(), cert.1.clone()).unwrap()
}

#[tokio::test]
async fn pins_on_first_use_and_refuses_a_changed_certificate() {
    let cert = new_cert();
    let (client, server_side, seen) = handshake(server(&cert), None).await.unwrap();
    assert_eq!(seen, Fingerprint::of(&cert.0));
    assert_eq!(client, server_side, "both ends derive the same exporter");

    let (again, _, _) = handshake(server(&cert), Some(seen)).await.unwrap();
    assert_ne!(again, client, "each connection has its own exporter");

    let other = new_cert();
    match handshake(server(&other), Some(seen)).await {
        Err(ConnectError::CertChanged { pinned, presented }) => {
            assert_eq!(pinned, seen);
            assert_eq!(presented, Fingerprint::of(&other.0));
        }
        res => panic!("expected CertChanged, got {:?}", res.map(|r| r.2)),
    }
}

#[derive(Debug)]
struct Always(Arc<CertifiedKey>);

impl ResolvesServerCert for Always {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.clone())
    }
}

#[tokio::test]
async fn the_pinned_certificate_without_its_key_is_refused() {
    // An impostor replays the real server's certificate but has to sign
    // the handshake with a key of its own.
    let real = new_cert();
    let impostor_key =
        default_provider().key_provider.load_private_key(PrivatePkcs8KeyDer::from(new_cert().1).into()).unwrap();
    let replayed = CertifiedKey::new(vec![real.0.clone().into()], impostor_key);
    let config = ServerConfig::builder_with_provider(Arc::new(default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Always(Arc::new(replayed))));
    let res = handshake(TlsAcceptor::from(Arc::new(config)), Some(Fingerprint::of(&real.0))).await;
    assert!(matches!(res, Err(ConnectError::Io(_))), "{:?}", res.map(|r| r.2));
}
