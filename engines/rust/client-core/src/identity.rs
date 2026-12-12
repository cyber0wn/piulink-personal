use rand::RngCore;
use rsa::pkcs8::EncodePrivateKey;
use rsa::RsaPrivateKey;
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{
        verify_tls12_signature, verify_tls13_signature, WebPkiSupportedAlgorithms,
    },
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
    server::danger::{ClientCertVerified, ClientCertVerifier},
    CertificateError, DigitallySignedStruct, DistinguishedName, Error, SignatureScheme,
};
use subtle::ConstantTimeEq;
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time};
use zeroize::Zeroizing;

pub struct GeneratedClientIdentity {
    pub cert_pem: Vec<u8>,
    pub pkcs8_der: Zeroizing<Vec<u8>>,
    pub pkcs8_pem: Zeroizing<Vec<u8>>,
}

pub fn parse_asn1_utc_time(value: &str) -> Result<OffsetDateTime, String> {
    let trimmed = value.trim();
    let digits = trimmed
        .strip_suffix('Z')
        .ok_or_else(|| "ASN.1 time must end with Z".to_string())?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("ASN.1 time must contain ASCII digits".to_string());
    }
    let (year, rest) = match digits.len() {
        14 => {
            let y: i32 = digits[0..4].parse().map_err(|_| "invalid year")?;
            (y, &digits[4..])
        }
        12 => {
            let yy: i32 = digits[0..2].parse().map_err(|_| "invalid year")?;
            let y = if yy >= 50 { 1900 + yy } else { 2000 + yy };
            (y, &digits[2..])
        }
        _ => return Err("unsupported ASN.1 time length".to_string()),
    };
    let month_num: u8 = rest[0..2].parse().map_err(|_| "invalid month")?;
    let day: u8 = rest[2..4].parse().map_err(|_| "invalid day")?;
    let hour: u8 = rest[4..6].parse().map_err(|_| "invalid hour")?;
    let minute: u8 = rest[6..8].parse().map_err(|_| "invalid minute")?;
    let second: u8 = rest[8..10].parse().map_err(|_| "invalid second")?;

    let month = Month::try_from(month_num).map_err(|_| "month out of range")?;
    let date = Date::from_calendar_date(year, month, day).map_err(|_| "date out of range")?;
    let tm = Time::from_hms(hour, minute, second).map_err(|_| "time out of range")?;
    Ok(PrimitiveDateTime::new(date, tm).assume_utc())
}

pub fn generate_client_identity(
    not_before: Option<OffsetDateTime>,
    not_after: Option<OffsetDateTime>,
) -> Result<GeneratedClientIdentity, String> {
    let err = || "无法创建本地串流证书。".to_string();
    let rsa_key = RsaPrivateKey::new(&mut rand::rngs::OsRng, 2048).map_err(|_| err())?;
    let der_doc = rsa_key.to_pkcs8_der().map_err(|_| err())?;
    let pkcs8_der = Zeroizing::new(der_doc.as_bytes().to_vec());

    let key_pair = rcgen::KeyPair::from_pkcs8_der_and_sign_algo(
        &PrivatePkcs8KeyDer::from(pkcs8_der.as_slice()),
        &rcgen::PKCS_RSA_SHA256,
    )
    .map_err(|_| err())?;

    let mut params = rcgen::CertificateParams::new(Vec::new()).map_err(|_| err())?;
    let now = OffsetDateTime::now_utc();
    params.not_before = not_before.unwrap_or_else(|| now - time::Duration::days(1));
    params.not_after = not_after.unwrap_or_else(|| now + time::Duration::days(365 * 20));

    let mut serial_bytes = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut serial_bytes);
    let serial = (u64::from_be_bytes(serial_bytes) >> 1).max(1);
    params.serial_number = Some(rcgen::SerialNumber::from(serial));

    params.distinguished_name = rcgen::DistinguishedName::new();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "NVIDIA GameStream Client");

    let cert = params.self_signed(&key_pair).map_err(|_| err())?;
    let pkcs8_pem = Zeroizing::new(key_pair.serialize_pem().into_bytes());
    Ok(GeneratedClientIdentity {
        cert_pem: cert.pem().into_bytes(),
        pkcs8_der,
        pkcs8_pem,
    })
}

pub fn generate_client_identity_asn1_utc(
    not_before: &str,
    not_after: &str,
) -> Result<GeneratedClientIdentity, String> {
    let start = parse_asn1_utc_time(not_before)?;
    let end = parse_asn1_utc_time(not_after)?;
    if end <= start {
        return Err("certificate validity end must be after start".to_string());
    }
    generate_client_identity(Some(start), Some(end))
}

pub fn certificates_from_pem(bytes: &[u8]) -> Result<Vec<CertificateDer<'static>>, ()> {
    let chain = rustls_pemfile::certs(&mut &bytes[..])
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| ())?;
    if chain.is_empty() {
        Err(())
    } else {
        Ok(chain)
    }
}

#[derive(Debug)]
pub struct PinVerifier {
    pub certificate: CertificateDer<'static>,
    pub algorithms: WebPkiSupportedAlgorithms,
}

impl PinVerifier {
    pub fn new(certificate: CertificateDer<'static>, algorithms: WebPkiSupportedAlgorithms) -> Self {
        Self {
            certificate,
            algorithms,
        }
    }

    fn verify_pin(&self, presented: &CertificateDer<'_>) -> Result<(), Error> {
        if self.certificate.as_ref().ct_eq(presented.as_ref()).into() {
            Ok(())
        } else {
            Err(Error::InvalidCertificate(CertificateError::UnknownIssuer))
        }
    }
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.verify_pin(certificate)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

impl ClientCertVerifier for PinVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        certificate: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.verify_pin(certificate)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}
