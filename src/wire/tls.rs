//! Use the same Ed25519 pins as iroh for mutual TLS over layer-3 transports.
//! A tailnet ACL, a shared hub, or a container's source IP is not a Host pin.

use std::sync::Arc;

use iroh::{EndpointId, SecretKey};
use tokio_rustls::{
    TlsAcceptor, TlsConnector,
    rustls::{
        ClientConfig, DigitallySignedStruct, DistinguishedName, Error, ServerConfig,
        SignatureScheme,
        client::{
            AlwaysResolvesClientRawPublicKeys,
            danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        },
        crypto::{CryptoProvider, ring, verify_tls13_signature_with_raw_key},
        pki_types::{
            CertificateDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime,
        },
        server::{
            AlwaysResolvesServerRawPublicKeys,
            danger::{ClientCertVerified, ClientCertVerifier},
        },
        sign::CertifiedKey,
        version::TLS13,
    },
};

pub(super) struct Identity {
    key: Arc<CertifiedKey>,
    crypto: Arc<CryptoProvider>,
    alpn: Vec<u8>,
}

impl Identity {
    pub(super) fn new(key: &SecretKey, alpn: &[u8]) -> anyhow::Result<Self> {
        // RFC 8410 section 10.3: PKCS#8 version 1 wrapping an Ed25519 seed.
        let mut der = [0u8; 48];
        der[..16]
            .copy_from_slice(b"\x30\x2e\x02\x01\x00\x30\x05\x06\x03\x2b\x65\x70\x04\x22\x04\x20");
        der[16..].copy_from_slice(&key.to_bytes());
        let key = ring::sign::any_eddsa_type(&PrivatePkcs8KeyDer::from(der.as_slice()))?;
        let spki = key
            .public_key()
            .ok_or_else(|| anyhow::anyhow!("missing Wire public key"))?;
        let cert = CertificateDer::from(spki.as_ref().to_vec());
        Ok(Self {
            key: Arc::new(CertifiedKey::new(vec![cert], key)),
            crypto: iroh_relay::tls::default_provider(),
            alpn: alpn.to_vec(),
        })
    }

    pub(super) fn acceptor(&self, peers: Vec<EndpointId>) -> Result<TlsAcceptor, Error> {
        let mut config = ServerConfig::builder_with_provider(self.crypto.clone())
            .with_protocol_versions(&[&TLS13])?
            .with_client_cert_verifier(Arc::new(Pins {
                peers,
                crypto: self.crypto.clone(),
            }))
            .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
                self.key.clone(),
            )));
        config.alpn_protocols.push(self.alpn.clone());
        Ok(TlsAcceptor::from(Arc::new(config)))
    }

    pub(super) fn connector(&self, peer: EndpointId) -> Result<TlsConnector, Error> {
        let mut config = ClientConfig::builder_with_provider(self.crypto.clone())
            .with_protocol_versions(&[&TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pins {
                peers: vec![peer],
                crypto: self.crypto.clone(),
            }))
            .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
                self.key.clone(),
            )));
        config.enable_sni = false;
        config.alpn_protocols.push(self.alpn.clone());
        Ok(TlsConnector::from(Arc::new(config)))
    }
}

#[derive(Debug)]
struct Pins {
    peers: Vec<EndpointId>,
    crypto: Arc<CryptoProvider>,
}

impl Pins {
    fn check(&self, key: &CertificateDer<'_>, chain: &[CertificateDer<'_>]) -> Result<(), Error> {
        // RFC 8410 section 10.1: exact DER SubjectPublicKeyInfo for Ed25519.
        const HEADER: &[u8] = b"\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00";
        if chain.is_empty()
            && key
                .as_ref()
                .strip_prefix(HEADER)
                .is_some_and(|raw| self.peers.iter().any(|peer| peer.as_bytes() == raw))
        {
            Ok(())
        } else {
            Err(Error::General("unrecognized Wire public key".into()))
        }
    }
}

// Both rustls verifier interfaces require exactly these methods. Only the
// trust anchor check above is custom; rustls verifies all TLS signatures.
macro_rules! raw_key_verification {
    () => {
        fn requires_raw_public_keys(&self) -> bool {
            true
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            vec![SignatureScheme::ED25519]
        }

        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            Err(Error::General("Wire requires TLS 1.3".into()))
        }

        fn verify_tls13_signature(
            &self,
            msg: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            verify_tls13_signature_with_raw_key(
                msg,
                &SubjectPublicKeyInfoDer::from(cert.as_ref()),
                dss,
                &self.crypto.signature_verification_algorithms,
            )
        }
    };
}

impl ServerCertVerifier for Pins {
    raw_key_verification!();

    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.check(cert, chain)?;
        Ok(ServerCertVerified::assertion())
    }
}

impl ClientCertVerifier for Pins {
    raw_key_verification!();

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.check(cert, chain)?;
        Ok(ClientCertVerified::assertion())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    async fn handshake(
        client: &SecretKey,
        server: &SecretKey,
        allowed: EndpointId,
        expected: EndpointId,
    ) -> anyhow::Result<u8> {
        let (a, b) = duplex(16384);
        let acceptor = Identity::new(server, b"test")?.acceptor(vec![allowed])?;
        let connector = Identity::new(client, b"test")?.connector(expected)?;
        let (mut server, mut client) = tokio::try_join!(
            acceptor.accept(a),
            connector.connect(ServerName::try_from("basedef.wire")?, b)
        )?;
        server.write_u8(33).await?;
        server.flush().await?;
        Ok(client.read_u8().await?)
    }

    #[tokio::test]
    async fn only_the_enrolled_pair_can_exchange_service_data() {
        let a = SecretKey::generate();
        let b = SecretKey::generate();
        let other = SecretKey::generate().public();
        assert_eq!(handshake(&a, &b, a.public(), b.public()).await.unwrap(), 33);
        assert!(handshake(&a, &b, other, b.public()).await.is_err());
        assert!(handshake(&a, &b, a.public(), other).await.is_err());
    }
}
