//! Local certificate authority for `*.localhost` HTTPS.
//!
//! The CA is generated once, persisted under the app data dir (private key
//! mode 0600), and carries a NameConstraints extension that only permits the
//! `.localhost` domain and excludes every IP address — so even a leaked key
//! cannot mint TLS certificates for real sites. Trust is requested for TLS
//! only. Server certificates are issued on demand per SNI host name.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rcgen::{
    BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType, ExtendedKeyUsagePurpose,
    GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose, NameConstraints,
};
use rustls::crypto::ring::sign::any_supported_type;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use time::OffsetDateTime;

const CA_CERT_FILE: &str = "port-bar-ca-v2.pem";
const CA_KEY_FILE: &str = "port-bar-ca-v2.key";
/// The 0.4.0 CA had no IP constraint. It is deleted on start, key first, so
/// that nothing can be signed with it any more even where it was trusted.
const OLD_CA_FILES: [&str; 2] = ["port-bar-ca.key", "port-bar-ca.pem"];
const LEAF_VALIDITY_DAYS: i64 = 30;
/// Re-issue a cached leaf certificate once it is older than this.
const LEAF_REFRESH_AFTER: Duration = Duration::from_secs(20 * 24 * 60 * 60);

/// Returns true for `<label>.localhost` host names made of DNS-safe characters.
pub fn is_localhost_name(host: &str) -> bool {
    let Some(label) = host.strip_suffix(".localhost") else {
        return false;
    };
    !label.is_empty()
        && label.len() <= 63
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
        && !label.starts_with(['-', '.'])
        && !label.ends_with(['-', '.'])
}

pub struct LocalCa {
    cert_path: PathBuf,
    cert_pem: String,
    issuer: Issuer<'static, KeyPair>,
}

impl LocalCa {
    /// Load the CA from `dir`, or generate and persist a new one.
    /// A corrupt or unreadable CA is replaced (callers see `trusted == false`).
    pub fn load_or_create(dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let cert_path = dir.join(CA_CERT_FILE);
        let key_path = dir.join(CA_KEY_FILE);
        for old in OLD_CA_FILES {
            let _ = fs::remove_file(dir.join(old));
        }

        if let Some(ca) = Self::try_load(&cert_path, &key_path) {
            return Ok(ca);
        }
        Self::create(&cert_path, &key_path)
    }

    fn try_load(cert_path: &Path, key_path: &Path) -> Option<Self> {
        let cert_pem = fs::read_to_string(cert_path).ok()?;
        let key_pem = fs::read_to_string(key_path).ok()?;
        let key = KeyPair::from_pem(&key_pem).ok()?;
        let issuer = Issuer::from_ca_cert_pem(&cert_pem, key).ok()?;
        Some(Self {
            cert_path: cert_path.to_path_buf(),
            cert_pem,
            issuer,
        })
    }

    fn create(cert_path: &Path, key_path: &Path) -> Result<Self, String> {
        let key = KeyPair::generate().map_err(|e| e.to_string())?;
        let mut params = CertificateParams::default();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "Gooliya Port Bar Local CA");
        dn.push(DnType::OrganizationName, "Gooliya Port Bar");
        params.distinguished_name = dn;
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        params.name_constraints = Some(NameConstraints {
            permitted_subtrees: vec![GeneralSubtree::DnsName("localhost".to_string())],
            excluded_subtrees: vec![
                GeneralSubtree::IpAddress(CidrSubnet::V4([0; 4], [0; 4])),
                GeneralSubtree::IpAddress(CidrSubnet::V6([0; 16], [0; 16])),
            ],
        });
        let now = OffsetDateTime::now_utc();
        params.not_before = now - time::Duration::days(1);
        params.not_after = now + time::Duration::days(365 * 10);

        let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
        let cert_pem = cert.pem();

        write_private(key_path, key.serialize_pem().as_bytes())?;
        fs::write(cert_path, &cert_pem).map_err(|e| e.to_string())?;

        let issuer = Issuer::from_ca_cert_pem(&cert_pem, key).map_err(|e| e.to_string())?;
        Ok(Self {
            cert_path: cert_path.to_path_buf(),
            cert_pem,
            issuer,
        })
    }

    pub fn cert_path(&self) -> &Path {
        &self.cert_path
    }

    pub fn cert_pem(&self) -> &str {
        &self.cert_pem
    }

    /// Issue a short-lived server certificate for one `.localhost` host name.
    pub fn issue_leaf(&self, host: &str) -> Result<Arc<CertifiedKey>, String> {
        if !is_localhost_name(host) {
            return Err(format!("refusing to issue a certificate for {host}"));
        }
        let leaf_key = KeyPair::generate().map_err(|e| e.to_string())?;
        let mut params = CertificateParams::new(vec![host.to_string()]).map_err(|e| e.to_string())?;
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, host);
        params.distinguished_name = dn;
        params.is_ca = IsCa::NoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let now = OffsetDateTime::now_utc();
        params.not_before = now - time::Duration::days(1);
        params.not_after = now + time::Duration::days(LEAF_VALIDITY_DAYS);

        let cert = params
            .signed_by(&leaf_key, &self.issuer)
            .map_err(|e| e.to_string())?;
        let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der()));
        let signing_key = any_supported_type(&key_der).map_err(|e| e.to_string())?;
        let chain: Vec<CertificateDer<'static>> = vec![cert.der().clone()];
        Ok(Arc::new(CertifiedKey::new(chain, signing_key)))
    }
}

fn write_private(path: &Path, data: &[u8]) -> Result<(), String> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| e.to_string())?;
    file.write_all(data).map_err(|e| e.to_string())?;
    // `mode` only applies on creation; enforce it for pre-existing files too.
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())
}

/// rustls certificate resolver: issues (and caches) a leaf per SNI host name.
/// Server names outside `.localhost` get no certificate, so the handshake fails.
pub struct LeafResolver {
    ca: Arc<LocalCa>,
    cache: Mutex<HashMap<String, (Arc<CertifiedKey>, Instant)>>,
}

impl LeafResolver {
    pub fn new(ca: Arc<LocalCa>) -> Self {
        Self {
            ca,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn resolve_host(&self, host: &str) -> Option<Arc<CertifiedKey>> {
        let host = host.to_ascii_lowercase();
        if !is_localhost_name(&host) {
            return None;
        }
        let mut cache = self.cache.lock().ok()?;
        if let Some((key, issued)) = cache.get(&host) {
            if issued.elapsed() < LEAF_REFRESH_AFTER {
                return Some(key.clone());
            }
        }
        let key = self.ca.issue_leaf(&host).ok()?;
        cache.insert(host, (key.clone(), Instant::now()));
        Some(key)
    }
}

impl std::fmt::Debug for LeafResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LeafResolver")
    }
}

impl ResolvesServerCert for LeafResolver {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.resolve_host(client_hello.server_name()?)
    }
}

fn login_keychain() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Keychains/login.keychain-db"))
}

/// True when the system already trusts the CA certificate for TLS.
pub fn is_trusted(cert_path: &Path) -> bool {
    Command::new("security")
        .args(["verify-cert", "-p", "ssl", "-c"])
        .arg(cert_path)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Add the CA to the user's login keychain as a root trusted for TLS only (not
/// for code signing, S/MIME or anything else). macOS shows its
/// own authorization dialog; a refusal surfaces as `Err`.
pub fn trust(cert_path: &Path) -> Result<(), String> {
    let keychain = login_keychain().ok_or("HOME is not set")?;
    let out = Command::new("security")
        .args(["add-trusted-cert", "-r", "trustRoot", "-p", "ssl", "-k"])
        .arg(&keychain)
        .arg(cert_path)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::client::WebPkiServerVerifier;
    use rustls::pki_types::{ServerName, UnixTime};
    use rustls::client::danger::ServerCertVerifier;
    use rustls::RootCertStore;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "portbar-ca-{tag}-{}-{}",
            std::process::id(),
            OffsetDateTime::now_utc().unix_timestamp_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn verifier(ca: &LocalCa) -> Arc<WebPkiServerVerifier> {
        let der = rustls_pemfile_der(ca.cert_pem());
        let mut roots = RootCertStore::empty();
        roots.add(der).unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
            .build()
            .unwrap()
    }

    fn rustls_pemfile_der(pem: &str) -> CertificateDer<'static> {
        let b64: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
        let bytes = base64_decode(&b64);
        CertificateDer::from(bytes)
    }

    // minimal base64 decoder, test-only (avoids pulling a dependency)
    fn base64_decode(s: &str) -> Vec<u8> {
        let val = |c: u8| match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => 255,
        };
        let mut out = Vec::new();
        let mut buf = 0u32;
        let mut bits = 0;
        for c in s.bytes().filter(|c| *c != b'=') {
            buf = (buf << 6) | val(c) as u32;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((buf >> bits) as u8);
                buf &= (1 << bits) - 1;
            }
        }
        out
    }

    fn verify(ca: &LocalCa, host: &str, issued_for: &str) -> Result<(), rustls::Error> {
        let leaf = ca.issue_leaf(issued_for).unwrap();
        let name = ServerName::try_from(host.to_string()).unwrap();
        verifier(ca)
            .verify_server_cert(&leaf.cert[0], &[], &name, &[], UnixTime::now())
            .map(|_| ())
    }

    #[test]
    fn test_is_localhost_name() {
        assert!(is_localhost_name("ainative.localhost"));
        assert!(is_localhost_name("my-app.localhost"));
        assert!(!is_localhost_name("localhost"));
        assert!(!is_localhost_name("example.com"));
        assert!(!is_localhost_name(".localhost"));
        assert!(!is_localhost_name("-a.localhost"));
        assert!(!is_localhost_name("A.localhost"));
        assert!(!is_localhost_name("a b.localhost"));
    }

    #[test]
    fn test_leaf_san_matches_and_verifies_against_ca() {
        let ca = LocalCa::load_or_create(&temp_dir("leaf")).unwrap();
        assert!(verify(&ca, "ainative.localhost", "ainative.localhost").is_ok());
    }

    #[test]
    fn test_leaf_for_other_name_is_rejected() {
        let ca = LocalCa::load_or_create(&temp_dir("mismatch")).unwrap();
        // certificate issued for a.localhost must not validate for b.localhost
        assert!(verify(&ca, "b.localhost", "a.localhost").is_err());
    }

    #[test]
    fn test_name_constraint_blocks_other_domains() {
        let ca = LocalCa::load_or_create(&temp_dir("nc")).unwrap();
        // bypass the host-name guard: sign a cert for example.com directly
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(vec!["example.com".to_string()]).unwrap();
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let cert = params.signed_by(&key, &ca.issuer).unwrap();
        let name = ServerName::try_from("example.com".to_string()).unwrap();
        let result = verifier(&ca).verify_server_cert(cert.der(), &[], &name, &[], UnixTime::now());
        assert!(result.is_err(), "CA must not validate example.com");
    }

    #[test]
    fn test_name_constraint_blocks_ip_addresses() {
        let ca = LocalCa::load_or_create(&temp_dir("ip")).unwrap();
        for ip in ["8.8.8.8", "127.0.0.1", "2001:4860:4860::8888"] {
            let key = KeyPair::generate().unwrap();
            let mut params = CertificateParams::new(vec![ip.to_string()]).unwrap();
            params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
            let cert = params.signed_by(&key, &ca.issuer).unwrap();
            let name = ServerName::try_from(ip.to_string()).unwrap();
            let result = verifier(&ca).verify_server_cert(cert.der(), &[], &name, &[], UnixTime::now());
            assert!(result.is_err(), "CA must not validate {ip}");
        }
    }

    #[test]
    fn test_old_ca_files_are_deleted() {
        let dir = temp_dir("old");
        for old in OLD_CA_FILES {
            fs::write(dir.join(old), "old").unwrap();
        }
        LocalCa::load_or_create(&dir).unwrap();
        for old in OLD_CA_FILES {
            assert!(!dir.join(old).exists(), "{old} must be gone");
        }
    }

    #[test]
    fn test_issue_leaf_refuses_non_localhost() {
        let ca = LocalCa::load_or_create(&temp_dir("refuse")).unwrap();
        assert!(ca.issue_leaf("example.com").is_err());
    }

    #[test]
    fn test_ca_is_reused_across_loads_and_key_is_private() {
        let dir = temp_dir("reuse");
        let first = LocalCa::load_or_create(&dir).unwrap();
        let second = LocalCa::load_or_create(&dir).unwrap();
        assert_eq!(first.cert_pem(), second.cert_pem());
        // a leaf from the reloaded CA still verifies against the original cert
        assert!(verify(&second, "ainative.localhost", "ainative.localhost").is_ok());
        let mode = fs::metadata(dir.join(CA_KEY_FILE)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn test_corrupt_ca_is_regenerated() {
        let dir = temp_dir("corrupt");
        let first = LocalCa::load_or_create(&dir).unwrap();
        fs::write(dir.join(CA_CERT_FILE), "garbage").unwrap();
        let second = LocalCa::load_or_create(&dir).unwrap();
        assert_ne!(first.cert_pem(), second.cert_pem());
    }

    #[test]
    fn test_resolver_rejects_non_localhost_and_caches() {
        let ca = Arc::new(LocalCa::load_or_create(&temp_dir("resolver")).unwrap());
        let resolver = LeafResolver::new(ca);
        assert!(resolver.resolve_host("example.com").is_none());
        let a = resolver.resolve_host("ainative.localhost").unwrap();
        let b = resolver.resolve_host("AINATIVE.localhost").unwrap();
        assert!(Arc::ptr_eq(&a, &b), "second lookup must hit the cache");
    }
}
