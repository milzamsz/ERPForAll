// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{
    Config, MAX_MARKS, MAX_OUTPUT_BYTES, MAX_PDF_BYTES, Mark, Placement, Result, SealedPdf,
    WorkerError, seal, stamp,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const VERSION: u8 = 2;
const META_LIMIT: usize = 4 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(45);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u8,
    command: Command,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Validate {
        fields: Vec<Placement>,
        marks: Vec<Mark>,
    },
    Seal {
        company: i64,
        profile: String,
        marks: Vec<Mark>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Reply {
    Validated,
    Sealed { certificate_sha256: String },
    Refused { code: Refusal },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Refusal {
    Pdf,
    Encrypted,
    Form,
    Active,
    Annotation,
    Layers,
    Archive,
    Fit { page: u32 },
    Mark,
    Credential,
    Signature,
    Worker,
}

impl Refusal {
    fn from_error(error: WorkerError) -> Self {
        match error {
            WorkerError::Pdf => Self::Pdf,
            WorkerError::Encrypted => Self::Encrypted,
            WorkerError::Form => Self::Form,
            WorkerError::Active => Self::Active,
            WorkerError::Annotation => Self::Annotation,
            WorkerError::Layers => Self::Layers,
            WorkerError::Archive => Self::Archive,
            WorkerError::Fit { page } => Self::Fit { page },
            WorkerError::Mark => Self::Mark,
            WorkerError::Credential => Self::Credential,
            WorkerError::Signature => Self::Signature,
            _ => Self::Worker,
        }
    }

    fn error(self) -> WorkerError {
        match self {
            Self::Pdf => WorkerError::Pdf,
            Self::Encrypted => WorkerError::Encrypted,
            Self::Form => WorkerError::Form,
            Self::Active => WorkerError::Active,
            Self::Annotation => WorkerError::Annotation,
            Self::Layers => WorkerError::Layers,
            Self::Archive => WorkerError::Archive,
            Self::Fit { page } => WorkerError::Fit { page },
            Self::Mark => WorkerError::Mark,
            Self::Credential => WorkerError::Credential,
            Self::Signature => WorkerError::Signature,
            Self::Worker => WorkerError::Protocol,
        }
    }
}

/// Starts a bounded child for each PDF. The parent reads only profile metadata
/// and public certificates. Private key sources remain inside the child.
#[derive(Clone)]
pub struct Client {
    executable: PathBuf,
    config_path: PathBuf,
    profiles: Arc<BTreeMap<i64, String>>,
    concurrency: Arc<tokio::sync::Semaphore>,
}

impl Client {
    pub fn new(executable: PathBuf, config_path: PathBuf) -> Result<Self> {
        let config_path = config_path.canonicalize()?;
        let config = read_config(&config_path)?;
        let mut profiles = BTreeMap::new();
        for profile in config.profiles.iter().filter(|p| p.active) {
            let identity = seal::profile_identity(profile, &config_path)?;
            if profiles.insert(profile.company, identity).is_some() {
                return Err(WorkerError::Config(
                    "choose one active certificate profile per company",
                ));
            }
        }
        if profiles.is_empty() {
            return Err(WorkerError::Config(
                "choose at least one active certificate profile",
            ));
        }
        Ok(Self {
            executable,
            config_path,
            profiles: Arc::new(profiles),
            concurrency: Arc::new(tokio::sync::Semaphore::new(2)),
        })
    }

    pub fn profile(&self, company: i64) -> Result<String> {
        self.profiles
            .get(&company)
            .cloned()
            .ok_or(WorkerError::Config(
                "no active certificate profile for this company",
            ))
    }

    /// Stamp `marks` and the widest content of `fields` without sealing, so that a request is
    /// refused before anybody signs what [`Client::seal`] would refuse.
    pub async fn validate(
        &self,
        pdf: Vec<u8>,
        fields: Vec<Placement>,
        marks: Vec<Mark>,
    ) -> Result<()> {
        let (reply, bytes) = self.call(pdf, Command::Validate { fields, marks }).await?;
        match reply {
            Reply::Validated if bytes.is_empty() => Ok(()),
            Reply::Refused { code } if bytes.is_empty() => Err(code.error()),
            _ => Err(WorkerError::Protocol),
        }
    }

    pub async fn seal(
        &self,
        company: i64,
        profile: &str,
        pdf: Vec<u8>,
        marks: Vec<Mark>,
    ) -> Result<SealedPdf> {
        let (reply, pdf) = self
            .call(
                pdf,
                Command::Seal {
                    company,
                    profile: profile.to_owned(),
                    marks,
                },
            )
            .await?;
        match reply {
            Reply::Sealed { certificate_sha256 } if pdf.starts_with(b"%PDF-") => Ok(SealedPdf {
                bytes: pdf,
                certificate_sha256,
            }),
            Reply::Refused { code } if pdf.is_empty() => Err(code.error()),
            _ => Err(WorkerError::Protocol),
        }
    }

    async fn call(&self, pdf: Vec<u8>, command: Command) -> Result<(Reply, Vec<u8>)> {
        if pdf.len() > MAX_PDF_BYTES || !pdf.starts_with(b"%PDF-") {
            return Err(WorkerError::Pdf);
        }
        let request = serde_json::to_vec(&Request {
            version: VERSION,
            command,
        })
        .map_err(|_| WorkerError::Protocol)?;
        if request.len() > META_LIMIT {
            return Err(WorkerError::Mark);
        }
        tokio::time::timeout(DEADLINE, self.run(request, pdf))
            .await
            .map_err(|_| WorkerError::Timeout)?
    }

    async fn run(&self, request: Vec<u8>, pdf: Vec<u8>) -> Result<(Reply, Vec<u8>)> {
        let _permit = self
            .concurrency
            .acquire()
            .await
            .map_err(|_| WorkerError::Protocol)?;
        let mut child = tokio::process::Command::new(&self.executable)
            .arg("sign-worker")
            .arg("--config")
            .arg(&self.config_path)
            .env_clear()
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut input = child.stdin.take().ok_or(WorkerError::Protocol)?;
        let mut output = child.stdout.take().ok_or(WorkerError::Protocol)?;
        send_async(&mut input, &request).await?;
        send_async(&mut input, &pdf).await?;
        input.shutdown().await?;
        drop(input);
        let metadata = recv_async(&mut output, 4096).await?;
        let reply: Reply = decode(&metadata)?;
        let pdf = recv_async(&mut output, MAX_OUTPUT_BYTES).await?;
        let mut trailing = [0];
        if output.read(&mut trailing).await? != 0 || !child.wait().await?.success() {
            return Err(WorkerError::Protocol);
        }
        Ok((reply, pdf))
    }
}

pub fn run_stdio(config_path: &Path) -> Result<()> {
    limit_memory()?;
    let input = std::io::stdin().lock();
    let output = std::io::stdout().lock();
    run(config_path, input, output)
}

fn run(config_path: &Path, mut input: impl Read, mut output: impl Write) -> Result<()> {
    let request: Request = decode(&recv(&mut input, META_LIMIT)?)?;
    if request.version != VERSION {
        return Err(WorkerError::Protocol);
    }
    let pdf = recv(&mut input, MAX_PDF_BYTES)?;
    let mut trailing = [0];
    if input.read(&mut trailing)? != 0 {
        return Err(WorkerError::Protocol);
    }
    let result = perform(config_path, pdf, request.command);
    let (reply, bytes) = match result {
        Ok(Some(pdf)) => (
            Reply::Sealed {
                certificate_sha256: pdf.certificate_sha256,
            },
            pdf.bytes,
        ),
        Ok(None) => (Reply::Validated, Vec::new()),
        Err(error) => (
            Reply::Refused {
                code: Refusal::from_error(error),
            },
            Vec::new(),
        ),
    };
    send(
        &mut output,
        &serde_json::to_vec(&reply).map_err(|_| WorkerError::Protocol)?,
    )?;
    send(&mut output, &bytes)?;
    output.flush()?;
    Ok(())
}

fn perform(config_path: &Path, pdf: Vec<u8>, command: Command) -> Result<Option<SealedPdf>> {
    match command {
        Command::Validate { fields, marks }
            if fields.len() <= MAX_MARKS && marks.len() <= MAX_MARKS =>
        {
            stamp::validate(pdf, fields, marks)?;
            Ok(None)
        }
        Command::Seal {
            company,
            profile,
            marks,
        } if company > 0 && profile.len() <= 128 && marks.len() <= MAX_MARKS => {
            let config = read_config(config_path)?;
            let label = profile.split_once(':').ok_or(WorkerError::Credential)?.0;
            let resolved = config
                .profiles
                .iter()
                .find(|p| p.company == company && p.id == label)
                .ok_or(WorkerError::Credential)?;
            if seal::profile_identity(resolved, config_path)? != profile {
                return Err(WorkerError::Credential);
            }
            let stamped = stamp::apply(pdf, marks)?;
            seal::seal(config_path, resolved, stamped).map(Some)
        }
        _ => Err(WorkerError::Protocol),
    }
}

fn read_config(path: &Path) -> Result<Config> {
    let bytes = file(path, 256 * 1024)?;
    let config: Config = decode(&bytes).map_err(|_| WorkerError::Config("cannot read profiles"))?;
    let mut keys = BTreeSet::new();
    if config.profiles.len() > 128
        || config.profiles.iter().any(|profile| {
            profile.company <= 0
                || profile.id.is_empty()
                || profile.id.len() > 48
                || !profile
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                || !keys.insert((profile.company, profile.id.as_str()))
        })
    {
        return Err(WorkerError::Config(
            "choose unique profile identifiers for each company",
        ));
    }
    Ok(config)
}

pub(crate) fn file(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(WorkerError::Config(
            "a configuration file exceeds its size limit",
        ));
    }
    Ok(bytes)
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|_| WorkerError::Protocol)
}

fn send(out: &mut impl Write, bytes: &[u8]) -> Result<()> {
    let size = u32::try_from(bytes.len()).map_err(|_| WorkerError::Protocol)?;
    out.write_all(&size.to_be_bytes())?;
    out.write_all(bytes)?;
    Ok(())
}

fn recv(input: &mut impl Read, limit: usize) -> Result<Vec<u8>> {
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    let size = u32::from_be_bytes(header) as usize;
    if size > limit {
        return Err(WorkerError::Protocol);
    }
    let mut bytes = vec![0; size];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

async fn send_async(out: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> Result<()> {
    let size = u32::try_from(bytes.len()).map_err(|_| WorkerError::Protocol)?;
    out.write_u32(size).await?;
    out.write_all(bytes).await?;
    Ok(())
}

async fn recv_async(input: &mut (impl AsyncRead + Unpin), limit: usize) -> Result<Vec<u8>> {
    let size = input.read_u32().await? as usize;
    if size > limit {
        return Err(WorkerError::Protocol);
    }
    let mut bytes = vec![0; size];
    input.read_exact(&mut bytes).await?;
    Ok(bytes)
}

fn limit_memory() -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{Resource, Rlimit, setrlimit};
        let stat = std::fs::read_to_string("/proc/self/statm")?;
        let pages: u64 = stat
            .split_ascii_whitespace()
            .next()
            .and_then(|text| text.parse().ok())
            .ok_or(WorkerError::Protocol)?;
        let used = pages
            .checked_mul(rustix::param::page_size() as u64)
            .ok_or(WorkerError::Protocol)?;
        let limit = used
            .checked_add(768 * 1024 * 1024)
            .ok_or(WorkerError::Protocol)?;
        let existing = rustix::process::getrlimit(Resource::As);
        let limit = existing.current.map_or(limit, |current| current.min(limit));
        setrlimit(
            Resource::As,
            Rlimit {
                current: Some(limit),
                maximum: Some(limit),
            },
        )
        .map_err(|_| WorkerError::Protocol)?;
    }
    Ok(())
}
