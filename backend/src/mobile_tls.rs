use anyhow::{ensure, Context, Result};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, Issuer, KeyPair,
    PublicKeyData,
};
use sha2::{Digest, Sha256};
use std::fs;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

const TLS_DIRECTORY: &str = "mobile-tls";
const CA_CERTIFICATE: &str = "ca.pem";
const CA_KEY: &str = "ca-key.pem";

pub(crate) fn ca_certificate_path(data_dir: &Path) -> PathBuf {
    data_dir.join(TLS_DIRECTORY).join(CA_CERTIFICATE)
}

pub(crate) struct MobileCa {
    pub(crate) certificate_path: PathBuf,
    pub(crate) fingerprint: String,
    issuer: Issuer<'static, KeyPair>,
}

impl MobileCa {
    pub(crate) fn load(data_dir: &Path) -> Result<Self> {
        let directory = data_dir.join(TLS_DIRECTORY);
        fs::create_dir_all(&directory).context("创建手机 HTTPS 证书目录失败")?;
        let certificate_path = ca_certificate_path(data_dir);
        let key_path = directory.join(CA_KEY);

        let key_exists = key_path
            .try_exists()
            .context("检查手机 HTTPS CA 私钥失败")?;
        let key = if key_exists {
            let pem = fs::read_to_string(&key_path).context("读取手机 HTTPS CA 私钥失败")?;
            KeyPair::from_pem(&pem).context("解析手机 HTTPS CA 私钥失败")?
        } else {
            KeyPair::generate()?
        };
        let certificate = if key_exists && certificate_path.try_exists()? {
            fs::read_to_string(&certificate_path).context("读取手机 HTTPS CA 证书失败")?
        } else {
            let mut params = CertificateParams::default();
            params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
            let mut name = DistinguishedName::new();
            name.push(DnType::CommonName, "MeshShare Local CA");
            params.distinguished_name = name;
            let certificate = params.self_signed(&key)?.pem();
            crate::fsutil::atomic_write(&certificate_path, certificate.as_bytes())?;
            // 证书写入出错或提交中断时，缺失的私钥仍会让下次启动重试。
            if !key_exists {
                crate::fsutil::atomic_write_private(&key_path, key.serialize_pem().as_bytes())?;
            }
            certificate
        };
        let pem = pem::parse(certificate.as_bytes()).context("解析手机 HTTPS CA 证书失败")?;
        let der = pem.contents();
        let (_, parsed) =
            x509_parser::parse_x509_certificate(der).context("解析手机 HTTPS CA 证书失败")?;
        ensure!(
            parsed.public_key().raw == key.subject_public_key_info(),
            "手机 HTTPS CA 证书与私钥不匹配，请恢复配对的 CA 文件"
        );
        Ok(Self {
            certificate_path,
            fingerprint: format!("{:x}", Sha256::digest(der)),
            issuer: Issuer::from_ca_cert_der(&der.into(), key)?,
        })
    }

    /// 叶证书及私钥随监听器更新，CA 持久化供浏览器和 Agent 验证。
    pub(crate) fn issue(&self, addresses: &[Ipv4Addr]) -> Result<(Vec<u8>, Vec<u8>)> {
        let names = if addresses.is_empty() {
            vec!["localhost".to_string()]
        } else {
            addresses.iter().map(ToString::to_string).collect()
        };
        let key = KeyPair::generate()?;
        let certificate = CertificateParams::new(names)?.signed_by(&key, &self.issuer)?;
        Ok((
            certificate.pem().into_bytes(),
            key.serialize_pem().into_bytes(),
        ))
    }
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;

    #[test]
    fn failed_certificate_write_keeps_a_missing_ca_key_absent() {
        let directory = tempfile::tempdir().unwrap();
        let certificate_path = ca_certificate_path(directory.path());
        let key_path = certificate_path.with_file_name(CA_KEY);
        // 一个目录占用证书路径时，证书文件无法原子替换。
        fs::create_dir_all(&certificate_path).unwrap();
        assert!(MobileCa::load(directory.path()).is_err());
        assert!(!key_path.exists(), "证书提交失败后仍应能重试生成 CA");

        fs::remove_dir(&certificate_path).unwrap();
        let ca = MobileCa::load(directory.path()).unwrap();
        assert!(key_path.is_file());
        assert_eq!(
            MobileCa::load(directory.path()).unwrap().fingerprint,
            ca.fingerprint
        );

        let saved_key = fs::read(&key_path).unwrap();
        fs::remove_file(&certificate_path).unwrap();
        MobileCa::load(directory.path()).unwrap();
        assert_eq!(fs::read(&key_path).unwrap(), saved_key);
    }

    #[test]
    fn mismatched_ca_is_rejected_without_replacing_the_trust_material() {
        let directory = tempfile::tempdir().unwrap();
        let ca = MobileCa::load(directory.path()).unwrap();
        let original_certificate = fs::read(&ca.certificate_path).unwrap();
        let key_path = ca.certificate_path.with_file_name(CA_KEY);
        let original_key = fs::read(&key_path).unwrap();
        let replacement = KeyPair::generate().unwrap().serialize_pem();
        fs::write(&key_path, replacement.as_bytes()).unwrap();

        let error = MobileCa::load(directory.path()).err().unwrap();
        assert!(error.to_string().contains("不匹配"));
        assert_eq!(
            fs::read(&ca.certificate_path).unwrap(),
            original_certificate
        );
        assert_eq!(fs::read(&key_path).unwrap(), replacement.as_bytes());

        fs::write(&key_path, original_key).unwrap();
        assert_eq!(
            MobileCa::load(directory.path()).unwrap().fingerprint,
            ca.fingerprint
        );
    }
}
