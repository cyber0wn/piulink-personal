use super::system::{self, Installation};
use flate2::read::GzDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    ops::Range,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use ureq::{http::Uri, Agent, Body};

const OFFICIAL: &str = "https://piulink.atipiu.org:8443/updates/";
const RAW: &str = "https://raw.githubusercontent.com/ATIpiu/PiuLink-Community/main/updates/";
const RELEASE: &str = "https://github.com/ATIpiu/PiuLink-Community/releases/download/";
const CDN: &str = "https://gh-proxy.org/";
const MAX_SIZE: u64 = 1 << 30;
const MIN_BLOCK: usize = 16 << 10;
const MAX_BLOCK: usize = 256 << 10;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Release {
    pub version: String,
    tag: String,
    name: String,
    pub bytes: u64,
    sha256: String,
    map_sha256: String,
    #[serde(default)]
    cdn_url: String,
}

#[derive(Clone)]
pub(super) struct Prepared {
    pub path: PathBuf,
    release: Release,
    pub downloaded: u64,
    pub reused: u64,
}

impl Prepared {
    pub fn verified_handle(&self, cancelled: &AtomicBool) -> Result<File, String> {
        let mut file = OpenOptions::new().read(true)
            .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
            .open(&self.path).map_err(io_error)?;
        if verify_contents(&mut file, &self.release, cancelled)? {
            Ok(file)
        } else {
            Err("安装包已变化，请重新下载安装包。".into())
        }
    }
}

pub(super) fn check(
    installation: &Installation,
    cancelled: &AtomicBool,
) -> Result<Option<Release>, String> {
    let installed = version(&installation.version).ok_or("整合版版本记录无效，请检查安装。")?;
    fallback(OFFICIAL, RAW, |origin| {
        let data = metadata(&format!("{origin}channels.json"), 256 << 10, cancelled)?;
        parse_catalog(&data, installed)
    })
}

pub(super) fn prepare(
    installation: &Installation,
    confirmed: &Release,
    cancelled: &AtomicBool,
) -> Result<Prepared, String> {
    let release = check(installation, cancelled)?.ok_or("当前安装已是最新版本。")?;
    if release.version != confirmed.version || release.sha256 != confirmed.sha256 {
        return Err("可用更新已变化，请重新检查后再下载。".into());
    }
    let directory = system::local_app_data()?
        .join("PiuLink")
        .join("Updates")
        .join("win-suite");
    fs::create_dir_all(&directory).map_err(io_error)?;
    let target = directory.join(&release.name);
    if verify_file(&target, &release, cancelled)? {
        return Ok(Prepared {
            path: target,
            downloaded: 0,
            reused: release.bytes,
            release,
        });
    }
    let blocks = fallback(&format!("{CDN}{RAW}"), RAW, |origin| {
        let data = metadata(
            &format!("{origin}maps/{}.gz", release.map_sha256),
            2 << 20,
            cancelled,
        )?;
        parse_blocks(&data, &release)
    })?;
    let seed = seed_installer(&directory, installation, &release);
    let mut source = seed
        .as_deref()
        .map(File::open)
        .transpose()
        .map_err(io_error)?;
    let local = source
        .as_mut()
        .map(|file| scan(file, cancelled))
        .transpose()?
        .unwrap_or_default();
    fallback(&release.cdn_url(), &release.address(), |address| {
        assemble(
            &target,
            release.clone(),
            &blocks,
            &local,
            source.as_mut(),
            cancelled,
            |output, span| fetch_range(address, output, span, release.bytes, cancelled),
        )
    })
}

fn seed_installer(
    directory: &Path,
    installation: &Installation,
    release: &Release,
) -> Option<PathBuf> {
    if let Some(original) = &installation.original_installer {
        return Some(original.clone());
    }
    if let Some(downloads) = std::env::var_os("USERPROFILE") {
        let old_name = release
            .name
            .replace(&release.version, &installation.version);
        let prior = Path::new(&downloads).join("Downloads").join(old_name);
        if prior.is_file() {
            return Some(prior);
        }
    }
    fs::read_dir(directory)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|ty| ty.is_file()))
        .filter(|entry| {
            entry.file_name().to_str().is_some_and(|name| {
                name != release.name && safe_name(name) && name.ends_with(".exe")
            })
        })
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, path)| path)
}

impl Release {
    fn address(&self) -> String {
        format!("{RELEASE}{}/{}", self.tag, self.name)
    }

    fn cdn_url(&self) -> String {
        format!("{CDN}{}", self.address())
    }
}

fn version(label: &str) -> Option<[u32; 3]> {
    let mut parts = label.split('.');
    let mut value = [0; 3];
    for item in &mut value {
        let part = parts.next()?;
        *item = part.parse().ok()?;
        if part != item.to_string() {
            return None;
        }
    }
    parts.next().is_none().then_some(value)
}

fn safe_name(value: &str) -> bool {
    (1..=151).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        && !value.ends_with('.')
}

fn is_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn parse_catalog(data: &[u8], installed: [u32; 3]) -> Result<Option<Release>, String> {
    let mut catalog: HashMap<String, Release> =
        serde_json::from_slice(data).map_err(|_| "无法读取更新目录。")?;
    let release = catalog
        .remove("win-suite")
        .ok_or("更新目录缺少 Windows 整合版。")?;
    let next = version(&release.version).ok_or("更新目录中的版本无效。")?;
    if !safe_name(&release.tag)
        || !safe_name(&release.name)
        || !release.name.starts_with("PiuLink-Windows-")
        || !release.name.ends_with("-win-x64.exe")
        || !is_hash(&release.sha256)
        || !is_hash(&release.map_sha256)
        || !(1..=MAX_SIZE).contains(&release.bytes)
        || (!release.cdn_url.is_empty() && release.cdn_url != release.cdn_url())
    {
        return Err("更新目录中的整合安装包信息无效。".into());
    }
    Ok((next > installed).then_some(release))
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Hash)]
struct Block {
    #[serde(rename = "n")]
    size: usize,
    #[serde(rename = "h")]
    hash: String,
}

fn parse_blocks(data: &[u8], release: &Release) -> Result<Vec<Block>, String> {
    if format!("{:x}", Sha256::digest(data)) != release.map_sha256 {
        return Err("增量更新清单校验失败。".into());
    }
    let mut json = Vec::new();
    GzDecoder::new(data)
        .take((4 << 20) + 1)
        .read_to_end(&mut json)
        .map_err(io_error)?;
    if json.len() > 4 << 20 {
        return Err("增量更新清单超过限制。".into());
    }
    let blocks: Vec<Block> = serde_json::from_slice(&json).map_err(|_| "增量更新块格式无效。")?;
    if blocks
        .iter()
        .any(|block| !(1..=MAX_BLOCK).contains(&block.size) || !is_hash(&block.hash))
        || blocks.iter().map(|block| block.size as u64).sum::<u64>() != release.bytes
    {
        return Err("增量更新块尺寸无效。".into());
    }
    Ok(blocks)
}

fn scan(file: &mut File, cancelled: &AtomicBool) -> Result<HashMap<Block, u64>, String> {
    let meta = file.metadata().map_err(io_error)?;
    if !meta.is_file() || meta.len() > MAX_SIZE {
        return Err("用于增量更新的旧安装包无效。".into());
    }
    file.seek(SeekFrom::Start(0)).map_err(io_error)?;
    scan_blocks(file.take(MAX_SIZE), cancelled)
}

fn scan_blocks(reader: impl Read, cancelled: &AtomicBool) -> Result<HashMap<Block, u64>, String> {
    let mut gear = [0; 256];
    let mut x = 0x6a09e667f3bcc909u64;
    for item in &mut gear {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *item = x;
    }
    let mut result = HashMap::new();
    let mut reader = BufReader::with_capacity(128 << 10, reader);
    let mut block = Vec::with_capacity(MAX_BLOCK);
    let mut offset = 0;
    let mut roll = 0u64;
    let mut save = |block: &mut Vec<u8>| {
        if !block.is_empty() {
            result.insert(
                Block {
                    size: block.len(),
                    hash: format!("{:x}", Sha256::digest(&block)),
                },
                offset,
            );
            offset += block.len() as u64;
            block.clear();
        }
    };
    loop {
        ensure_active(cancelled)?;
        let buffer = reader.fill_buf().map_err(io_error)?;
        if buffer.is_empty() {
            break;
        }
        for &byte in buffer {
            block.push(byte);
            roll = (roll << 1).wrapping_add(gear[byte as usize]);
            if block.len() == MAX_BLOCK || (block.len() >= MIN_BLOCK && roll & 0xffff == 0) {
                save(&mut block);
                roll = 0;
            }
        }
        let length = buffer.len();
        reader.consume(length);
    }
    save(&mut block);
    Ok(result)
}

fn missing(blocks: &[Block], local: &HashMap<Block, u64>) -> Vec<Range<u64>> {
    let mut spans: Vec<Range<u64>> = Vec::new();
    let mut offset = 0;
    for block in blocks {
        let end = offset + block.size as u64;
        if !local.contains_key(block) {
            match spans.last_mut() {
                Some(last) if offset - last.end <= 64 << 10 => last.end = end,
                _ => spans.push(offset..end),
            }
        }
        offset = end;
    }
    // Bound request count by merging the smallest intervening local gaps.
    while spans.len() > 32 {
        let index = spans
            .windows(2)
            .enumerate()
            .min_by_key(|(_, pair)| pair[1].start - pair[0].end)
            .unwrap()
            .0;
        let right = spans.remove(index + 1);
        spans[index].end = right.end;
    }
    spans
}

struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn assemble(
    target: &Path,
    release: Release,
    blocks: &[Block],
    local: &HashMap<Block, u64>,
    mut source: Option<&mut File>,
    cancelled: &AtomicBool,
    mut fetch: impl FnMut(&mut File, Range<u64>) -> Result<(u64, bool), String>,
) -> Result<Prepared, String> {
    ensure_active(cancelled)?;
    let temporary = Temporary(target.with_file_name(format!(".part-{}", uuid::Uuid::new_v4())));
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary.0)
        .map_err(io_error)?;
    let mut offset = 0;
    for block in blocks {
        ensure_active(cancelled)?;
        if let (Some(&position), Some(base)) = (local.get(block), source.as_deref_mut()) {
            output.seek(SeekFrom::Start(offset)).map_err(io_error)?;
            base.seek(SeekFrom::Start(position)).map_err(io_error)?;
            let copied =
                io::copy(&mut base.take(block.size as u64), &mut output).map_err(io_error)?;
            if copied != block.size as u64 {
                return Err("旧安装包在更新期间发生改变。".into());
            }
        }
        offset += block.size as u64;
    }
    let mut downloaded = 0;
    for span in missing(blocks, local) {
        let (bytes, full) = fetch(&mut output, span)?;
        downloaded += bytes;
        if full {
            break;
        }
    }
    output.sync_all().map_err(io_error)?;
    drop(output);
    if !verify_file(&temporary.0, &release, cancelled)? {
        return Err("安装包 SHA-256 校验未通过。".into());
    }
    ensure_active(cancelled)?;
    if let Err(error) = fs::rename(&temporary.0, target) {
        if !verify_file(target, &release, cancelled)? {
            return Err(io_error(error));
        }
    }
    Ok(Prepared {
        path: target.to_owned(),
        downloaded,
        reused: release.bytes.saturating_sub(downloaded),
        release,
    })
}

fn verify_file(path: &Path, release: &Release, cancelled: &AtomicBool) -> Result<bool, String> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(io_error(error)),
    };
    verify_contents(&mut file, release, cancelled)
}

fn verify_contents(file: &mut File, release: &Release, cancelled: &AtomicBool) -> Result<bool, String> {
    let meta = file.metadata().map_err(io_error)?;
    if !meta.is_file() || meta.len() != release.bytes {
        return Ok(false);
    }
    let mut hash = Sha256::new();
    let mut remaining = release.bytes;
    let mut buffer = vec![0; 64 << 10];
    while remaining > 0 {
        ensure_active(cancelled)?;
        let expected = remaining.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..expected]).map_err(io_error)?;
        hash.update(&buffer[..expected]);
        remaining -= expected as u64;
    }
    Ok(format!("{:x}", hash.finalize()) == release.sha256)
}

fn fetch_range(
    address: &str,
    output: &mut File,
    mut span: Range<u64>,
    total: u64,
    cancelled: &AtomicBool,
) -> Result<(u64, bool), String> {
    let bounds = format!("bytes={}-{}", span.start, span.end - 1);
    let expected = format!("bytes {}-{}/{total}", span.start, span.end - 1);
    let mut response = request(address, Some(&bounds), Duration::from_secs(600), cancelled)?;
    let full = response.status().as_u16() == 200;
    if full {
        span = 0..total;
    } else if response.status().as_u16() != 206
        || response
            .headers()
            .get("content-range")
            .and_then(|value| value.to_str().ok())
            != Some(expected.as_str())
    {
        return Err("服务器返回了无效的安装包区间。".into());
    }
    if response
        .headers()
        .get("content-encoding")
        .is_some_and(|value| value.as_bytes() != b"identity")
    {
        return Err("安装包响应未按原始字节返回。".into());
    }
    output.seek(SeekFrom::Start(span.start)).map_err(io_error)?;
    let mut reader = response.body_mut().as_reader();
    let mut remaining = span.end - span.start;
    let mut buffer = vec![0; 128 << 10];
    while remaining > 0 {
        ensure_active(cancelled)?;
        let length = remaining.min(buffer.len() as u64) as usize;
        reader.read_exact(&mut buffer[..length]).map_err(io_error)?;
        output.write_all(&buffer[..length]).map_err(io_error)?;
        remaining -= length as u64;
    }
    if reader.read(&mut buffer[..1]).map_err(io_error)? != 0 {
        return Err("安装包响应超过确认的大小。".into());
    }
    Ok((span.end - span.start, full))
}

fn metadata(address: &str, limit: u64, cancelled: &AtomicBool) -> Result<Vec<u8>, String> {
    let mut response = request(address, None, Duration::from_secs(10), cancelled)?;
    if response.status().as_u16() != 200 {
        return Err("更新服务器未返回有效记录。".into());
    }
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() as u64 > limit {
        return Err("更新元数据超过限制。".into());
    }
    Ok(bytes)
}

#[derive(Clone, Copy)]
enum Origin {
    Official,
    Github,
    Cdn,
}

fn allowed(uri: &Uri, origin: Origin) -> bool {
    if uri.scheme_str() != Some("https") {
        return false;
    }
    let authority = uri
        .authority()
        .map(|authority| authority.as_str())
        .unwrap_or("");
    match origin {
        Origin::Official => authority == "piulink.atipiu.org:8443",
        Origin::Cdn => authority == "gh-proxy.org" || github(authority),
        Origin::Github => github(authority),
    }
}

fn github(authority: &str) -> bool {
    authority == "github.com" || authority.ends_with(".githubusercontent.com")
}

fn request(
    address: &str,
    range: Option<&str>,
    timeout: Duration,
    cancelled: &AtomicBool,
) -> Result<ureq::http::Response<Body>, String> {
    let origin = if address.starts_with(OFFICIAL) {
        Origin::Official
    } else if address.starts_with(CDN) {
        Origin::Cdn
    } else {
        Origin::Github
    };
    let configuration = Agent::config_builder()
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_recv_body(Some(Duration::from_secs(30)))
        .build();
    let client: Agent = configuration.into();
    let mut uri: Uri = address.parse().map_err(|_| "更新地址无效。")?;
    for _ in 0..7 {
        ensure_active(cancelled)?;
        if !allowed(&uri, origin) {
            return Err("更新服务器重定向超出许可来源。".into());
        }
        let mut request = client
            .get(uri.clone())
            .header("Accept-Encoding", "identity");
        if let Some(value) = range {
            request = request.header("Range", value);
        }
        let response = request.call().map_err(|_| "无法连接更新服务器。")?;
        if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Ok(response);
        }
        let location = response
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
            .ok_or("更新服务器未返回重定向地址。")?;
        uri = if location.starts_with('/') && !location.starts_with("//") {
            format!("https://{}{location}", uri.authority().unwrap()).parse()
        } else {
            location.parse()
        }
        .map_err(|_| "更新服务器返回了无效地址。")?;
    }
    Err("更新服务器重定向次数超出限制。".into())
}

fn fallback<T>(
    primary: &str,
    backup: &str,
    mut work: impl FnMut(&str) -> Result<T, String>,
) -> Result<T, String> {
    work(primary).or_else(|first| {
        if first == "操作已取消。" {
            Err(first)
        } else {
            work(backup)
        }
    })
}

fn ensure_active(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Relaxed) {
        Err("操作已取消。".into())
    } else {
        Ok(())
    }
}

fn io_error(error: io::Error) -> String {
    format!("无法读写更新文件（{error}）。")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_existing_manifest_and_refuses_changed_or_unsafe_output_fields() {
        let data = include_bytes!("../../../../../updates/channels.json");
        let accept = parse_catalog(data, [0, 0, 0]).unwrap().unwrap();
        assert!(parse_catalog(data, [999, 0, 0]).unwrap().is_none());
        let mut unsafe_catalog: serde_json::Value = serde_json::from_slice(data).unwrap();
        unsafe_catalog["win-suite"]["name"] = "../PiuLink-Windows-fake-win-x64.exe".into();
        assert!(parse_catalog(&serde_json::to_vec(&unsafe_catalog).unwrap(), [0, 0, 0]).is_err());
        assert!(version("0.2.01").is_none());
        assert!(version(&accept.version).is_some());
    }

    #[test]
    fn content_defined_blocks_and_ranges_reuse_existing_bytes() {
        let data = vec![0u8; MAX_BLOCK + 513];
        let local = scan_blocks(&*data, &AtomicBool::new(false)).unwrap();
        let earliest = local.iter().min_by_key(|(_, offset)| *offset).unwrap();
        assert_eq!(*earliest.1, 0);
        assert!((MIN_BLOCK..=MAX_BLOCK).contains(&earliest.0.size));
        let fake = Block {
            size: 90_000,
            hash: "a".repeat(64),
        };
        assert_eq!(
            missing(&[fake.clone(), earliest.0.clone(), fake.clone()], &local),
            if earliest.0.size <= 65536 {
                vec![0..180_000 + earliest.0.size as u64]
            } else {
                vec![
                    0..90_000,
                    90_000 + earliest.0.size as u64..180_000 + earliest.0.size as u64,
                ]
            }
        );
    }

    #[test]
    fn only_https_update_hosts_are_allowed() {
        assert!(allowed(
            &"https://release-assets.githubusercontent.com/asset"
                .parse()
                .unwrap(),
            Origin::Github
        ));
        assert!(!allowed(
            &"http://github.com/a".parse().unwrap(),
            Origin::Github
        ));
        assert!(!allowed(
            &"https://github.com.attacker.test/a".parse().unwrap(),
            Origin::Github
        ));
        assert!(!allowed(
            &"https://piulink.atipiu.org:8444/a".parse().unwrap(),
            Origin::Official
        ));
    }

    #[test]
    fn creates_identical_boundaries_to_the_go_release_tool() {
        let mut value = 0x12345678u64;
        let data: Vec<_> = (0..1 << 20)
            .map(|_| {
                value ^= value << 13;
                value ^= value >> 7;
                value ^= value << 17;
                value as u8
            })
            .collect();
        let blocks = scan_blocks(data.as_slice(), &AtomicBool::new(false)).unwrap();
        assert_eq!(blocks.len(), 8);
        let golden = [
            (
                77_559,
                "f4353fd1b9a2034c89d300536df38c731d9ca045df4038d3a0e566be9f4ce1d7",
            ),
            (
                100_185,
                "52eda884bc6dcbb379f52b4c7a06818230bc95c825a02a3b836742ffcae72c1d",
            ),
            (
                221_250,
                "8334d9f3819db47069fbd67aa855b7e2332e4f18ff43c0fb2a05cbc4a9682864",
            ),
            (
                191_950,
                "6bf4c1dc033aea693a12e919ad9ea6404a99251f3a96e781eb1ff9f930951a72",
            ),
        ];
        let mut position = 0;
        for (size, hash) in golden {
            assert_eq!(
                blocks.get(&Block {
                    size,
                    hash: hash.into()
                }),
                Some(&position)
            );
            position += size as u64;
        }
    }

    #[test]
    fn reconstructs_from_ranges_and_rejects_a_corrupt_result() {
        let directory =
            std::env::temp_dir().join(format!("piulink-update-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&directory).unwrap();
        struct Remove(PathBuf);
        impl Drop for Remove {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _remove = Remove(directory.clone());
        let target = directory.join("new.exe");
        let seed = directory.join("old.exe");
        let len = 96_000usize;
        let data: Vec<_> = [7, 8, 9]
            .into_iter()
            .flat_map(|byte| std::iter::repeat_n(byte, len))
            .collect();
        fs::write(&seed, &data[len..len * 2]).unwrap();
        let blocks: Vec<_> = data
            .chunks_exact(len)
            .map(|part| Block {
                size: part.len(),
                hash: format!("{:x}", Sha256::digest(part)),
            })
            .collect();
        let local = HashMap::from([(blocks[1].clone(), 0)]);
        let release = Release {
            version: "0.2.999".into(),
            tag: "windows-0.2.999".into(),
            name: "new.exe".into(),
            bytes: data.len() as u64,
            sha256: format!("{:x}", Sha256::digest(&data)),
            map_sha256: "0".repeat(64),
            cdn_url: String::new(),
        };
        let cancelled = AtomicBool::new(false);
        let mut source = File::open(&seed).unwrap();
        let mut requested = Vec::new();
        let prepared = assemble(
            &target,
            release.clone(),
            &blocks,
            &local,
            Some(&mut source),
            &cancelled,
            |output, span| {
                requested.push(span.clone());
                output.seek(SeekFrom::Start(span.start)).map_err(io_error)?;
                output
                    .write_all(&data[span.start as usize..span.end as usize])
                    .map_err(io_error)?;
                Ok((span.end - span.start, false))
            },
        )
        .unwrap();
        assert_eq!(
            requested,
            vec![0..len as u64, (len * 2) as u64..(len * 3) as u64]
        );
        assert_eq!(prepared.downloaded, (len * 2) as u64);
        assert_eq!(prepared.reused, len as u64);
        assert!(prepared.verified_handle(&cancelled).is_ok());
        assert_eq!(fs::read(&target).unwrap(), data);

        let result = assemble(
            &target,
            release,
            &blocks,
            &local,
            Some(&mut source),
            &cancelled,
            |output, span| {
                output.seek(SeekFrom::Start(span.start)).map_err(io_error)?;
                output
                    .write_all(&vec![0; (span.end - span.start) as usize])
                    .map_err(io_error)?;
                Ok((span.end - span.start, false))
            },
        );
        assert!(result.is_err());
        assert_eq!(fs::read(&target).unwrap(), data);
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 2);
        fs::remove_file(&target).unwrap();
        assert!(prepared.verified_handle(&cancelled).is_err());
    }
}
