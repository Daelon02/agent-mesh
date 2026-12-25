//! Keep the installation key in the OS keyring. Reissue the leaf when SANs change.
use super::*;
use axum::extract::ConnectInfo;
use base64::{engine::general_purpose::STANDARD, Engine};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use p256::{
    ecdsa::{signature::Signer, Signature, SigningKey},
    pkcs8::EncodePrivateKey,
};
use rcgen::{CertificateParams, PublicKeyData, SignatureAlgorithm, PKCS_ECDSA_P256_SHA256};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use tokio_rustls::{
    rustls::{self, pki_types::PrivatePkcs8KeyDer},
    TlsAcceptor,
};

const KEY: &str = "remote_control_tls_key";
const CERT: &str = "remote_control_tls_leaf";

struct Issuer(SigningKey, p256::Sec1Point);
impl PublicKeyData for Issuer {
    fn der_bytes(&self) -> &[u8] {
        self.1.as_bytes()
    }
    fn algorithm(&self) -> &'static SignatureAlgorithm {
        &PKCS_ECDSA_P256_SHA256
    }
}
impl rcgen::SigningKey for Issuer {
    fn sign(&self, msg: &[u8]) -> Result<Vec<u8>, rcgen::Error> {
        let sig: Signature = self
            .0
            .try_sign(msg)
            .map_err(|_| rcgen::Error::RemoteKeyError)?;
        Ok(sig.to_der().as_bytes().to_vec())
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Leaf {
    sans: Vec<String>,
    der: String,
    expires: i64,
}
pub(super) struct Identity {
    pub fingerprint: String,
    pub der: Vec<u8>,
    pub acceptor: TlsAcceptor,
}
fn invalid() -> AppError {
    error("Unable to load the local TLS identity.")
}
pub(super) fn identity(store: &dyn SecretStore, ips: &[Ipv4Addr]) -> AppResult<Identity> {
    let (key, new) = match store.get_secret(KEY) {
        Ok(s) => (
            SigningKey::from_slice(&STANDARD.decode(s).map_err(|_| invalid())?)
                .map_err(|_| invalid())?,
            false,
        ),
        Err(AppError::NotFound(_)) => {
            let mut seed = [0u8; 32];
            getrandom::fill(&mut seed).map_err(|_| invalid())?;
            let key = SigningKey::from_slice(&seed).map_err(|_| invalid())?;
            store.set_secret(KEY, &STANDARD.encode(seed))?;
            (key, true)
        }
        Err(e) => return Err(e),
    };
    let pkcs8 = key.to_pkcs8_der().map_err(|_| invalid())?;
    let mut sans = vec!["localhost".to_owned()];
    sans.extend(ips.iter().map(ToString::to_string));
    let now = OffsetDateTime::now_utc();
    let cached = match store.get_secret(CERT) {
        Ok(s) => serde_json::from_str::<Leaf>(&s).ok(),
        Err(AppError::NotFound(_)) => None,
        Err(e) => return Err(e),
    };
    let der = if let Some(leaf) =
        cached.filter(|c| !new && c.sans == sans && c.expires > now.unix_timestamp() + 86400)
    {
        STANDARD.decode(leaf.der).map_err(|_| invalid())?
    } else {
        let point = key.verifying_key().to_sec1_point(false);
        let mut params = CertificateParams::new(sans.clone()).map_err(|_| invalid())?;
        params.distinguished_name = rcgen::DistinguishedName::new();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "Agent Mesh");
        params.not_before = now - time::Duration::minutes(5);
        params.not_after = now + time::Duration::days(365);
        let mut serial = [0u8; 16];
        getrandom::fill(&mut serial).map_err(|_| invalid())?;
        params.serial_number = Some(serial.to_vec().into());
        let expires = params.not_after.unix_timestamp();
        let cert = params
            .self_signed(&Issuer(key, point))
            .map_err(|_| invalid())?;
        let der = cert.der().to_vec();
        let leaf = Leaf {
            sans,
            der: STANDARD.encode(&der),
            expires,
        };
        store.set_secret(CERT, &serde_json::to_string(&leaf).map_err(|_| invalid())?)?;
        der
    };
    let fingerprint = Sha256::digest(&der)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");
    let config =
        rustls::ServerConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|_| invalid())?
            .with_no_client_auth()
            .with_single_cert(
                vec![der.clone().into()],
                PrivatePkcs8KeyDer::from(pkcs8.as_bytes().to_vec()).into(),
            )
            .map_err(|_| invalid())?;
    Ok(Identity {
        fingerprint,
        der,
        acceptor: TlsAcceptor::from(Arc::new(config)),
    })
}

// Handshakes run concurrently under a bound. A stalled peer cannot block accept.
pub(super) async fn serve(
    listener: TcpListener,
    router: Router,
    acceptor: TlsAcceptor,
    stop: CancellationToken,
) {
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _=stop.cancelled()=>break,
            _=tasks.join_next(),if !tasks.is_empty()=>{},
            result=listener.accept(),if tasks.len()<128=>{
                let Ok((tcp,addr))=result else {tokio::time::sleep(Duration::from_millis(100)).await;continue};
                let accept=acceptor.clone();
                let app=router.clone().layer(axum::Extension(ConnectInfo(addr)));
                tasks.spawn(async move{
                    let Ok(Ok(stream))=tokio::time::timeout(Duration::from_secs(8),accept.accept(tcp)).await else{return};
                    let _=hyper::server::conn::http1::Builder::new().timer(TokioTimer::new())
                        .header_read_timeout(Duration::from_secs(15))
                        .serve_connection(TokioIo::new(stream),TowerToHyperService::new(app))
                        .with_upgrades().await;
                });
            }
        }
    }
}
