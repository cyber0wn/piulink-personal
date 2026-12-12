use piulink_tunnel::updates::{self, Release};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::File,
    io::{self, Read, Write},
    path::Path,
    process,
};

struct HashingReader<R> {
    inner: R,
    hasher: Sha256,
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.hasher.update(&buf[..n]);
        }
        Ok(n)
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 5 {
        eprintln!("usage: piulink-update-map INSTALLER MAP_DIR VERSION RELEASE_TAG");
        process::exit(2);
    }
    if let Err(err) = run(&args[1], &args[2], &args[3], &args[4]) {
        eprintln!("{err}");
        process::exit(1);
    }
}

fn run(installer: &str, map_dir: &str, version: &str, tag: &str) -> Result<(), String> {
    let path = Path::new(installer);
    let file = File::open(path).map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "invalid installer filename".to_string())?
        .to_owned();
    let mut reader = HashingReader {
        inner: file,
        hasher: Sha256::new(),
    };
    let blocks = updates::map_reader(&mut reader).map_err(|e| e.to_string())?;
    let sha256 = hex_lower(&reader.hasher.finalize());
    let map_sha256 =
        updates::write_compressed_map(&blocks, Path::new(map_dir)).map_err(|e| e.to_string())?;
    let release = Release {
        version: version.to_owned(),
        tag: tag.to_owned(),
        name,
        bytes: meta.len(),
        sha256,
        map_sha256,
        cdn_url: String::new(),
    };
    let mut out = serde_json::to_vec(&release).map_err(|e| e.to_string())?;
    out.push(b'\n');
    io::stdout().write_all(&out).map_err(|e| e.to_string())
}
