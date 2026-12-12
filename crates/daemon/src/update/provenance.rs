//! GitHub Release 的来源证明和安装策略，校验过程只使用本地数据。

use ring::{digest, signature};
use sigstore_verify::crypto::{self, CryptoProvider, HashContext, SigningScheme};
use sigstore_verify::trust_root::{TrustedRoot, SIGSTORE_PRODUCTION_TRUSTED_ROOT};
use sigstore_verify::types::{Bundle, HashAlgorithm, Sha256Hash, SignatureContent, Statement};
use sigstore_verify::{IdentityMatcher, VerificationPolicy, Verifier};

use super::Version;

const ISSUER: &str = "https://token.actions.githubusercontent.com";
const WORKFLOW: &str = "https://github.com/anycon-ai/anycon/.github/workflows/release.yml";
const STATEMENT: &str = "https://in-toto.io/Statement/v1";
const PREDICATE: &str = "https://slsa.dev/provenance/v1";

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    #[error("could not initialize the Sigstore verifier")]
    Verifier,
    #[error("invalid Sigstore bundle")]
    Bundle,
    #[error("missing Rekor inclusion proof or signed entry timestamp")]
    Log,
    #[error("invalid in-toto provenance statement")]
    Statement,
    #[error("the attestation does not name this archive and SHA-256 digest")]
    Subject,
    #[error(transparent)]
    Verification(#[from] sigstore_verify::Error),
}

pub(super) fn verify(bytes: &[u8], version: &Version, filename: &str, sha256: [u8; 32]) -> Result<(), Error> {
    let root = TrustedRoot::from_json(SIGSTORE_PRODUCTION_TRUSTED_ROOT).map_err(|_| Error::Verifier)?;
    verify_with_root(bytes, WORKFLOW, version, filename, sha256.into(), &root)
}

fn verify_with_root(
    bytes: &[u8],
    workflow: &str,
    version: &Version,
    filename: &str,
    sha256: Sha256Hash,
    root: &TrustedRoot,
) -> Result<(), Error> {
    let bundle: Bundle = serde_json::from_slice(bytes).map_err(|_| Error::Bundle)?;
    let SignatureContent::DsseEnvelope(envelope) = &bundle.content else {
        return Err(Error::Statement);
    };
    let statement: Statement = serde_json::from_slice(envelope.payload.as_bytes()).map_err(|_| Error::Statement)?;
    if statement.type_ != STATEMENT || statement.predicate_type != PREDICATE {
        return Err(Error::Statement);
    }
    if !statement.subject.iter().any(|s| s.name == filename && s.digest.sha256 == Some(sha256)) {
        return Err(Error::Subject);
    }
    let entries = &bundle.verification_material.tlog_entries;
    if entries.is_empty()
        || entries
            .iter()
            .any(|e| e.inclusion_proof.is_none() || e.inclusion_promise.is_none() || e.integrated_time.is_none())
    {
        return Err(Error::Log);
    }
    static PROVIDER: RingProvider = RingProvider;
    static INIT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !INIT.get_or_init(|| crypto::install_default_provider(&PROVIDER).is_ok()) {
        return Err(Error::Verifier);
    }
    let verifier = Verifier::new(root)?;
    let policy = VerificationPolicy::new(IdentityMatcher::Uri(format!("{workflow}@refs/tags/v{version}")), ISSUER);
    let result = verifier.verify(sha256, &bundle, &policy)?;
    let time = result.integrated_time().ok_or(Error::Log)?;
    // 只有验证过的 Rekor 时间才能作为证书有效期的依据。
    if !result.certificate_verified() || !result.tlog_verified() || !result.verified_timestamps().contains(&time) {
        return Err(Error::Log);
    }
    Ok(())
}

// 使用 daemon TLS 已有的 ring 后端。证书链、日志证明和 DSSE 由上游校验器负责。
#[derive(Debug)]
struct RingProvider;

struct RingHash(digest::Context);

impl HashContext for RingHash {
    fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    fn finalize(self: Box<Self>) -> Vec<u8> {
        self.0.finish().as_ref().to_vec()
    }
}

impl CryptoProvider for RingProvider {
    fn hash(&self, algorithm: HashAlgorithm) -> crypto::Result<Box<dyn HashContext>> {
        let algorithm = match algorithm {
            HashAlgorithm::Sha2256 => &digest::SHA256,
            HashAlgorithm::Sha2384 => &digest::SHA384,
            HashAlgorithm::Sha2512 => &digest::SHA512,
            other => return Err(crypto::Error::UnsupportedAlgorithm(format!("{other:?}"))),
        };
        Ok(Box::new(RingHash(digest::Context::new(algorithm))))
    }

    fn verify_raw(&self, scheme: SigningScheme, key: &[u8], data: &[u8], sig: &[u8]) -> crypto::Result<()> {
        use signature::*;
        let algorithm: &dyn VerificationAlgorithm = match scheme {
            SigningScheme::EcdsaP256Sha256 => &ECDSA_P256_SHA256_ASN1,
            SigningScheme::EcdsaP256Sha384 => &ECDSA_P256_SHA384_ASN1,
            SigningScheme::EcdsaP384Sha256 => &ECDSA_P384_SHA256_ASN1,
            SigningScheme::EcdsaP384Sha384 => &ECDSA_P384_SHA384_ASN1,
            SigningScheme::Ed25519 => &ED25519,
            SigningScheme::RsaPkcs1Sha256 => &RSA_PKCS1_2048_8192_SHA256,
            SigningScheme::RsaPkcs1Sha384 => &RSA_PKCS1_2048_8192_SHA384,
            SigningScheme::RsaPkcs1Sha512 => &RSA_PKCS1_2048_8192_SHA512,
            SigningScheme::RsaPssSha256 => &RSA_PSS_2048_8192_SHA256,
            SigningScheme::RsaPssSha384 => &RSA_PSS_2048_8192_SHA384,
            SigningScheme::RsaPssSha512 => &RSA_PSS_2048_8192_SHA512,
            _ => return Err(crypto::Error::UnsupportedAlgorithm(scheme.name().into())),
        };
        UnparsedPublicKey::new(algorithm, key).verify(data, sig).map_err(|_| crypto::Error::SignatureInvalid { scheme })
    }

    fn verify_prehashed(&self, scheme: SigningScheme, _: &[u8], _: &[u8], _: &[u8]) -> crypto::Result<()> {
        // DSSE 对完整的 PAE 消息验签。这里不接受裸摘要签名。
        Err(crypto::Error::UnsupportedAlgorithm(format!("prehashed {}", scheme.name())))
    }
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use serde_json::Value;

    use super::*;

    const FIXTURE: &str = include_str!("../../tests/fixtures/update/v0.4.7.sigstore.json");
    const SUMS: &str = include_str!("../../tests/fixtures/update/SHA256SUMS");
    const ARCHIVE: &str = "anycon-aarch64-apple-darwin.tar.gz";
    const VERSION: Version = Version { major: 0, minor: 4, patch: 7 };

    fn digest_for(filename: &str) -> [u8; 32] {
        let (hash, _) = SUMS
            .lines()
            .find_map(|line| {
                let (hash, name) = line.split_once("  ")?;
                (name == filename).then_some((hash, name))
            })
            .unwrap();
        let mut digest = [0; 32];
        hex::decode_to_slice(hash, &mut digest).unwrap();
        digest
    }

    fn flip_encoded_bit(encoded: &str, start: usize) -> String {
        let mut bytes = STANDARD.decode(encoded).unwrap();
        bytes[start] ^= 1;
        STANDARD.encode(bytes)
    }

    fn rejects_tampering(
        change: impl FnOnce(&mut Value),
        expected: fn(&sigstore_verify::TransparencyLogError) -> bool,
    ) {
        let mut bundle = serde_json::from_str(FIXTURE).unwrap();
        change(&mut bundle);
        let bytes = serde_json::to_vec(&bundle).unwrap();
        let result = verify(&bytes, &VERSION, ARCHIVE, digest_for(ARCHIVE));
        assert!(
            matches!(&result, Err(Error::Verification(sigstore_verify::Error::TransparencyLog(e))) if expected(e)),
            "{result:?}"
        );
    }

    #[test]
    fn verifies_real_release_bundle() {
        for filename in [
            ARCHIVE,
            "anycon-x86_64-apple-darwin.tar.gz",
            "anycon-aarch64-unknown-linux-gnu.tar.gz",
            "anycon-x86_64-unknown-linux-gnu.tar.gz",
        ] {
            verify(FIXTURE.as_bytes(), &VERSION, filename, digest_for(filename)).unwrap();
        }
    }

    #[test]
    fn rejects_altered_inclusion_proof() {
        rejects_tampering(
            |bundle| {
                let hash = &mut bundle["verificationMaterial"]["tlogEntries"][0]["inclusionProof"]["hashes"][0];
                *hash = flip_encoded_bit(hash.as_str().unwrap(), 0).into();
            },
            |e| matches!(e, sigstore_verify::TransparencyLogError::InclusionProof(_)),
        );
    }

    #[test]
    fn rejects_altered_signed_entry_timestamp() {
        rejects_tampering(
            |bundle| {
                let sig =
                    &mut bundle["verificationMaterial"]["tlogEntries"][0]["inclusionPromise"]["signedEntryTimestamp"];
                *sig = flip_encoded_bit(sig.as_str().unwrap(), 12).into();
            },
            |e| matches!(e, sigstore_verify::TransparencyLogError::InclusionPromise(_)),
        );
    }

    #[test]
    fn rejects_altered_integrated_time() {
        rejects_tampering(
            |bundle| {
                let time = &mut bundle["verificationMaterial"]["tlogEntries"][0]["integratedTime"];
                // 改一秒仍在证书有效期内，必须因为签名不符而拒绝。
                *time = (time.as_str().unwrap().parse::<i64>().unwrap() + 1).to_string().into();
            },
            |e| matches!(e, sigstore_verify::TransparencyLogError::InclusionPromise(_)),
        );
    }

    #[test]
    fn rejects_altered_checkpoint_signature() {
        rejects_tampering(
            |bundle| {
                let envelope =
                    &mut bundle["verificationMaterial"]["tlogEntries"][0]["inclusionProof"]["checkpoint"]["envelope"];
                let (prefix, sig) = envelope.as_str().unwrap().trim_end().rsplit_once(' ').unwrap();
                // 保留签名者和密钥提示，只修改签名字节。
                *envelope = format!("{prefix} {}\n\n", flip_encoded_bit(sig, 16)).into();
            },
            |e| matches!(e, sigstore_verify::TransparencyLogError::Checkpoint(_)),
        );
    }

    #[test]
    fn requires_the_exact_release_tag_repository_and_workflow() {
        let root = TrustedRoot::from_json(SIGSTORE_PRODUCTION_TRUSTED_ROOT).unwrap();
        let wrong_version = Version { patch: VERSION.patch + 1, ..VERSION };
        for (workflow, version) in [
            (WORKFLOW, wrong_version),
            ("https://github.com/anycon-ai/other/.github/workflows/release.yml", VERSION),
            ("https://github.com/anycon-ai/anycon/.github/workflows/build.yml", VERSION),
        ] {
            assert!(matches!(
                verify_with_root(FIXTURE.as_bytes(), workflow, &version, ARCHIVE, digest_for(ARCHIVE).into(), &root),
                Err(Error::Verification(sigstore_verify::Error::IdentityMismatch { .. }))
            ));
        }
    }

    #[test]
    fn requires_fulcio_chain_to_the_production_root() {
        use sigstore_verify::trust_root::SIGSTORE_STAGING_TRUSTED_ROOT;
        let mut root = TrustedRoot::from_json(SIGSTORE_PRODUCTION_TRUSTED_ROOT).unwrap();
        let staging = TrustedRoot::from_json(SIGSTORE_STAGING_TRUSTED_ROOT).unwrap();
        root.certificate_authorities = staging.certificate_authorities;
        assert!(matches!(
            verify_with_root(FIXTURE.as_bytes(), WORKFLOW, &VERSION, ARCHIVE, digest_for(ARCHIVE).into(), &root),
            Err(Error::Verification(sigstore_verify::Error::Certificate(
                sigstore_verify::CertificateError::ChainInvalid(_)
            )))
        ));
    }

    #[test]
    fn requires_the_digest_on_the_same_subject_as_the_filename() {
        let wrong_digest = digest_for("anycon-x86_64-apple-darwin.tar.gz");
        assert!(matches!(verify(FIXTURE.as_bytes(), &VERSION, ARCHIVE, wrong_digest), Err(Error::Subject)));
        assert!(matches!(
            verify(FIXTURE.as_bytes(), &VERSION, "other.tar.gz", digest_for(ARCHIVE)),
            Err(Error::Subject)
        ));
    }

    #[test]
    fn rejects_another_predicate_or_altered_dsse_signature() {
        let mut bundle: Value = serde_json::from_str(FIXTURE).unwrap();
        let signature = &mut bundle["dsseEnvelope"]["signatures"][0]["sig"];
        *signature = flip_encoded_bit(signature.as_str().unwrap(), 16).into();
        let verify_bundle =
            |bundle: &Value| verify(&serde_json::to_vec(bundle).unwrap(), &VERSION, ARCHIVE, digest_for(ARCHIVE));
        let result = verify_bundle(&bundle);
        assert!(
            matches!(
                &result,
                Err(Error::Verification(sigstore_verify::Error::SignatureInvalid {
                    content: sigstore_verify::SignedContent::DsseEnvelope,
                    source: crypto::Error::SignatureInvalid { scheme: SigningScheme::EcdsaP256Sha256 },
                    ..
                }))
            ),
            "{result:?}"
        );

        let mut bundle: Value = serde_json::from_str(FIXTURE).unwrap();
        let payload = &mut bundle["dsseEnvelope"]["payload"];
        let mut statement: Value =
            serde_json::from_slice(&STANDARD.decode(payload.as_str().unwrap()).unwrap()).unwrap();
        statement["predicateType"] = "https://example.org/other".into();
        *payload = STANDARD.encode(serde_json::to_vec(&statement).unwrap()).into();
        assert!(matches!(verify_bundle(&bundle), Err(Error::Statement)));
    }
}
