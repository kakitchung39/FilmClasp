use std::collections::BTreeSet;
use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use rcgen::{CertificateParams, DnType, KeyPair, SanType};
use snapshelf_protocol::format_cert_fingerprint;

pub struct TlsMaterial {
    pub cert_path: PathBuf,
    pub key_path: PathBuf,
    pub sha256_fingerprint: String,
}

/// 加载或首次自动生成长期自签名 TLS 证书（原子写入 + 私钥 0600 权限 + SAN 去重），返回 SHA-256 指纹
pub fn ensure_self_signed_tls(
    data_dir: &Path,
    extra_san: Option<&str>,
) -> Result<TlsMaterial, String> {
    let tls_dir = data_dir.join("tls");
    fs::create_dir_all(&tls_dir).map_err(|e| format!("create tls dir failed: {e}"))?;

    let cert_path = tls_dir.join("server.crt");
    let key_path = tls_dir.join("server.key");

    if !cert_path.exists() || !key_path.exists() {
        let mut dns_sans = BTreeSet::new();
        dns_sans.insert("localhost".to_string());
        let mut ip_sans = BTreeSet::new();

        if let Some(raw_san) = extra_san {
            for entry in raw_san.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if let Ok(ip) = entry.parse::<std::net::IpAddr>() {
                    ip_sans.insert(ip);
                } else {
                    dns_sans.insert(entry.to_string());
                }
            }
        }

        let mut params = CertificateParams::new(dns_sans.into_iter().collect::<Vec<_>>())
            .map_err(|e| format!("cert params error: {e}"))?;
        params
            .distinguished_name
            .push(DnType::CommonName, "SnapShelf Self-Hosted");

        for ip in ip_sans {
            params.subject_alt_names.push(SanType::IpAddress(ip));
        }

        let key_pair = KeyPair::generate().map_err(|e| format!("keygen failed: {e}"))?;
        let cert = params
            .self_signed(&key_pair)
            .map_err(|e| format!("self-sign failed: {e}"))?;

        let cert_pem = cert.pem();
        let key_pem = key_pair.serialize_pem();

        // 原子写入证书与私钥，避免启动中断产生不匹配文件
        let nonce = snapshelf_protocol::new_item_id();
        let cert_tmp = tls_dir.join(format!("server.crt.{nonce}.tmp"));
        let key_tmp = tls_dir.join(format!("server.key.{nonce}.tmp"));

        fs::write(&key_tmp, &key_pem).map_err(|e| format!("write key tmp failed: {e}"))?;
        restrict_private_key_permissions(&key_tmp)?;
        fs::write(&cert_tmp, &cert_pem).map_err(|e| format!("write cert tmp failed: {e}"))?;

        fs::rename(&key_tmp, &key_path).map_err(|e| format!("publish key failed: {e}"))?;
        fs::rename(&cert_tmp, &cert_path).map_err(|e| format!("publish cert failed: {e}"))?;
    } else {
        restrict_private_key_permissions(&key_path)?;
    }

    let cert_file = fs::File::open(&cert_path).map_err(|e| format!("open cert failed: {e}"))?;
    let mut reader = BufReader::new(cert_file);
    let certs: Vec<_> = rustls_pemfile::certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("parse cert pem failed: {e}"))?;
    let first = certs
        .first()
        .ok_or_else(|| "no certificate found in server.crt".to_string())?;

    let sha256_fingerprint = format_cert_fingerprint(first.as_ref());

    Ok(TlsMaterial {
        cert_path,
        key_path,
        sha256_fingerprint,
    })
}

fn restrict_private_key_permissions(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o600);
        fs::set_permissions(path, perms).map_err(|e| format!("chmod 0600 key failed: {e}"))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
