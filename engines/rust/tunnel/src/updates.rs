use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use ureq::{config::RedirectAuthHeaders, Agent};

const OFFICIAL: &str = "https://piulink.atipiu.org:8443/updates/";
const RAW: &str = "https://raw.githubusercontent.com/ATIpiu/PiuLink-Community/main/updates/";
const RELEASE: &str = "https://github.com/ATIpiu/PiuLink-Community/releases/download/";
const CDN: &str = "https://gh-proxy.org/";
const MAX_SIZE: u64 = 1 << 30;
const MIN_BLOCK: usize = 16 << 10;
const MAX_BLOCK: usize = 256 << 10;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Block {
    #[serde(rename = "n")]
    pub size: usize,
    #[serde(rename = "h")]
    pub hash: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    pub version: String,
    pub tag: String,
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
    pub map_sha256: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cdn_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateResult {
    pub path: String,
    pub downloaded: u64,
    pub reused: u64,
}

fn gear_table() -> [u64; 256] {
    let mut table = [0u64; 256];
    let mut x = 0x6a09_e667_f3bc_c909u64;
    for slot in &mut table {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *slot = x;
    }
    table
}

pub fn scan_blocks<R: Read>(reader: R, mut visit: impl FnMut(u64, Block) -> io::Result<()>) -> io::Result<()> {
    let gear = gear_table();
    let mut input = BufReader::with_capacity(128 << 10, reader);
    let mut chunk = [0u8; 64 << 10];
    let mut buf = Vec::with_capacity(MAX_BLOCK);
    let mut offset = 0u64;
    let mut roll = 0u64;

    loop {
        let n = input.read(&mut chunk)?;
        if n == 0 {
            if !buf.is_empty() {
                let hash = hex_lower(&Sha256::digest(&buf));
                let len = buf.len();
                visit(offset, Block { size: len, hash })?;
            }
            return Ok(());
        }
        for &b in &chunk[..n] {
            buf.push(b);
            roll = roll.wrapping_shl(1).wrapping_add(gear[b as usize]);
            if buf.len() < MAX_BLOCK && (buf.len() < MIN_BLOCK || (roll & 0xffff) != 0) {
                continue;
            }
            let hash = hex_lower(&Sha256::digest(&buf));
            let len = buf.len();
            visit(offset, Block { size: len, hash })?;
            offset += len as u64;
            buf.clear();
            roll = 0;
        }
    }
}

pub fn map_reader<R: Read>(reader: R) -> io::Result<Vec<Block>> {
    let mut blocks = Vec::new();
    scan_blocks(reader, |_, block| {
        blocks.push(block);
        Ok(())
    })?;
    Ok(blocks)
}

pub fn write_compressed_map(blocks: &[Block], map_dir: &Path) -> io::Result<String> {
    fs::create_dir_all(map_dir)?;
    let mut gz_bytes = Vec::new();
    {
        let mut gz = GzEncoder::new(&mut gz_bytes, Compression::default());
        serde_json::to_writer(&mut gz, blocks).map_err(io::Error::other)?;
        gz.write_all(b"\n")?;
        gz.finish()?;
    }
    let digest = hex_lower(&Sha256::digest(&gz_bytes));
    let target = map_dir.join(format!("{digest}.gz"));
    let tmp = map_dir.join(format!(".map-{}.tmp", uuid::Uuid::new_v4().simple()));
    fs::write(&tmp, &gz_bytes)?;
    fs::rename(&tmp, &target)?;
    Ok(digest)
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn safe_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 151
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn valid_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn parse_version(s: &str) -> Option<[u32; 3]> {
    let mut parts = s.split('.');
    let a = parse_u32_strict(parts.next()?)?;
    let b = parse_u32_strict(parts.next()?)?;
    let c = parse_u32_strict(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some([a, b, c])
}

fn parse_u32_strict(part: &str) -> Option<u32> {
    let n: u32 = part.parse().ok()?;
    (n.to_string() == part).then_some(n)
}

fn http_agent(timeout: Duration) -> Agent {
    let config = Agent::config_builder()
        .timeout_global(Some(timeout))
        .max_redirects(6)
        .redirect_auth_headers(RedirectAuthHeaders::Never)
        .build();
    config.into()
}

fn read_url(address: &str, limit: usize) -> Result<Vec<u8>, String> {
    let agent = http_agent(Duration::from_secs(12));
    let mut resp = agent
        .get(address)
        .call()
        .map_err(|e| format!("update request failed: {e}"))?;
    let status = resp.status().as_u16();
    if status != 200 {
        return Err(format!("update server HTTP {status}"));
    }
    let mut body = Vec::new();
    resp.body_mut()
        .as_reader()
        .take((limit + 1) as u64)
        .read_to_end(&mut body)
        .map_err(|e| e.to_string())?;
    if body.len() > limit {
        return Err("release metadata too large".into());
    }
    Ok(body)
}

fn release_path(origin: &str, r: &Release) -> String {
    format!("{origin}{}/{}", r.tag, r.name)
}

fn check_catalog(origin: &str, channel: &str, installed: [u32; 3]) -> Result<Option<Release>, String> {
    let data = read_url(&format!("{origin}channels.json"), 256 << 10)?;
    let catalog: HashMap<String, Release> =
        serde_json::from_slice(&data).map_err(|e| format!("invalid channels.json: {e}"))?;
    let r = catalog
        .get(channel)
        .cloned()
        .ok_or_else(|| "unsupported update channel".to_string())?;
    let Some(candidate) = parse_version(&r.version) else {
        return Err("invalid release version".into());
    };
    if !safe_name(&r.tag)
        || !safe_name(&r.name)
        || !valid_hash(&r.sha256)
        || !valid_hash(&r.map_sha256)
        || r.bytes < 1
        || r.bytes > MAX_SIZE
        || (!r.cdn_url.is_empty() && r.cdn_url != format!("{CDN}{}", release_path(RELEASE, &r)))
    {
        return Err("invalid release metadata".into());
    }
    Ok((candidate > installed).then_some(r))
}

pub fn check(channel: &str, installed: &str) -> Result<Option<Release>, String> {
    let Some(installed_ver) = parse_version(installed) else {
        return Err("invalid installed version".into());
    };
    if !safe_name(channel) {
        return Err("invalid update channel".into());
    }
    match check_catalog(OFFICIAL, channel, installed_ver) {
        Ok(res) => Ok(res),
        Err(primary) => check_catalog(RAW, channel, installed_ver)
            .map_err(|backup| format!("{primary}; {backup}")),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Section {
    start: u64,
    end: u64,
}

fn missing_spans(blocks: &[Block], local: &HashMap<Block, u64>) -> Vec<Section> {
    let mut spans: Vec<Section> = Vec::new();
    let mut pos = 0u64;
    for b in blocks {
        let end = pos + b.size as u64;
        if !local.contains_key(b) {
            if let Some(last) = spans.last_mut().filter(|s| pos - s.end <= (64 << 10)) {
                last.end = end;
            } else {
                spans.push(Section { start: pos, end });
            }
        }
        pos = end;
    }
    while spans.len() > 32 {
        let mut best = 0usize;
        for i in 1..spans.len() - 1 {
            if spans[i + 1].start - spans[i].end < spans[best + 1].start - spans[best].end {
                best = i;
            }
        }
        spans[best].end = spans[best + 1].end;
        spans.remove(best + 1);
    }
    spans
}

fn digest_file(path: &Path) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let mut h = Sha256::new();
    io::copy(&mut f, &mut h).ok()?;
    Some(hex_lower(&h.finalize()))
}

fn load_map(r: &Release) -> Result<Vec<Block>, String> {
    read_map(&format!("{CDN}{RAW}"), r).or_else(|e1| {
        read_map(RAW, r).map_err(|e2| format!("{e1}; {e2}"))
    })
}

fn read_map(origin: &str, r: &Release) -> Result<Vec<Block>, String> {
    let raw_map = read_url(&format!("{origin}maps/{}.gz", r.map_sha256), 2 << 20)?;
    if hex_lower(&Sha256::digest(&raw_map)) != r.map_sha256 {
        return Err("block map digest mismatch".into());
    }
    let gz = GzDecoder::new(raw_map.as_slice());
    let blocks: Vec<Block> = serde_json::from_reader(gz.take(4 << 20))
        .map_err(|e| format!("invalid block map JSON: {e}"))?;
    let mut total = 0u64;
    for b in &blocks {
        if !(1..=MAX_BLOCK).contains(&b.size) || !valid_hash(&b.hash) {
            return Err("invalid block entry".into());
        }
        total += b.size as u64;
    }
    if total != r.bytes {
        return Err("invalid block map size".into());
    }
    Ok(blocks)
}

pub fn prepare(channel: &str, installed: &str, cache: &str, seed: &str) -> Result<UpdateResult, String> {
    prepare_inner(channel, installed, cache, seed, None)
}

pub fn prepare_confirmed(
    channel: &str,
    installed: &str,
    cache: &str,
    seed: &str,
    version: &str,
    sha256: &str,
) -> Result<UpdateResult, String> {
    if parse_version(version).is_none() || !valid_hash(sha256) {
        return Err("invalid confirmed release".into());
    }
    prepare_inner(channel, installed, cache, seed, Some((version, sha256)))
}

fn prepare_inner(
    channel: &str,
    installed: &str,
    cache: &str,
    seed: &str,
    confirmed: Option<(&str, &str)>,
) -> Result<UpdateResult, String> {
    let r = check(channel, installed)?.ok_or_else(|| "already up to date".to_string())?;
    if let Some((ver, sha)) = confirmed {
        if r.version != ver || r.sha256 != sha {
            return Err("the available release changed; check for updates again".into());
        }
    }
    let primary_url = if r.cdn_url.is_empty() {
        format!("{CDN}{}", release_path(RELEASE, &r))
    } else {
        r.cdn_url.clone()
    };
    match prepare_from(&r, channel, Path::new(cache), seed, &primary_url) {
        Ok(res) => Ok(res),
        Err((true, e1)) => {
            let backup_url = release_path(RELEASE, &r);
            prepare_from(&r, channel, Path::new(cache), seed, &backup_url)
                .map_err(|(_, e2)| format!("{e1}; {e2}"))
        }
        Err((false, e1)) => Err(e1),
    }
}

fn prepare_from(
    r: &Release,
    channel: &str,
    cache: &Path,
    seed: &str,
    address: &str,
) -> Result<UpdateResult, (bool, String)> {
    if !safe_name(channel) || !cache.is_absolute() {
        return Err((false, "invalid update directory".into()));
    }
    let dir = cache.join(channel);
    fs::create_dir_all(&dir).map_err(|e| (false, e.to_string()))?;
    let target = dir.join(&r.name);
    if digest_file(&target).as_deref() == Some(r.sha256.as_str()) {
        return Ok(UpdateResult {
            path: target.to_string_lossy().into_owned(),
            downloaded: 0,
            reused: r.bytes,
        });
    }
    let blocks = load_map(r).map_err(|e| (false, e))?;
    let chosen_seed = if !seed.is_empty() {
        Some(PathBuf::from(seed))
    } else {
        fs::read_dir(&dir)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| safe_name(n) && n != r.name)
            })
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .max_by_key(|(m, _)| *m)
            .map(|(_, p)| p)
    };
    let mut local = HashMap::new();
    let mut base_file = chosen_seed.and_then(|path| {
        let file = File::open(path).ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() || metadata.len() > MAX_SIZE {
            return None;
        }
        let scanned = scan_blocks(&file, |pos, block| {
            local.insert(block, pos);
            Ok(())
        });
        if scanned.is_err() {
            local.clear();
            return None;
        }
        Some(file)
    });
    let tmp_path = dir.join(format!(".part-{}.tmp", uuid::Uuid::new_v4().simple()));
    let result = (|| -> Result<UpdateResult, (bool, String)> {
        let mut tmp = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&tmp_path)
            .map_err(|e| (false, e.to_string()))?;
        let mut pos = 0u64;
        if let Some(base) = base_file.as_mut() {
            let mut copy_buf = vec![0u8; 64 << 10];
            for b in &blocks {
                if let Some(&off) = local.get(b) {
                    tmp.seek(SeekFrom::Start(pos)).map_err(|e| (false, e.to_string()))?;
                    if base.seek(SeekFrom::Start(off)).is_err() {
                        local.clear();
                        break;
                    }
                    let mut rem = b.size;
                    while rem > 0 {
                        let step = rem.min(copy_buf.len());
                        if base.read_exact(&mut copy_buf[..step]).is_err() {
                            local.clear();
                            break;
                        }
                        tmp.write_all(&copy_buf[..step])
                            .map_err(|e| (false, e.to_string()))?;
                        rem -= step;
                    }
                }
                pos += b.size as u64;
            }
        }
        let mut network = 0u64;
        let mut reused = r.bytes;
        let agent = Arc::new(http_agent(Duration::from_secs(600)));
        for span in missing_spans(&blocks, &local) {
            let full = fetch_range(&agent, address, &mut tmp, span, r.bytes)
                .map_err(|e| (true, e))?;
            if full {
                network += r.bytes;
                reused = 0;
                break;
            }
            let len = span.end - span.start;
            network += len;
            reused = reused.saturating_sub(len);
        }
        tmp.flush().map_err(|e| (false, e.to_string()))?;
        drop(tmp);
        if digest_file(&tmp_path).as_deref() != Some(r.sha256.as_str()) {
            return Err((true, "installer SHA-256 mismatch".into()));
        }
        if let Err(e) = fs::rename(&tmp_path, &target) {
            if digest_file(&target).as_deref() != Some(r.sha256.as_str()) {
                return Err((false, e.to_string()));
            }
        }
        Ok(UpdateResult {
            path: target.to_string_lossy().into_owned(),
            downloaded: network,
            reused,
        })
    })();
    let _ = fs::remove_file(&tmp_path);
    result
}

fn fetch_range(
    agent: &Agent,
    address: &str,
    out: &mut File,
    span: Section,
    total: u64,
) -> Result<bool, String> {
    let mut resp = agent
        .get(address)
        .header("Range", &format!("bytes={}-{}", span.start, span.end - 1))
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let full = status == 200;
    let target = if full {
        Section { start: 0, end: total }
    } else if status == 206 {
        let expected = format!("bytes {}-{}/{}", span.start, span.end - 1, total);
        let actual = resp
            .headers()
            .get("Content-Range")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if actual != expected {
            return Err("mismatched Content-Range header".into());
        }
        span
    } else {
        return Err(format!("invalid update range response ({status})"));
    };
    out.seek(SeekFrom::Start(target.start))
        .map_err(|e| e.to_string())?;
    let expected_len = target.end - target.start;
    let copied = io::copy(
        &mut resp.body_mut().as_reader().take(expected_len + 1),
        out,
    )
    .map_err(|e| e.to_string())?;
    if copied != expected_len {
        return Err("truncated or oversized release response".into());
    }
    Ok(full)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gear_chunking_is_deterministic_and_coalesces_missing_spans() {
        let mut payload = vec![0u8; 512 << 10];
        for (i, b) in payload.iter_mut().enumerate() {
            *b = ((i ^ (i >> 8) ^ (i >> 17)).wrapping_mul(131)) as u8;
        }
        let blocks = map_reader(payload.as_slice()).unwrap();
        assert!(blocks.len() >= 2);
        let total: usize = blocks.iter().map(|b| b.size).sum();
        assert_eq!(total, payload.len());
        let mut local = HashMap::new();
        local.insert(blocks[0].clone(), 0);
        let spans = missing_spans(&blocks, &local);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].start, blocks[0].size as u64);
        assert_eq!(spans[0].end, payload.len() as u64);
    }
}
