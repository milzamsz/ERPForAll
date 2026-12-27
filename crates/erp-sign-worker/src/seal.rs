// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{
    Credential, MAX_OUTPUT_BYTES, Profile, Result, SealedPdf, WorkerError, protocol::file,
};
use cryptoki::{
    context::{CInitializeArgs, CInitializeFlags, Pkcs11},
    mechanism::Mechanism,
    object::{Attribute, ObjectClass, ObjectHandle},
    session::{Session, UserType},
    types::AuthPin,
};
use openssl::{
    hash::MessageDigest,
    nid::Nid,
    pkcs12::Pkcs12,
    pkey::{Id, PKey, Private},
    sign::{Signer as LocalSigner, Verifier},
    stack::Stack,
    x509::{X509, X509StoreContext, store::X509StoreBuilder},
};
use sealwax_sign::{
    Algorithm, Kind, Options, Policy, Signer, SigningInput, TimestampClient, Timestamping, Trust,
};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const MAX_CERT_FILE: usize = 256 * 1024;
const MAX_SECRET_FILE: usize = 1024;

fn path(base: &Path, value: &Path) -> PathBuf {
    base.parent().unwrap_or_else(|| Path::new(".")).join(value)
}

fn certs(config: &Path, filename: &Path) -> Result<Vec<X509>> {
    let bytes = file(&path(config, filename), MAX_CERT_FILE)?;
    let list = if bytes.starts_with(b"-----BEGIN") {
        X509::stack_from_pem(&bytes).map_err(|_| WorkerError::Credential)?
    } else {
        vec![X509::from_der(&bytes).map_err(|_| WorkerError::Credential)?]
    };
    if list.is_empty() || list.len() > 32 {
        return Err(WorkerError::Credential);
    }
    Ok(list)
}

fn leaf(config: &Path, profile: &Profile) -> Result<X509> {
    let mut list = certs(config, &profile.certificate)?;
    if list.len() != 1 {
        return Err(WorkerError::Config(
            "provide one signing certificate for each profile",
        ));
    }
    list.pop().ok_or(WorkerError::Credential)
}

fn as_der(certs: Vec<X509>) -> Result<Vec<Vec<u8>>> {
    certs
        .iter()
        .map(|cert| cert.to_der().map_err(|_| WorkerError::Credential))
        .collect()
}

fn optional_certs(config: &Path, filename: Option<&Path>) -> Result<Vec<X509>> {
    filename.map_or_else(|| Ok(Vec::new()), |file| certs(config, file))
}

pub(crate) fn profile_identity(profile: &Profile, config: &Path) -> Result<String> {
    let cert = leaf(config, profile)?
        .to_der()
        .map_err(|_| WorkerError::Credential)?;
    Ok(format!(
        "{}:{}",
        profile.id,
        hex::encode(Sha256::digest(cert))
    ))
}

fn secret(base: &Path, filename: &Path) -> Result<Zeroizing<String>> {
    let filename = path(base, filename);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = std::fs::symlink_metadata(&filename)?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(WorkerError::Config(
                "use a private regular password or PIN file with mode 0600",
            ));
        }
    }
    let bytes = Zeroizing::new(file(&filename, MAX_SECRET_FILE)?);
    let value = std::str::from_utf8(&bytes)
        .map_err(|_| WorkerError::Credential)?
        .trim_end_matches(['\r', '\n']);
    if value.is_empty() || value.chars().any(char::is_control) {
        return Err(WorkerError::Credential);
    }
    Ok(Zeroizing::new(value.to_owned()))
}

enum Key {
    Software(PKey<Private>),
    Hardware(Session, ObjectHandle),
}

struct Keys {
    key: Key,
    certificate: Vec<u8>,
    chain: Vec<Vec<u8>>,
    algorithm: Algorithm,
}

impl Signer for Keys {
    fn certificate(&self) -> &[u8] {
        &self.certificate
    }
    fn chain(&self) -> &[Vec<u8>] {
        &self.chain
    }
    fn algorithm(&self) -> Algorithm {
        self.algorithm
    }

    fn sign(&self, message: &[u8], digest: &[u8]) -> std::result::Result<Vec<u8>, String> {
        let error = |_| "Organization key operation was refused.".to_owned();
        match &self.key {
            Key::Software(key) => {
                let mut signature =
                    LocalSigner::new(MessageDigest::sha256(), key).map_err(error)?;
                signature.sign_oneshot_to_vec(message).map_err(error)
            }
            Key::Hardware(session, key) => {
                let (mechanism, data) = match self.algorithm {
                    Algorithm::RsaPkcs1Sha256 => (Mechanism::Sha256RsaPkcs, message),
                    Algorithm::EcdsaSha256 => (Mechanism::Ecdsa, digest),
                    _ => return Err("Unsupported hardware signing algorithm.".into()),
                };
                session
                    .sign(&mechanism, *key, data)
                    .map_err(|_| "Organization token refused signing.".into())
            }
        }
    }
}

fn algorithm(cert: &X509) -> Result<Algorithm> {
    let key = cert.public_key().map_err(|_| WorkerError::Credential)?;
    match key.id() {
        Id::RSA if key.bits() >= 2048 && key.bits() <= 4096 => Ok(Algorithm::RsaPkcs1Sha256),
        Id::EC
            if key
                .ec_key()
                .is_ok_and(|public| public.group().curve_name() == Some(Nid::X9_62_PRIME256V1)) =>
        {
            Ok(Algorithm::EcdsaSha256)
        }
        _ => Err(WorkerError::Config(
            "use an RSA-2048 to RSA-4096 or supported P-256 certificate",
        )),
    }
}

fn key_proof(key: &Keys, cert: &X509) -> Result<()> {
    let public = cert.public_key().map_err(|_| WorkerError::Credential)?;
    let mut message = [0u8; 32];
    openssl::rand::rand_bytes(&mut message).map_err(|_| WorkerError::Credential)?;
    let digest = Sha256::digest(message);
    let mut proof = key
        .sign(&message, &digest)
        .map_err(|_| WorkerError::Credential)?;
    if key.algorithm == Algorithm::EcdsaSha256 && matches!(key.key, Key::Hardware(..)) {
        if proof.len() != 64 {
            return Err(WorkerError::Credential);
        }
        let r =
            openssl::bn::BigNum::from_slice(&proof[..32]).map_err(|_| WorkerError::Credential)?;
        let s =
            openssl::bn::BigNum::from_slice(&proof[32..]).map_err(|_| WorkerError::Credential)?;
        proof = openssl::ecdsa::EcdsaSig::from_private_components(r, s)
            .and_then(|value| value.to_der())
            .map_err(|_| WorkerError::Credential)?;
    }
    let mut verifier =
        Verifier::new(MessageDigest::sha256(), &public).map_err(|_| WorkerError::Credential)?;
    if !verifier
        .verify_oneshot(&proof, &message)
        .map_err(|_| WorkerError::Credential)?
    {
        return Err(WorkerError::Credential);
    }
    Ok(())
}

fn key_id(value: &str) -> Result<Vec<u8>> {
    if !(2..=128).contains(&value.len())
        || !value.len().is_multiple_of(2)
        || !value.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(WorkerError::Config(
            "set a hexadecimal PKCS#11 key identifier",
        ));
    }
    (0..value.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&value[i..i + 2], 16).map_err(|_| WorkerError::Credential))
        .collect()
}

fn token_module(path: PathBuf) -> Result<Pkcs11> {
    // The worker accepts one PDF. Keep the provider mapped until process exit:
    // providers can register process-level callbacks into their module at initialization.
    static MODULE: std::sync::Mutex<Option<(PathBuf, Pkcs11)>> = std::sync::Mutex::new(None);
    let mut loaded = MODULE.lock().map_err(|_| WorkerError::Credential)?;
    if let Some((loaded_path, provider)) = &*loaded {
        if loaded_path != &path {
            return Err(WorkerError::Config(
                "a signing worker accepts one PKCS#11 module",
            ));
        }
        return Ok(provider.clone());
    }
    let provider = Pkcs11::new(&path).map_err(|_| WorkerError::Credential)?;
    provider
        .initialize(CInitializeArgs::new(CInitializeFlags::OS_LOCKING_OK))
        .map_err(|_| WorkerError::Credential)?;
    *loaded = Some((path, provider.clone()));
    Ok(provider)
}

fn key(config: &Path, source: &Credential, cert: &X509) -> Result<(Key, Vec<X509>)> {
    match source {
        Credential::Pkcs12 {
            bundle,
            password_file,
        } => {
            let password = secret(config, password_file)?;
            let bytes = Zeroizing::new(file(&path(config, bundle), MAX_CERT_FILE)?);
            let parsed = Pkcs12::from_der(&bytes)
                .and_then(|pfx| pfx.parse2(password.as_str()))
                .map_err(|_| WorkerError::Credential)?;
            let key = parsed.pkey.ok_or(WorkerError::Credential)?;
            let own_cert = parsed.cert.ok_or(WorkerError::Credential)?;
            let public_key = cert.public_key().map_err(|_| WorkerError::Credential)?;
            if own_cert.to_der().map_err(|_| WorkerError::Credential)?
                != cert.to_der().map_err(|_| WorkerError::Credential)?
                || !key.public_eq(&public_key)
            {
                return Err(WorkerError::Credential);
            }
            Ok((
                Key::Software(key),
                parsed
                    .ca
                    .map_or_else(Vec::new, |certs| certs.into_iter().collect()),
            ))
        }
        Credential::Pkcs11 {
            module,
            token_serial,
            key_id: id,
            pin_file,
        } => {
            let pin = secret(config, pin_file)?;
            let id = key_id(id)?;
            let token = token_module(path(config, module))?;
            let mut slots = token
                .get_slots_with_initialized_token()
                .map_err(|_| WorkerError::Credential)?
                .into_iter()
                .filter(|slot| {
                    token
                        .get_token_info(*slot)
                        .is_ok_and(|info| info.serial_number() == token_serial)
                });
            let slot = slots.next().ok_or(WorkerError::Credential)?;
            if slots.next().is_some() {
                return Err(WorkerError::Credential);
            }
            let session = token
                .open_ro_session(slot)
                .map_err(|_| WorkerError::Credential)?;
            session
                .login(
                    UserType::User,
                    Some(&AuthPin::new(pin.as_str().to_owned().into())),
                )
                .map_err(|_| WorkerError::Credential)?;
            let keys = session
                .find_objects(&[
                    Attribute::Class(ObjectClass::PRIVATE_KEY),
                    Attribute::Id(id),
                    Attribute::Sign(true),
                ])
                .map_err(|_| WorkerError::Credential)?;
            let [key] = keys.as_slice() else {
                return Err(WorkerError::Credential);
            };
            Ok((Key::Hardware(session, *key), Vec::new()))
        }
    }
}

fn verify_chain(config: &Path, profile: &Profile, leaf: &X509, chain: &[X509]) -> Result<()> {
    let mut store = X509StoreBuilder::new().map_err(|_| WorkerError::Credential)?;
    for root in certs(config, &profile.signer_roots)? {
        store.add_cert(root).map_err(|_| WorkerError::Credential)?;
    }
    let mut untrusted = Stack::new().map_err(|_| WorkerError::Credential)?;
    for cert in chain {
        untrusted
            .push(cert.clone())
            .map_err(|_| WorkerError::Credential)?;
    }
    let mut context = X509StoreContext::new().map_err(|_| WorkerError::Credential)?;
    if !context
        .init(&store.build(), leaf, &untrusted, |current| {
            current.verify_cert()
        })
        .map_err(|_| WorkerError::Credential)?
    {
        return Err(WorkerError::Credential);
    }
    Ok(())
}

struct Tsa {
    http: reqwest::blocking::Client,
    url: reqwest::Url,
}

impl Tsa {
    fn new(profile: &Profile) -> Result<Self> {
        let url = reqwest::Url::parse(&profile.tsa_url)
            .map_err(|_| WorkerError::Config("configure a trusted HTTPS timestamp URL"))?;
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(WorkerError::Config(
                "configure a trusted HTTPS timestamp URL without credentials",
            ));
        }
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(12))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|_| WorkerError::Signature)?;
        Ok(Self { http, url })
    }
}

impl TimestampClient for Tsa {
    fn timestamp(&self, request: &[u8]) -> std::result::Result<Vec<u8>, String> {
        let err = || "Trusted timestamp service is unavailable.".to_owned();
        let response = self
            .http
            .post(self.url.clone())
            .header("Content-Type", "application/timestamp-query")
            .header("Accept", "application/timestamp-reply")
            .body(request.to_vec())
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .map_err(|_| err())?;
        let mut bytes = Vec::new();
        response
            .take(256 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| err())?;
        if bytes.len() > 256 * 1024 {
            return Err(err());
        }
        Ok(bytes)
    }
}

pub(crate) fn seal(config: &Path, profile: &Profile, pdf: Vec<u8>) -> Result<SealedPdf> {
    let cert = leaf(config, profile)?;
    let algorithm = algorithm(&cert)?;
    let (key, mut chain) = key(config, &profile.credential, &cert)?;
    chain.extend(optional_certs(
        config,
        profile.certificate_chain.as_deref(),
    )?);
    verify_chain(config, profile, &cert, &chain)?;
    let signer = Keys {
        key,
        certificate: cert.to_der().map_err(|_| WorkerError::Credential)?,
        chain: as_der(chain)?,
        algorithm,
    };
    // Verify token key/certificate correspondence before issuing a document signature.
    if matches!(signer.key, Key::Hardware(..)) {
        key_proof(&signer, &cert)?;
    }
    let fingerprint = hex::encode(Sha256::digest(&signer.certificate));
    let trust = Trust::new(
        &as_der(certs(config, &profile.tsa_roots)?)?,
        &as_der(optional_certs(
            config,
            profile.tsa_intermediates.as_deref(),
        )?)?,
    )
    .map_err(|_| WorkerError::Signature)?;
    let tsa = Tsa::new(profile)?;
    seal_with_timestamp(pdf, &signer, &trust, &tsa, fingerprint)
}

fn seal_with_timestamp(
    pdf: Vec<u8>,
    signer: &dyn Signer,
    trust: &Trust,
    tsa: &dyn TimestampClient,
    fingerprint: String,
) -> Result<SealedPdf> {
    let opts = Options::new(
        "ERPForAllOrganizationSeal",
        Kind::Certification { permissions: 1 },
    );
    let mut bounds = sealwax_core::Limits::default();
    bounds.max_unpacked_bytes = 128 * 1024 * 1024;
    bounds.max_stream_bytes = 48 * 1024 * 1024;
    bounds.deadline = Some(Instant::now() + Duration::from_secs(30));
    let signed = SigningInput::open(pdf, Some(bounds))
        .and_then(|pdf| {
            pdf.sign(
                signer,
                &opts,
                Some(&Timestamping {
                    client: tsa,
                    trust,
                    policy: Policy::Required,
                }),
            )
        })
        .map_err(|_| WorkerError::Signature)?;
    if signed.pdf.len() > MAX_OUTPUT_BYTES || signed.timestamp.is_none() {
        return Err(WorkerError::Signature);
    }
    let verified = SigningInput::open(signed.pdf.clone(), Some(bounds))
        .and_then(|pdf| pdf.verify_signatures())
        .map_err(|_| WorkerError::Signature)?;
    let [check] = verified.as_slice() else {
        return Err(WorkerError::Signature);
    };
    if check.integrity != sealwax_sign::Integrity::Intact
        || check.later_revisions != 0
        || check.timestamp_time.is_none()
    {
        return Err(WorkerError::Signature);
    }
    Ok(SealedPdf {
        bytes: signed.pdf,
        certificate_sha256: fingerprint,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use openssl::{
        asn1::Asn1Time,
        rsa::Rsa,
        x509::{
            X509NameBuilder,
            extension::{BasicConstraints, ExtendedKeyUsage, KeyUsage},
        },
    };
    use std::{fs, process::Command};

    fn fixture_cert(name: &str, tsa: bool) -> (PKey<Private>, X509) {
        let key = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
        let cert = certificate_for(name, &key, &key, tsa);
        (key, cert)
    }

    fn certificate_for<T: openssl::pkey::HasPublic>(
        name: &str,
        public: &openssl::pkey::PKeyRef<T>,
        signer: &PKey<Private>,
        tsa: bool,
    ) -> X509 {
        let mut distinguished = X509NameBuilder::new().unwrap();
        distinguished.append_entry_by_text("CN", name).unwrap();
        let distinguished = distinguished.build();
        let mut cert = X509::builder().unwrap();
        cert.set_version(2).unwrap();
        let serial = openssl::bn::BigNum::from_u32(if tsa { 2 } else { 1 })
            .unwrap()
            .to_asn1_integer()
            .unwrap();
        cert.set_serial_number(&serial).unwrap();
        cert.set_subject_name(&distinguished).unwrap();
        cert.set_issuer_name(&distinguished).unwrap();
        cert.set_pubkey(public).unwrap();
        cert.set_not_before(&Asn1Time::days_from_now(0).unwrap())
            .unwrap();
        cert.set_not_after(&Asn1Time::days_from_now(2).unwrap())
            .unwrap();
        cert.append_extension(BasicConstraints::new().critical().build().unwrap())
            .unwrap();
        cert.append_extension(
            KeyUsage::new()
                .critical()
                .digital_signature()
                .build()
                .unwrap(),
        )
        .unwrap();
        if tsa {
            cert.append_extension(
                ExtendedKeyUsage::new()
                    .critical()
                    .time_stamping()
                    .build()
                    .unwrap(),
            )
            .unwrap();
        }
        cert.sign(signer, MessageDigest::sha256()).unwrap();
        cert.build()
    }

    struct OfflineTsa {
        folder: PathBuf,
    }

    impl TimestampClient for OfflineTsa {
        fn timestamp(&self, request: &[u8]) -> std::result::Result<Vec<u8>, String> {
            let req = self.folder.join("request.der");
            fs::write(&req, request).map_err(|error| error.to_string())?;
            let response = Command::new("openssl")
                .args([
                    "ts",
                    "-reply",
                    "-config",
                    "tsa.conf",
                    "-queryfile",
                    "request.der",
                ])
                .current_dir(&self.folder)
                .output()
                .map_err(|error| error.to_string())?;
            if !response.status.success() {
                return Err("Test timestamp authority refused the request".to_owned());
            }
            Ok(response.stdout)
        }
    }

    struct UnavailableTsa;
    impl TimestampClient for UnavailableTsa {
        fn timestamp(&self, _request: &[u8]) -> std::result::Result<Vec<u8>, String> {
            Err("Fixture TSA declined".into())
        }
    }

    #[test]
    #[ignore = "requires OpenSSL CLI and Poppler pdfsig"]
    fn pfx_signs_with_a_required_trusted_timestamp_and_poppler_verifies_the_pdf() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (key, cert) = fixture_cert("Test Organization Signer", false);
        let trust = prepare_tsa(root);
        let password = "ephemeral-test-fixture";
        let mut pfx = Pkcs12::builder();
        pfx.name("test").pkey(&key).cert(&cert);
        let bundle = pfx.build2(password).unwrap();
        fs::write(root.join("signer.p12"), bundle.to_der().unwrap()).unwrap();
        let password_file = root.join("pass");
        fs::write(&password_file, password).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&password_file, fs::Permissions::from_mode(0o600)).unwrap();
        }

        let credential = Credential::Pkcs12 {
            bundle: "signer.p12".into(),
            password_file: "pass".into(),
        };
        let (key, _chain) = super::key(&root.join("config.json"), &credential, &cert)
            .expect("read and match PKCS#12");
        let signer = Keys {
            key,
            certificate: cert.to_der().unwrap(),
            chain: Vec::new(),
            algorithm: Algorithm::RsaPkcs1Sha256,
        };
        let pdf = fixture_pdf();

        assert!(matches!(
            seal_with_timestamp(pdf.clone(), &signer, &trust, &UnavailableTsa, String::new()),
            Err(WorkerError::Signature)
        ));
        let sealed = seal_with_timestamp(
            pdf,
            &signer,
            &trust,
            &OfflineTsa {
                folder: root.to_path_buf(),
            },
            "proof".into(),
        )
        .expect("verify timestamp and seal");
        assert_eq!(sealed.certificate_sha256, "proof");
        let pdf = root.join("sealed.pdf");
        fs::write(&pdf, sealed.bytes).unwrap();
        let output = Command::new("pdfsig")
            .arg("-nocert")
            .arg(&pdf)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("Signature is Valid."));
    }

    fn prepare_tsa(root: &Path) -> Trust {
        let (tsa_key, tsa_cert) = fixture_cert("Test Time Stamp Authority", true);
        fs::write(
            root.join("tsa-key.pem"),
            tsa_key.private_key_to_pem_pkcs8().unwrap(),
        )
        .unwrap();
        fs::write(root.join("tsa-cert.pem"), tsa_cert.to_pem().unwrap()).unwrap();
        fs::write(root.join("tsa-serial"), b"01\n").unwrap();
        fs::write(root.join("tsa.conf"),b"[tsa]\ndefault_tsa = local\n[local]\nserial = tsa-serial\nsigner_cert = tsa-cert.pem\nsigner_key = tsa-key.pem\nsigner_digest = sha256\ndefault_policy = 1.2.3.4.1\ndigests = sha256\ntsa_name = yes\ness_cert_id_chain = no\ness_cert_id_alg = sha256\n").unwrap();
        Trust::new(&[tsa_cert.to_der().unwrap()], &[]).unwrap()
    }

    #[test]
    #[ignore = "requires a separately provisioned disposable SoftHSM configuration"]
    fn pkcs11_token_keeps_the_key_nonextractable_and_seals_a_pdf() {
        let module = PathBuf::from(
            std::env::var_os("ERP_SIGN_SOFT_HSM_MODULE").expect("disposable SoftHSM module"),
        );
        let config = PathBuf::from(
            std::env::var_os("SOFTHSM2_CONF").expect("disposable SoftHSM configuration"),
        );
        let test_root = PathBuf::from(
            std::env::var_os("ERP_SIGN_SOFT_HSM_TEST_ROOT").expect("disposable fixture root"),
        )
        .canonicalize()
        .unwrap();
        assert!(config.canonicalize().unwrap().starts_with(&test_root));
        assert!(module.canonicalize().unwrap().starts_with(&test_root));
        let config_text = fs::read_to_string(&config).unwrap();
        let directory = config_text
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once('=')?;
                (name.trim() == "directories.tokendir").then(|| PathBuf::from(value.trim()))
            })
            .expect("test token directory");
        assert!(directory.canonicalize().unwrap().starts_with(&test_root));
        assert_eq!(
            fs::read_dir(&directory).unwrap().count(),
            0,
            "test token directory must be empty"
        );

        let temp = tempfile::tempdir().unwrap();
        let key_id = [46, 81];
        let user_pin = "31415926";
        let token = token_module(module.clone()).unwrap();
        let slots = token.get_all_slots().unwrap();
        let [slot] = slots.as_slice() else {
            panic!("expected one fresh SoftHSM slot");
        };
        token
            .init_token(*slot, &AuthPin::new("59314126".into()), "ERP Sign Fixture")
            .unwrap();
        let slots = token.get_slots_with_initialized_token().unwrap();
        let [slot] = slots.as_slice() else {
            panic!("expected one initialized SoftHSM token");
        };
        let serial = token
            .get_token_info(*slot)
            .unwrap()
            .serial_number()
            .to_owned();
        let slot_pin = AuthPin::new(user_pin.into());
        {
            let admin = token.open_rw_session(*slot).unwrap();
            admin
                .login(UserType::So, Some(&AuthPin::new("59314126".into())))
                .unwrap();
            admin.init_pin(&slot_pin).unwrap();
        }
        let session = token.open_rw_session(*slot).unwrap();
        session.login(UserType::User, Some(&slot_pin)).unwrap();
        let (public_key, private_key) = session
            .generate_key_pair(
                &Mechanism::RsaPkcsKeyPairGen,
                &[
                    Attribute::Token(true),
                    Attribute::Verify(true),
                    Attribute::ModulusBits(2048.into()),
                    Attribute::PublicExponent(vec![1, 0, 1]),
                    Attribute::Id(key_id.to_vec()),
                ],
                &[
                    Attribute::Token(true),
                    Attribute::Private(true),
                    Attribute::Sign(true),
                    Attribute::Id(key_id.to_vec()),
                    Attribute::Extractable(false),
                    Attribute::Sensitive(true),
                ],
            )
            .unwrap();
        let attributes = session
            .get_attributes(
                public_key,
                &[
                    cryptoki::object::AttributeType::Modulus,
                    cryptoki::object::AttributeType::PublicExponent,
                ],
            )
            .unwrap();
        let [Attribute::Modulus(n), Attribute::PublicExponent(e)] = attributes.as_slice() else {
            panic!("token omitted RSA public attributes")
        };
        let rsa = Rsa::from_public_components(
            openssl::bn::BigNum::from_slice(n).unwrap(),
            openssl::bn::BigNum::from_slice(e).unwrap(),
        )
        .unwrap();
        let public_key = PKey::from_rsa(rsa).unwrap();
        let private = session
            .get_attributes(private_key, &[cryptoki::object::AttributeType::Extractable])
            .unwrap();
        assert!(matches!(
            private.as_slice(),
            [Attribute::Extractable(false)]
        ));
        drop(session);

        let pin = temp.path().join("pin");
        fs::write(&pin, user_pin).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&pin, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let source = Credential::Pkcs11 {
            module,
            token_serial: serial,
            key_id: hex::encode(key_id),
            pin_file: pin,
        };
        let (ca_key, _ca_cert) = fixture_cert("Test HSM Issuer", false);
        let cert = certificate_for("Test HSM Signer", &public_key, &ca_key, false);
        let (key, _chain) = key(&temp.path().join("profile.json"), &source, &cert)
            .expect("load the nonextractable key");
        let signer = Keys {
            key,
            certificate: cert.to_der().unwrap(),
            chain: Vec::new(),
            algorithm: Algorithm::RsaPkcs1Sha256,
        };
        key_proof(&signer, &cert).expect("verify private-key match against the leaf certificate");
        let trust = prepare_tsa(temp.path());
        let sealed = seal_with_timestamp(
            fixture_pdf(),
            &signer,
            &trust,
            &OfflineTsa {
                folder: temp.path().to_path_buf(),
            },
            "hardware".into(),
        )
        .expect("seal with the HSM key");
        assert_eq!(sealed.certificate_sha256, "hardware");
    }

    fn fixture_pdf() -> Vec<u8> {
        use lopdf::{Document, Object, dictionary};
        let mut doc = Document::with_version("1.7");
        let tree = doc.new_object_id();
        let page = doc.add_object(dictionary! {
            "Type"=>"Page",
            "Parent"=>tree,
            // Common in office files; the seal adds its own annotation to this list.
            "Annots"=>vec![Object::Dictionary(dictionary! {"Type"=>"Annot","Subtype"=>"Link"})],
            "MediaBox"=>vec![Object::Integer(0),Object::Integer(0),Object::Integer(200),Object::Integer(300)]
        });
        doc.objects.insert(
            tree,
            Object::Dictionary(dictionary! {
                "Type"=>"Pages",
                "Kids"=>vec![Object::Reference(page)],
                "Count"=>1
            }),
        );
        let catalog = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
        doc.trailer.set("Root", catalog);
        let mut output = Vec::new();
        doc.save_to(&mut output).unwrap();
        output
    }
}
