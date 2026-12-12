use super::*;
use std::{cell::Cell, sync::Barrier, thread};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("piulink-tree-{}", Uuid::new_v4().simple()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn keeps_nested_and_empty_directories_with_a_collision_free_commit() {
    let fixture = Fixture::new();
    let source = fixture.0.join("源");
    let inbox = fixture.0.join("inbox");
    fs::create_dir_all(source.join("资料/空目录")).unwrap();
    fs::create_dir_all(source.join("副本")).unwrap();
    fs::create_dir_all(inbox.join("项目")).unwrap();
    fs::write(inbox.join("项目/original.txt"), b"unchanged").unwrap();
    let data = (0..180_000).map(|n| (n % 253) as u8).collect::<Vec<_>>();
    fs::write(source.join("资料/样例🙌.bin"), &data).unwrap();
    fs::write(source.join("副本/样例🙌.bin"), b"another").unwrap();
    fs::write(source.join("空文件"), []).unwrap();

    let archive = fixture.0.join("payload");
    let bytes = pack_directory(&source, &archive, || true).unwrap();
    assert_eq!(bytes, fs::metadata(&archive).unwrap().len());
    let guard = Barrier::new(2);
    let (first, second) = thread::scope(|scope| {
        let save = || {
            guard.wait();
            unpack_directory(&archive, &inbox, "项目", || true).unwrap()
        };
        let other = scope.spawn(save);
        let first = save();
        (first, other.join().unwrap())
    });
    assert_ne!(first, second);
    for received in [first, second] {
        assert_eq!(fs::read(received.join("资料/样例🙌.bin")).unwrap(), data);
        assert_eq!(
            fs::read(received.join("副本/样例🙌.bin")).unwrap(),
            b"another"
        );
        assert!(fs::read(received.join("空文件")).unwrap().is_empty());
        assert_eq!(
            fs::read_dir(received.join("资料/空目录")).unwrap().count(),
            0
        );
    }
    assert_eq!(
        fs::read(inbox.join("项目/original.txt")).unwrap(),
        b"unchanged"
    );
    assert!(inbox.join("项目 (2)").is_dir());
    assert!(inbox.join("项目 (3)").is_dir());
    assert_eq!(fs::read_dir(&inbox).unwrap().count(), 3);
}

fn record(bytes: &mut Vec<u8>, tag: u8, path: &[u8], file: &[u8]) {
    bytes.push(tag);
    bytes.extend_from_slice(&(path.len() as u16).to_be_bytes());
    bytes.extend_from_slice(path);
    if tag == FILE {
        bytes.extend_from_slice(&(file.len() as u64).to_be_bytes());
        bytes.extend_from_slice(file);
    }
}

#[test]
fn malformed_payloads_never_escape_or_leave_a_partial_tree() {
    let fixture = Fixture::new();
    let payload = fixture.0.join("payload");
    let inbox = fixture.0.join("inbox");
    fs::create_dir(&inbox).unwrap();
    let outside = fixture.0.join("outside");
    fs::write(&outside, b"untouched").unwrap();
    let empty_path = b"";
    let cases: &[&[(u8, &[u8])]] = &[
        &[(FILE, b"../outside")],
        &[(FILE, b"/outside")],
        &[(FILE, b"c:drive")],
        &[(FILE, b"foo\\bar")],
        &[(FILE, b"AUX .bin")],
        &[(FILE, b"name.")],
        &[(FILE, b"name ")],
        &[(FILE, b"name\0")],
        &[(FILE, b"\xff\xfe")],
        &[(FILE, empty_path)],
        &[(DIRECTORY, b"Dir"), (DIRECTORY, b"DIR")],
        &[
            (DIRECTORY, b"Dir"),
            (FILE, b"Dir/name"),
            (FILE, b"Dir/name"),
        ],
        &[(DIRECTORY, b"Dir"), (FILE, b"dir/name")],
        &[(FILE, b"missing/file")],
        &[(FILE, b"parent"), (FILE, b"parent/file")],
    ];
    for entries in cases {
        let mut data = MAGIC.to_vec();
        record(&mut data, DIRECTORY, b"valid", b"");
        for &(tag, name) in *entries {
            record(&mut data, tag, name, b"payload");
        }
        data.push(0);
        fs::write(&payload, data).unwrap();
        let error = unpack_directory(&payload, &inbox, "safe", || true).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{entries:?}");
        assert_eq!(fs::read(&outside).unwrap(), b"untouched");
        assert_eq!(fs::read_dir(&inbox).unwrap().count(), 0);
    }

    let mut data = MAGIC.to_vec();
    record(&mut data, DIRECTORY, b"valid", b"");
    data.extend([0, 0]);
    fs::write(&payload, data).unwrap();
    assert!(unpack_directory(&payload, &inbox, "safe", || true).is_err());
    assert_eq!(fs::read_dir(&inbox).unwrap().count(), 0);
}

#[test]
fn rejects_source_output_overlap_limits_and_cancels_without_partial_files() {
    let fixture = Fixture::new();
    let tree = fixture.0.join("source");
    let nested = tree.join("nested");
    let inbox = fixture.0.join("inbox");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir(&inbox).unwrap();
    fs::write(nested.join("sample"), vec![23; 3 * MAXIMUM_CHUNK]).unwrap();

    let nested_archive = nested.join("payload");
    assert!(pack_directory(&tree, &nested_archive, || true).is_err());
    assert!(!nested_archive.exists());
    #[cfg(windows)]
    {
        let alias = tree.with_file_name("SOURCE").join("nested/payload");
        assert!(pack_directory(&tree, &alias, || true).is_err());
        assert!(!alias.exists());
    }

    let archive = fixture.0.join("payload");
    fs::write(&archive, b"untouched").unwrap();
    assert!(pack_directory(&tree, &archive, || true).is_err());
    assert_eq!(fs::read(&archive).unwrap(), b"untouched");
    fs::remove_file(&archive).unwrap();

    let checks = Cell::new(0);
    let cancel = || {
        checks.set(checks.get() + 1);
        checks.get() < 5
    };
    assert_eq!(
        pack_directory(&tree, &archive, cancel).unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
    assert!(!archive.exists());
    pack_directory(&tree, &archive, || true).unwrap();
    checks.set(0);
    assert_eq!(
        unpack_directory(&archive, &inbox, "example", cancel)
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
    assert_eq!(fs::read_dir(&inbox).unwrap().count(), 0);

    let mut budget = Budget::new(MAX_DIRECTORY_BYTES);
    assert!(budget.record("a", Some(u64::MAX)).is_err());
    let mut budget = Budget::new(MAX_DIRECTORY_BYTES);
    budget.entries = MAX_ENTRIES;
    assert!(budget.record("a", None).is_err());
    let mut budget = Budget::new(MAX_DIRECTORY_BYTES);
    budget.names = MAX_DIRECTORY_NAMES;
    assert!(budget.record("a", None).is_err());
}

#[cfg(unix)]
#[test]
fn source_symlinks_never_open_regular_files_inside_or_outside_the_tree() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let tree = fixture.0.join("source");
    let archive = fixture.0.join("payload");
    fs::create_dir(&tree).unwrap();
    let outside = fixture.0.join("outside");
    fs::write(&outside, b"untouched").unwrap();
    symlink(&outside, tree.join("link")).unwrap();
    assert!(pack_directory(&tree, &archive, || true).is_err());
    assert!(!archive.exists());
    let root_link = fixture.0.join("alias");
    symlink(&tree, &root_link).unwrap();
    assert!(pack_directory(&root_link, &archive, || true).is_err());
    assert_eq!(fs::read(outside).unwrap(), b"untouched");
}

#[cfg(target_os = "macos")]
#[test]
fn macos_keeps_reading_the_opened_directory_after_its_path_is_replaced() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    let source = fixture.0.join("source");
    let moved = fixture.0.join("moved");
    let outside = fixture.0.join("outside");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(source.join("chosen"), b"selected").unwrap();
    fs::write(outside.join("chosen"), b"outside").unwrap();
    let directory = SourceDirectory::open(&source).unwrap();
    fs::rename(&source, &moved).unwrap();
    symlink(&outside, &source).unwrap();

    let mut seen = 0;
    directory
        .visit(|name, entry| {
            assert_eq!(name, "chosen");
            let SourceEntry::File(mut file) = entry else {
                panic!("expected a file")
            };
            let mut content = Vec::new();
            file.read_to_end(&mut content)?;
            assert_eq!(content, b"selected");
            seen += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(seen, 1);
}

#[test]
fn checks_authorization_before_publication_and_does_not_replace_an_empty_folder() {
    let fixture = Fixture::new();
    let source = fixture.0.join("source");
    let inbox = fixture.0.join("inbox");
    let archive = fixture.0.join("payload");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("data.txt"), b"contents").unwrap();
    fs::create_dir_all(inbox.join("existing")).unwrap();
    pack_directory(&source, &archive, || true).unwrap();

    let attempts = Cell::new(0);
    let error = unpack_directory_with_commit(
        &archive,
        &inbox,
        "existing",
        || true,
        || {
            attempts.set(attempts.get() + 1);
            attempts.get() == 1
        },
    )
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(attempts.get(), 2);
    assert_eq!(fs::read_dir(inbox.join("existing")).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&inbox).unwrap().count(), 1);
}

#[test]
fn ffi_returns_the_saved_utf8_basename_and_preserves_empty_root() {
    #[cfg(windows)]
    use std::os::windows::ffi::OsStrExt;

    let to_wide = |path: &Path| -> Vec<u16> {
        #[cfg(windows)]
        {
            path.as_os_str().encode_wide().collect()
        }
        #[cfg(not(windows))]
        {
            path.to_str().unwrap().encode_utf16().collect()
        }
    };
    unsafe extern "C" fn keep_running() -> i32 {
        1
    }

    let fixture = Fixture::new();
    let tree = fixture.0.join("source");
    let inbox = fixture.0.join("inbox");
    fs::create_dir(&tree).unwrap();
    fs::create_dir(&inbox).unwrap();
    let archive = fixture.0.join("payload");
    let source = to_wide(&tree);
    let input = to_wide(&archive);
    let target = to_wide(&inbox);
    let mut size = 0;
    let packed = unsafe {
        pl_file_transfer_directory_pack(
            source.as_ptr(),
            source.len(),
            input.as_ptr(),
            input.len(),
            &mut size,
            Some(keep_running),
        )
    };
    assert_eq!(packed, 1);
    assert_eq!(size, MAGIC.len() as u64 + 1);

    let name = "测试🙌";
    let mut output = [0; MAXIMUM_SAVED_NAME];
    let save = |output: &mut [u8]| unsafe {
        pl_file_transfer_directory_unpack(
            input.as_ptr(),
            input.len(),
            target.as_ptr(),
            target.len(),
            name.as_ptr(),
            name.len(),
            output.as_mut_ptr(),
            output.len(),
            Some(keep_running),
        )
    };
    assert_eq!(save(&mut output[..16]), 0);
    assert!(!inbox.join(name).exists());
    let saved = save(&mut output);
    assert_eq!(&output[..saved], name.as_bytes());
    assert_eq!(fs::read_dir(inbox.join(name)).unwrap().count(), 0);
}
