//! 下载和解包 GitHub Release 资产。先校验压缩包，再打开归档。

use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use bytes::Bytes;
use http::Uri;
use http_body_util::Full;
use sha2::{Digest, Sha256};
use tempfile::{NamedTempFile, TempDir};

use crate::https::{self, Target};

use super::{provenance, Version};

const BASE: &str = "https://github.com/anycon-ai/anycon/releases/download";
const HOSTS: &[&str] = &["github.com", "release-assets.githubusercontent.com"];
const BUNDLE: &str = "provenance.sigstore.json";
pub(super) const DOWNLOAD_DIR_PREFIX: &str = ".anycon-update-download-";
const MAX_REDIRECTS: usize = 4;
const MAX_ARCHIVE: usize = 128 * 1024 * 1024;
const MAX_BUNDLE: usize = 512 * 1024;
const MAX_UNPACKED: u64 = 256 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(180);
pub(super) const LICENSES: &[&str] = &["LICENSE", "THIRD-PARTY-LICENSES.txt"];

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    #[error("cannot download the release assets: {0}")]
    Download(https::Error),
    #[error("cannot write release files: {0}")]
    Io(#[from] std::io::Error),
    #[error("the release provenance did not verify")]
    Provenance,
    #[error("unexpected release archive contents")]
    Archive,
    #[error("candidate executable did not report the expected version")]
    VersionProbe,
}

// 测试只在代码里注入同一个回环服务的 origin。
enum Origin {
    GitHub,
    #[cfg(test)]
    Loopback(String),
}

fn release_target(url: &Uri, origin: &Origin) -> Result<Target, https::Error> {
    let authority = url.authority().ok_or(https::Error::BadUrl)?;
    let scheme = url.scheme_str().ok_or(https::Error::BadUrl)?;
    let host = authority.host().trim_start_matches('[').trim_end_matches(']');
    if authority.as_str().contains('@') {
        return Err(https::Error::BadUrl);
    }
    let port = authority.port_u16().unwrap_or(if scheme == "https" { 443 } else { 80 });
    match origin {
        Origin::GitHub if scheme == "https" && port == 443 && HOSTS.contains(&host) => {}
        #[cfg(test)]
        Origin::Loopback(expected)
            if scheme == "http" && authority.as_str() == expected.as_str() && https::is_loopback(host) => {}
        _ => return Err(https::Error::BadUrl),
    }
    Ok(Target {
        tls: scheme == "https",
        host: host.into(),
        port,
        authority: authority.to_string(),
        path: url.path_and_query().map_or("/", http::uri::PathAndQuery::as_str).into(),
    })
}

async fn download(
    url: &str,
    origin: &Origin,
    output: &mut File,
    max: usize,
    timeout: Duration,
) -> Result<[u8; 32], Error> {
    let operation = async {
        let mut url: Uri = url.parse().map_err(|_| https::Error::BadUrl)?;
        let mut size = 0usize;
        let mut digest = Sha256::new();
        let mut write_error = None;
        let mut on_chunk = |chunk: &[u8]| {
            size = size.checked_add(chunk.len()).filter(|s| *s <= max).ok_or(https::Error::TooLarge)?;
            output.write_all(chunk).map_err(|e| {
                write_error = Some(e);
                https::Error::Body
            })?;
            digest.update(chunk);
            Ok(())
        };
        for count in 0..=MAX_REDIRECTS {
            let target = release_target(&url, origin)?;
            let req = http::Request::get(target.path.as_str())
                .header(http::header::HOST, &target.authority)
                .body(Full::new(Bytes::new()))
                .map_err(|_| https::Error::BadUrl)?;
            let response = https::request_download(&target, req, timeout, &mut on_chunk).await;
            match response {
                Ok(None) => return Ok(digest.finalize().into()),
                Ok(Some(location)) if count < MAX_REDIRECTS => {
                    let location = location.to_str().map_err(|_| https::Error::BadUrl)?;
                    url = if location.starts_with('/') && !location.starts_with("//") {
                        Uri::builder()
                            .scheme(url.scheme().cloned().ok_or(https::Error::BadUrl)?)
                            .authority(url.authority().cloned().ok_or(https::Error::BadUrl)?)
                            .path_and_query(location)
                            .build()
                            .map_err(|_| https::Error::BadUrl)?
                    } else {
                        location.parse().map_err(|_| https::Error::BadUrl)?
                    };
                }
                Ok(Some(_)) => return Err(Error::Download(https::Error::BadUrl)),
                Err(e) => return Err(write_error.map_or(Error::Download(e), Error::Io)),
            }
        }
        unreachable!("redirect loop always returns")
    };
    tokio::time::timeout(timeout, operation).await.map_err(|_| Error::Download(https::Error::Timeout))?
}

impl From<https::Error> for Error {
    fn from(error: https::Error) -> Self {
        Self::Download(error)
    }
}

pub(super) struct Download {
    directory: TempDir,
    archive: NamedTempFile,
    bundle: NamedTempFile,
    sha256: [u8; 32],
}

pub(super) struct Prepared {
    pub directory: TempDir,
    pub binary: PathBuf,
}

fn release_dir() -> String {
    let arch = std::env::consts::ARCH;
    let os = if cfg!(target_os = "macos") { "apple-darwin" } else { "unknown-linux-gnu" };
    format!("anycon-{arch}-{os}")
}

pub(super) async fn fetch(home: &Path, version: &Version) -> Result<Download, Error> {
    let directory = tempfile::Builder::new()
        .prefix(DOWNLOAD_DIR_PREFIX)
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(home)?;
    let name = release_dir();
    let base = format!("{BASE}/v{version}");
    let mut archive = NamedTempFile::new_in(&directory)?;
    let mut bundle = NamedTempFile::new_in(&directory)?;
    let work = async {
        let sha256 =
            download(&format!("{base}/{name}.tar.gz"), &Origin::GitHub, archive.as_file_mut(), MAX_ARCHIVE, TIMEOUT)
                .await?;
        download(&format!("{base}/{BUNDLE}"), &Origin::GitHub, bundle.as_file_mut(), MAX_BUNDLE, TIMEOUT).await?;
        Ok::<_, Error>(sha256)
    };
    let sha256 = tokio::time::timeout(TIMEOUT, work).await.map_err(|_| Error::Download(https::Error::Timeout))??;
    Ok(Download { directory, archive, bundle, sha256 })
}

pub(super) fn private_dir(parent: &Path) -> std::io::Result<TempDir> {
    tempfile::Builder::new().permissions(std::fs::Permissions::from_mode(0o700)).tempdir_in(parent)
}

impl Download {
    pub fn verify(self, version: &Version) -> Result<Prepared, Error> {
        let name = release_dir();
        let bundle = std::fs::read(self.bundle.path())?;
        provenance::verify(&bundle, version, &format!("{name}.tar.gz"), self.sha256).map_err(|_| Error::Provenance)?;
        let binary = unpack(self.archive.reopen()?, &self.directory, &name)?;
        Ok(Prepared { directory: self.directory, binary })
    }
}

fn unpack(input: impl Read, directory: &TempDir, package: &str) -> Result<PathBuf, Error> {
    let reader = flate2::read::GzDecoder::new(input);
    let mut archive = tar::Archive::new(reader.take(MAX_UNPACKED + 1));
    let mut has_binary = false;
    let mut total = 0u64;
    for entry in archive.entries().map_err(|_| Error::Archive)?.raw(true) {
        let mut entry = entry.map_err(|_| Error::Archive)?;
        let name = entry.path_bytes();
        if entry.header().entry_type().is_dir()
            && (name.as_ref() == package.as_bytes() || name.strip_suffix(b"/") == Some(package.as_bytes()))
        {
            if entry.size() == 0 {
                continue;
            }
            return Err(Error::Archive);
        }
        if !entry.header().entry_type().is_file() {
            return Err(Error::Archive);
        }
        let (parent, name) = std::str::from_utf8(&name).ok().and_then(|p| p.split_once('/')).ok_or(Error::Archive)?;
        if parent != package {
            return Err(Error::Archive);
        }
        total = total.checked_add(entry.size()).filter(|n| *n <= MAX_UNPACKED).ok_or(Error::Archive)?;
        let executable = name == "anycon";
        if executable || LICENSES.contains(&name) {
            let mut output = File::options()
                .mode(if executable { 0o700 } else { 0o600 })
                .write(true)
                .create_new(true)
                .open(directory.path().join(name))?;
            if std::io::copy(&mut entry, &mut output)? != entry.size() {
                return Err(Error::Archive);
            }
            has_binary |= executable;
        } else if !matches!(name, "README.md" | "CHANGELOG.md") {
            return Err(Error::Archive);
        }
    }
    if !has_binary {
        return Err(Error::Archive);
    }
    Ok(directory.path().join("anycon"))
}

pub(super) async fn probe(binary: &Path, version: &str) -> Result<(), Error> {
    let output = tokio::process::Command::new(binary)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut child = output;
    let mut stdout = child.stdout.take().ok_or(Error::VersionProbe)?;
    let output = tokio::time::timeout(Duration::from_secs(10), async {
        use tokio::io::AsyncReadExt;
        let mut bytes = Vec::new();
        (&mut stdout).take(256).read_to_end(&mut bytes).await?;
        let status = child.wait().await?;
        Ok::<_, std::io::Error>((status, bytes))
    })
    .await
    .map_err(|_| Error::VersionProbe)??;
    let expected = format!("anycon {version}");
    if !output.0.success()
        || output.1.len() == 256
        || std::str::from_utf8(&output.1).map(str::trim).ok() != Some(expected.as_str())
    {
        return Err(Error::VersionProbe);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    async fn server(replies: Vec<Option<&'static str>>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let authority = listener.local_addr().unwrap().to_string();
        let task = tokio::spawn(async move {
            for reply in replies {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = [0; 512];
                let n = stream.read(&mut request).await.unwrap();
                assert!(n > 0);
                match reply {
                    Some(reply) => stream.write_all(reply.as_bytes()).await.unwrap(),
                    None => tokio::time::sleep(Duration::from_secs(2)).await,
                }
            }
        });
        (authority, task)
    }

    #[tokio::test]
    async fn download_follows_same_origin_but_rejects_other_hosts() {
        let (authority, task) = server(vec![
            Some("HTTP/1.1 302 Found\r\nLocation: /asset?key=test\r\nContent-Length: 0\r\n\r\n"),
            Some("HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc"),
        ])
        .await;
        let mut out = tempfile::tempfile().unwrap();
        let hash = download(
            &format!("http://{authority}/release"),
            &Origin::Loopback(authority),
            &mut out,
            3,
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert_eq!(hash, <[u8; 32]>::from(Sha256::digest(b"abc")));
        task.await.unwrap();

        let (authority, task) =
            server(vec![Some("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/asset\r\nContent-Length: 0\r\n\r\n")])
                .await;
        assert!(matches!(
            download(
                &format!("http://{authority}/"),
                &Origin::Loopback(authority),
                &mut out,
                3,
                Duration::from_secs(2)
            )
            .await,
            Err(Error::Download(https::Error::BadUrl))
        ));
        task.await.unwrap();
    }

    #[tokio::test]
    async fn download_enforces_redirect_size_and_time_limits() {
        let mut out = tempfile::tempfile().unwrap();
        let (authority, task) = server(vec![
            Some("HTTP/1.1 302 Found\r\nLocation: /again\r\nContent-Length: 0\r\n\r\n");
            MAX_REDIRECTS + 1
        ])
        .await;
        assert!(matches!(
            download(
                &format!("http://{authority}/"),
                &Origin::Loopback(authority),
                &mut out,
                3,
                Duration::from_secs(2)
            )
            .await,
            Err(Error::Download(https::Error::BadUrl))
        ));
        task.await.unwrap();
        let (authority, task) = server(vec![Some("HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nmore")]).await;
        assert!(matches!(
            download(
                &format!("http://{authority}/"),
                &Origin::Loopback(authority),
                &mut out,
                3,
                Duration::from_secs(2)
            )
            .await,
            Err(Error::Download(https::Error::TooLarge))
        ));
        task.await.unwrap();
        let (authority, task) = server(vec![None]).await;
        assert!(matches!(
            download(
                &format!("http://{authority}/"),
                &Origin::Loopback(authority),
                &mut out,
                3,
                Duration::from_millis(100)
            )
            .await,
            Err(Error::Download(https::Error::Timeout))
        ));
        task.abort();
    }

    #[test]
    fn github_allowlist_is_exact() {
        for url in [
            "https://github.com/anycon-ai/anycon/releases/download/v1.2.3/x",
            "https://release-assets.githubusercontent.com/x?key=test",
        ] {
            assert!(release_target(&url.parse().unwrap(), &Origin::GitHub).is_ok());
        }
        for url in [
            "http://github.com/asset",
            "https://github.com.invalid/asset",
            "https://release-assets.githubusercontent.com:8443/asset",
            "https://github.com@127.0.0.1/asset",
        ] {
            assert!(release_target(&url.parse().unwrap(), &Origin::GitHub).is_err());
        }
    }

    #[test]
    fn unpack_only_accepts_the_expected_regular_files() {
        fn archive(name: &str, kind: tar::EntryType) -> Vec<u8> {
            let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            let mut archive = tar::Builder::new(gzip);
            let mut header = tar::Header::new_ustar();
            let raw_name = &mut header.as_mut_bytes()[..name.len()];
            raw_name.copy_from_slice(name.as_bytes());
            header.set_entry_type(kind);
            header.set_size(0);
            header.set_cksum();
            archive.append(&header, &b""[..]).unwrap();
            archive.into_inner().unwrap().finish().unwrap()
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(unpack(&archive("anycon-test/anycon", tar::EntryType::Regular)[..], &dir, "anycon-test").is_ok());
        for (path, kind) in [
            ("anycon-test/../anycon", tar::EntryType::Regular),
            ("/anycon-test/anycon", tar::EntryType::Regular),
            ("anycon-test/anycon", tar::EntryType::Symlink),
            ("anycon-test/anycon", tar::EntryType::Link),
            ("anycon-test/anycon", tar::EntryType::Char),
        ] {
            assert!(matches!(unpack(&archive(path, kind)[..], &dir, "anycon-test"), Err(Error::Archive)));
        }
    }

    #[tokio::test]
    async fn only_a_candidate_reporting_the_expected_version_can_install() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("anycon");
        std::fs::write(&path, "#!/bin/sh\nprintf 'anycon 9.0.0\\n'\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(probe(&path, "9.0.0").await.is_ok());
        assert!(matches!(probe(&path, "8.0.0").await, Err(Error::VersionProbe)));
    }
}
