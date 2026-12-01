//! TLS (encrypted) connections, for MUDs that offer a TLS port.
//!
//! Plain Telnet sends everything, passwords included, as readable text. Over
//! TLS the connection is encrypted between Muddy and the game server.
//!
//! Certificates are checked against Mozilla's list of trusted authorities
//! (`webpki-roots`), the same list browsers use. Many MUDs use self-signed
//! certificates, which that check rejects; for those a profile can accept
//! any certificate. That still encrypts the connection, but does not prove
//! you are talking to the real server.

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use tokio_rustls::TlsConnector;

/// How (and whether) to encrypt a connection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TlsMode {
    /// Plain Telnet.
    #[default]
    Off,
    /// TLS, and the certificate must be valid for the host name.
    Verified,
    /// TLS, accepting any certificate (e.g. self-signed). Encrypted, but the
    /// server's identity is not checked.
    AcceptAnyCertificate,
}

impl TlsMode {
    pub fn from_flags(tls: bool, accept_any_certificate: bool) -> Self {
        match (tls, accept_any_certificate) {
            (false, _) => Self::Off,
            (true, false) => Self::Verified,
            (true, true) => Self::AcceptAnyCertificate,
        }
    }

    pub fn is_tls(self) -> bool {
        self != Self::Off
    }
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Builds a connector for `mode` (which must not be `Off`).
pub fn connector(mode: TlsMode) -> Result<TlsConnector, String> {
    let provider = provider();
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|error| format!("TLS setup failed: {error}"))?;
    let config = match mode {
        TlsMode::AcceptAnyCertificate => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAnyCertificate(provider)))
            .with_no_client_auth(),
        TlsMode::Verified | TlsMode::Off => {
            let roots = RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            builder.with_root_certificates(roots).with_no_client_auth()
        }
    };
    Ok(TlsConnector::from(Arc::new(config)))
}

/// The name the certificate must match (a DNS name or an IP address).
pub fn server_name(host: &str) -> Result<ServerName<'static>, String> {
    ServerName::try_from(host.to_string())
        .map_err(|_| format!("\"{host}\" is not a valid host name for TLS"))
}

/// Accepts any certificate, but still checks the handshake signatures, so
/// the connection is encrypted with the key in the presented certificate.
#[derive(Debug)]
struct AcceptAnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AcceptAnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            signature,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            signature,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Explains a failed TLS handshake in plain words.
pub fn describe_handshake_error(error: &std::io::Error, address: &str) -> String {
    let detail = error.to_string();
    let lower = detail.to_ascii_lowercase();
    let hint = if lower.contains("unknownissuer") || lower.contains("unknown issuer") {
        "The server's certificate is not signed by a trusted authority (it is \
         probably self-signed). If you trust this server, tick \"Accept any \
         certificate\" in its profile (Settings → Profiles)."
    } else if lower.contains("notvalidforname") || lower.contains("not valid for name") {
        "The server's certificate is for a different name than the one you \
         connected to. Check the host name."
    } else if lower.contains("expired") {
        "The server's certificate has expired."
    } else if lower.contains("corrupt message")
        || lower.contains("invalidcontenttype")
        || lower.contains("invalid content type")
        || lower.contains("unexpected eof")
        || lower.contains("connection reset")
        || lower.contains("peer is incompatible")
    {
        "This port does not seem to speak TLS. Untick TLS for a plain port, or \
         check the TLS port number on the game's website."
    } else {
        "The secure (TLS) handshake failed."
    };
    format!("TLS connection to {address} failed: {hint} ({detail})")
}

/// Explains a handshake that got no answer in time.
pub fn handshake_timeout_message(address: &str, seconds: u64) -> String {
    format!(
        "TLS connection to {address} failed: no TLS answer within {seconds} seconds. \
         This port is probably a plain Telnet port (untick TLS) or it is blocked."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Error;

    #[test]
    fn modes_from_flags() {
        assert_eq!(TlsMode::from_flags(false, true), TlsMode::Off);
        assert_eq!(TlsMode::from_flags(true, false), TlsMode::Verified);
        assert_eq!(
            TlsMode::from_flags(true, true),
            TlsMode::AcceptAnyCertificate
        );
        assert!(!TlsMode::Off.is_tls());
    }

    #[test]
    fn connectors_build() {
        assert!(connector(TlsMode::Verified).is_ok());
        assert!(connector(TlsMode::AcceptAnyCertificate).is_ok());
    }

    #[test]
    fn server_names() {
        assert!(server_name("aardmud.org").is_ok());
        assert!(server_name("127.0.0.1").is_ok());
        assert!(server_name("not a host").is_err());
    }

    #[test]
    fn handshake_error_hints() {
        let untrusted = Error::other("invalid peer certificate: UnknownIssuer");
        assert!(describe_handshake_error(&untrusted, "h:1").contains("Accept any certificate"));
        let plain = Error::other("received corrupt message of type InvalidContentType");
        assert!(describe_handshake_error(&plain, "h:1").contains("does not seem to speak TLS"));
        let name = Error::other("invalid peer certificate: NotValidForName");
        assert!(describe_handshake_error(&name, "h:1").contains("different name"));
        assert!(handshake_timeout_message("h:23", 15).contains("plain Telnet port"));
    }
}
