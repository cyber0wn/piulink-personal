use super::*;
use rand::{rngs::OsRng, RngCore};
use russh::{
    keys::ssh_key::private::{Ed25519Keypair, KeypairData},
    server::{self, Auth, ChannelOpenHandle, VerifiedPublicKey},
    ChannelId, Pty,
};
use russh_sftp::protocol::{
    Data, File as ListedFile, FileAttributes, FileMode, Handle, Name, SftpHandle, SftpString,
    Status, StatusCode, Version,
};
use std::{collections::HashMap, sync::atomic::AtomicUsize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};
use zeroize::Zeroizing;

const USER: &str = "local-fixture";
const FILE: &str = "transfer-fixture.bin";
const PAYLOAD: &[u8] = b"Piulink\0\xFF\r\n";

struct Fixture {
    profile: Profile,
    attempts: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) fn ephemeral_key() -> PrivateKey {
    let mut seed = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(seed.as_mut());
    PrivateKey::new(
        KeypairData::Ed25519(Ed25519Keypair::from_seed(&seed)),
        "PiuLink loopback",
    )
    .unwrap()
}

impl Fixture {
    async fn start(key: &PrivateKey) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let profile =
            Profile::new("127.0.0.1", listener.local_addr().unwrap().port(), USER).unwrap();
        let attempts = Arc::new(AtomicUsize::new(0));
        let authorization = key.public_key().clone();
        let config = Arc::new(server::Config {
            keys: vec![ephemeral_key()],
            auth_rejection_time: Duration::ZERO,
            auth_rejection_time_initial: Some(Duration::ZERO),
            ..Default::default()
        });
        let shared = attempts.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, peer)) = listener.accept().await {
                assert!(peer.ip().is_loopback());
                let config = config.clone();
                let handler = FixtureHandler {
                    authorization: authorization.clone(),
                    attempts: shared.clone(),
                    channels: HashMap::new(),
                    files: Arc::new(Mutex::new(HashMap::new())),
                };
                tokio::spawn(async move {
                    if let Ok(session) = server::run_stream(config, stream, handler).await {
                        let _ = session.await;
                    }
                });
            }
        });
        Self {
            profile,
            attempts,
            task,
        }
    }
}

struct FixtureHandler {
    authorization: PublicKey,
    attempts: Arc<AtomicUsize>,
    channels: HashMap<ChannelId, Channel<server::Msg>>,
    files: Arc<Mutex<HashMap<Vec<u8>, Vec<u8>>>>,
}

impl server::Handler for FixtureHandler {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        self.attempts.fetch_add(1, Ordering::Relaxed);
        if user == USER && *key.public_key.key_data() == *self.authorization.key_data() {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::Reject {
                proceed_with_methods: None,
                partial_success: false,
            })
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<server::Msg>,
        reply: ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        columns: u32,
        rows: u32,
        _: u32,
        _: u32,
        _: &[(Pty, u32)],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!((columns, rows), (80, 24));
        session.channel_success(channel)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if self.channels.contains_key(&channel) {
            session.data(channel, data.to_vec())?;
        }
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if name == "sftp" {
            let local = self.channels.remove(&channel).unwrap();
            session.channel_success(channel)?;
            russh_sftp::server::run(
                local.into_stream(),
                MemoryFile {
                    files: self.files.clone(),
                    listed: false,
                },
            )
            .await;
        } else {
            session.channel_failure(channel)?;
        }
        Ok(())
    }
}

struct MemoryFile {
    files: Arc<Mutex<HashMap<Vec<u8>, Vec<u8>>>>,
    listed: bool,
}

fn fixture_name(path: &[u8]) -> Result<&[u8], StatusCode> {
    let name = path.strip_prefix(b"/fixture/").unwrap_or(path);
    if name.is_empty() || name.contains(&b'/') {
        Err(StatusCode::NoSuchFile)
    } else {
        Ok(name)
    }
}

impl russh_sftp::server::Handler for MemoryFile {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(
        &mut self,
        version: u32,
        _: HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        if version != 3 {
            return Err(StatusCode::OpUnsupported);
        }
        Ok(Version::new())
    }

    async fn open(
        &mut self,
        id: u32,
        name: SftpString,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let key = fixture_name(name.as_bytes())?;
        let mut files = self.files.lock().unwrap();
        if flags.contains(OpenFlags::CREATE | OpenFlags::EXCLUDE) {
            if files.contains_key(key) {
                return Err(StatusCode::Failure);
            }
            files.insert(key.to_vec(), Vec::new());
        } else if !files.contains_key(key) || flags.bits() != OpenFlags::READ.bits() {
            return Err(StatusCode::NoSuchFile);
        }
        Ok(Handle {
            id,
            handle: name.into(),
        })
    }

    async fn close(&mut self, id: u32, _: SftpHandle) -> Result<Status, Self::Error> {
        Ok(success(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        length: u32,
    ) -> Result<Data, Self::Error> {
        let files = self.files.lock().unwrap();
        let file = files
            .get(fixture_name(handle.as_bytes())?)
            .ok_or(StatusCode::NoSuchFile)?;
        let start = usize::try_from(offset).map_err(|_| StatusCode::Failure)?;
        if start >= file.len() {
            return Err(StatusCode::Eof);
        }
        let end = file.len().min(start.saturating_add(length as usize));
        Ok(Data {
            id,
            data: file[start..end].to_vec().into(),
        })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let mut files = self.files.lock().unwrap();
        let file = files
            .get_mut(fixture_name(handle.as_bytes())?)
            .ok_or(StatusCode::NoSuchFile)?;
        if offset != file.len() as u64 || data.len() > 64 * 1024 {
            return Err(StatusCode::Failure);
        }
        file.extend_from_slice(&data);
        Ok(success(id))
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        if !matches!(path.as_bytes(), b"." | b"/fixture") {
            return Err(StatusCode::NoSuchFile);
        }
        Ok(Name {
            id,
            files: vec![ListedFile::dummy("/fixture")],
        })
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        if path.as_bytes() != b"/fixture" {
            return Err(StatusCode::NoSuchFile);
        }
        Ok(Handle {
            id,
            handle: path.into(),
        })
    }

    async fn readdir(&mut self, id: u32, _: SftpHandle) -> Result<Name, Self::Error> {
        if std::mem::replace(&mut self.listed, true) {
            return Err(StatusCode::Eof);
        }
        let mut directory = FileAttributes::empty();
        directory.set_type(FileMode::DIR);
        let mut entries = vec![
            ListedFile::new("subfolder", directory),
            ListedFile::dummy("../invalid"),
        ];
        let files = self.files.lock().unwrap();
        for (name, content) in files.iter() {
            let mut attrs = FileAttributes::empty();
            attrs.set_type(FileMode::REG);
            attrs.size = Some(content.len() as u64);
            entries.push(ListedFile::new(name.clone(), attrs));
        }
        Ok(Name { id, files: entries })
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: SftpString,
        newpath: SftpString,
    ) -> Result<Status, Self::Error> {
        let from = fixture_name(oldpath.as_bytes())?;
        let to = fixture_name(newpath.as_bytes())?;
        let mut files = self.files.lock().unwrap();
        if files.contains_key(to) {
            return Err(StatusCode::Failure);
        }
        let content = files.remove(from).ok_or(StatusCode::NoSuchFile)?;
        files.insert(to.to_vec(), content);
        Ok(success(id))
    }

    async fn remove(&mut self, id: u32, filename: SftpString) -> Result<Status, Self::Error> {
        self.files
            .lock()
            .unwrap()
            .remove(fixture_name(filename.as_bytes())?)
            .ok_or(StatusCode::NoSuchFile)?;
        Ok(success(id))
    }
}

fn success(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}

#[tokio::test]
async fn unknown_and_changed_keys_send_no_credentials_then_pinned_pty_and_sftp_work() {
    let key = ephemeral_key();
    let fixture = Fixture::start(&key).await;
    let identity = Identity::from_key(key).unwrap();
    let cancel = AtomicBool::new(false);
    let pin = match Session::connect(&fixture.profile, None, &identity, &cancel).await {
        Err(Error::TrustRequired(pin)) => pin,
        _ => panic!("first contact must request explicit verification"),
    };
    assert_eq!(fixture.attempts.load(Ordering::Relaxed), 0);
    assert_eq!(pin.endpoint(), fixture.profile.endpoint());
    assert!(pin.fingerprint().starts_with("SHA256:"));
    let unrelated =
        HostKeyPin::from_key(fixture.profile.endpoint(), ephemeral_key().public_key()).unwrap();
    assert!(matches!(
        Session::connect(&fixture.profile, Some(&unrelated), &identity, &cancel).await,
        Err(Error::HostKeyChanged { .. })
    ));
    assert_eq!(fixture.attempts.load(Ordering::Relaxed), 0);
    let pin = HostKeyPin::from_saved(&fixture.profile, pin.public_key_bytes()).unwrap();
    let invalid_identity = Identity::from_key(ephemeral_key()).unwrap();
    assert!(matches!(
        Session::connect(&fixture.profile, Some(&pin), &invalid_identity, &cancel).await,
        Err(Error::AuthenticationRejected)
    ));
    let session = Session::connect(&fixture.profile, Some(&pin), &identity, &cancel)
        .await
        .unwrap();
    assert_eq!(fixture.attempts.load(Ordering::Relaxed), 2);

    let mut terminal = session.open_terminal(80, 24, &cancel).await.unwrap();
    terminal.resize(120, 40, &cancel).await.unwrap();
    terminal.send(PAYLOAD, &cancel).await.unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), terminal.read(&cancel))
            .await
            .unwrap()
            .unwrap(),
        TerminalEvent::Output(PAYLOAD.to_vec())
    );
    terminal.close(&cancel).await.unwrap();

    let sftp = session.open_sftp(&cancel).await.unwrap();
    assert!(sftp.open_read(FILE, &cancel).await.is_err());
    let mut writer = sftp.create_new(FILE, &cancel).await.unwrap();
    writer.write_all(PAYLOAD).await.unwrap();
    writer.close().await.unwrap();
    assert!(sftp.create_new(FILE, &cancel).await.is_err());
    let mut reader = sftp.open_read(FILE, &cancel).await.unwrap();
    let mut received = Vec::new();
    reader.read_to_end(&mut received).await.unwrap();
    reader.close().await.unwrap();
    assert_eq!(received, PAYLOAD);
    #[cfg(windows)]
    verify_browser_and_staged_transfers(&session, &sftp, &cancel).await;
    sftp.close(&cancel).await.unwrap();
    session.close(&cancel).await.unwrap();
}

#[cfg(windows)]
async fn verify_browser_and_staged_transfers(session: &Session, sftp: &Sftp, cancel: &AtomicBool) {
    struct TransferFixture(std::path::PathBuf);
    impl Drop for TransferFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let temporary = TransferFixture(
        std::env::temp_dir().join(format!("piulink-sftp-fixture-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&temporary.0).unwrap();
    let source = temporary.0.join("source.bin");
    let target = temporary.0.join("target.bin");
    let directory = session.list_directory(".", cancel).await.unwrap();
    assert_eq!(directory.path, "/fixture");
    assert_eq!(directory.entries.len(), 2);
    assert_eq!(directory.entries[0].kind, EntryKind::Directory);
    assert_eq!(directory.entries[1].name, FILE);
    assert!(directory.target("../invalid").is_err());
    let remote = directory.target("staged.bin").unwrap();
    std::fs::write(&source, PAYLOAD).unwrap();
    assert_eq!(
        sftp.upload_new(&source, &remote, cancel, |_| {})
            .await
            .unwrap(),
        PAYLOAD.len() as u64
    );
    std::fs::write(&source, b"must not replace").unwrap();
    assert!(sftp
        .upload_new(&source, &remote, cancel, |_| {})
        .await
        .is_err());
    assert_eq!(
        sftp.download_new(&remote, &target, cancel, |_| {})
            .await
            .unwrap(),
        PAYLOAD.len() as u64
    );
    assert_eq!(std::fs::read(&target).unwrap(), PAYLOAD);
    assert!(sftp
        .download_new(&remote, &target, cancel, |_| {})
        .await
        .is_err());
    let after = session.list_directory(".", cancel).await.unwrap();
    assert!(after.entries.iter().any(|entry| entry.name == "staged.bin"));
    assert!(!after
        .entries
        .iter()
        .any(|entry| entry.name.ends_with(".tmp")));
}

#[tokio::test]
async fn cancelling_connection_and_endpoint_mismatch_fail_before_transport() {
    let profile = Profile::new("127.0.0.1", 22, USER).unwrap();
    let other = Profile::new("127.0.0.1", 2221, USER).unwrap();
    let key = ephemeral_key();
    let pin = HostKeyPin::from_key(other.endpoint(), key.public_key()).unwrap();
    let identity = Identity::from_key(key).unwrap();
    let cancel = AtomicBool::new(true);
    assert!(matches!(
        Session::connect(&profile, Some(&pin), &identity, &cancel).await,
        Err(Error::InvalidPin)
    ));
    assert!(matches!(
        Session::connect(&profile, None, &identity, &cancel).await,
        Err(Error::Cancelled)
    ));
}

#[test]
fn profile_rejects_embedded_credentials_port_and_direction_controls() {
    let other = Profile::new("  [::ffff:127.0.0.1] ", 2222, " user name ").unwrap();
    assert_eq!(other.host(), "127.0.0.1");
    assert_eq!(other.port(), 2222);
    assert_eq!(other.user(), "user name");
    assert_eq!(other.endpoint(), "127.0.0.1:2222");
    assert!(Profile::new("user@example.com", 22, USER).is_err());
    assert!(Profile::new("example.com:22", 22, USER).is_err());
    assert!(Profile::new("example.com", 0, USER).is_err());
    assert!(Profile::new("example.com", 22, "u\u{202e}ser").is_err());
}
