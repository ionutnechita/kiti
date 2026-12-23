// SPDX-License-Identifier: Apache-2.0
//! Archive extraction against well-formed and malicious archives.

use std::io::Write;
use std::path::Path;

use kiti_artifact::{ArtifactError, ExtractOptions, extract_tar, extract_tar_reader};
use tar::{Builder, EntryType, Header};

/// Header with a raw (unvalidated) name, as an attacker would write it.
fn raw_header(name: &str, kind: EntryType, size: u64, mode: u32) -> Header {
    let mut h = Header::new_gnu();
    let field = &mut h.as_old_mut().name;
    field[..name.len()].copy_from_slice(name.as_bytes());
    h.set_entry_type(kind);
    h.set_size(size);
    h.set_mode(mode);
    h.set_cksum();
    h
}

fn raw_link(name: &str, kind: EntryType, target: &str) -> Header {
    let mut h = raw_header(name, kind, 0, 0o777);
    let field = &mut h.as_old_mut().linkname;
    field[..target.len()].copy_from_slice(target.as_bytes());
    h.set_cksum();
    h
}

fn archive(entries: &[(Header, &[u8])]) -> Vec<u8> {
    let mut b = Builder::new(Vec::new());
    for (h, data) in entries {
        b.append(h, *data).unwrap();
    }
    b.into_inner().unwrap()
}

fn file(name: &str, data: &[u8]) -> (Header, &'static [u8]) {
    let leaked: &'static [u8] = Box::leak(data.to_vec().into_boxed_slice());
    (
        raw_header(name, EntryType::Regular, data.len() as u64, 0o644),
        leaked,
    )
}

type Extracted = Result<Vec<std::path::PathBuf>, ArtifactError>;

fn unpack(bytes: &[u8], dest: &Path, opts: &ExtractOptions) -> Extracted {
    extract_tar_reader(bytes, dest, opts)
}

fn refused(r: Extracted) -> &'static str {
    match r {
        Err(ArtifactError::UnsafeEntry { reason, .. }) => reason,
        other => panic!("expected UnsafeEntry, got {other:?}"),
    }
}

#[test]
fn extracts_plain_and_gzip() {
    let tar = archive(&[
        (
            raw_header("dir/", EntryType::Directory, 0, 0o755),
            b"".as_slice(),
        ),
        file("dir/a.txt", b"hello"),
        file("./b.txt", b"world"),
    ]);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(&tar).unwrap();
    let gz = gz.finish().unwrap();

    for bytes in [&tar, &gz] {
        let dest = tempfile::tempdir().unwrap();
        let out = unpack(bytes, dest.path(), &ExtractOptions::default()).unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(
            std::fs::read(dest.path().join("dir/a.txt")).unwrap(),
            b"hello"
        );
        assert_eq!(std::fs::read(dest.path().join("b.txt")).unwrap(), b"world");
    }

    // From a path, with a misleading extension.
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("bundle.tar");
    std::fs::write(&p, &gz).unwrap();
    let dest = dir.path().join("out");
    extract_tar(&p, &dest, &ExtractOptions::default()).unwrap();
    assert!(dest.join("dir/a.txt").is_file());
}

#[tokio::test]
async fn async_wrapper_works() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.tar");
    std::fs::write(&p, archive(&[file("x", b"1")])).unwrap();
    let out = kiti_artifact::extract_tar_async(p, dir.path().join("o"), ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(out, vec![dir.path().join("o/x")]);
}

#[test]
fn rejects_traversal_and_absolute() {
    for name in ["../evil", "a/../../evil", "/abs/evil"] {
        let dest = tempfile::tempdir().unwrap();
        let r = unpack(
            &archive(&[file(name, b"x")]),
            dest.path(),
            &ExtractOptions::default(),
        );
        refused(r);
        assert!(!dest.path().parent().unwrap().join("evil").exists());
    }
}

#[test]
fn rejects_links_by_default() {
    for kind in [EntryType::Symlink, EntryType::Link] {
        let dest = tempfile::tempdir().unwrap();
        let tar = archive(&[file("t", b"x"), (raw_link("l", kind, "t"), b"".as_slice())]);
        let r = unpack(&tar, dest.path(), &ExtractOptions::default());
        assert_eq!(refused(r), "links are not allowed");
    }
}

#[cfg(unix)]
#[test]
fn symlink_escape_is_rejected() {
    let links = ExtractOptions {
        allow_links: true,
        ..ExtractOptions::default()
    };
    let outside = tempfile::tempdir().unwrap();
    let out_str = outside.path().to_str().unwrap().to_owned();

    // Absolute and `..` targets.
    for target in [out_str.as_str(), "../..", "d/../../x"] {
        let dest = tempfile::tempdir().unwrap();
        let tar = archive(&[(raw_link("l", EntryType::Symlink, target), b"".as_slice())]);
        refused(unpack(&tar, dest.path(), &links));
    }

    // A symlink then a file written through it.
    let dest = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), dest.path().join("pre")).unwrap();
    let tar = archive(&[file("pre/pwned", b"x")]);
    assert_eq!(
        refused(unpack(&tar, dest.path(), &links)),
        "path traverses a symlink"
    );
    assert!(!outside.path().join("pwned").exists());

    // Chained: `d/s -> ..` then `x -> d/s/..` would resolve above dest.
    let dest = tempfile::tempdir().unwrap();
    let tar = archive(&[
        (
            raw_header("d/", EntryType::Directory, 0, 0o755),
            b"".as_slice(),
        ),
        (raw_link("d/s", EntryType::Symlink, ".."), b"".as_slice()),
        (raw_link("x", EntryType::Symlink, "d/s/.."), b"".as_slice()),
    ]);
    refused(unpack(&tar, dest.path(), &links));

    // A file entry replacing an earlier symlink replaces the link, not its target.
    let dest = tempfile::tempdir().unwrap();
    let tar = archive(&[
        file("real", b"orig"),
        (raw_link("l", EntryType::Symlink, "real"), b"".as_slice()),
        file("l", b"new"),
    ]);
    unpack(&tar, dest.path(), &links).unwrap();
    assert_eq!(std::fs::read(dest.path().join("real")).unwrap(), b"orig");
    assert_eq!(std::fs::read(dest.path().join("l")).unwrap(), b"new");
}

#[cfg(unix)]
#[test]
fn contained_links_allowed_when_enabled() {
    let links = ExtractOptions {
        allow_links: true,
        ..ExtractOptions::default()
    };
    let dest = tempfile::tempdir().unwrap();
    let tar = archive(&[
        file("bin/tool", b"elf"),
        (
            raw_link("bin/alias", EntryType::Symlink, "tool"),
            b"".as_slice(),
        ),
        (
            raw_link("hard", EntryType::Link, "bin/tool"),
            b"".as_slice(),
        ),
    ]);
    unpack(&tar, dest.path(), &links).unwrap();
    assert_eq!(
        std::fs::read(dest.path().join("bin/alias")).unwrap(),
        b"elf"
    );
    assert_eq!(std::fs::read(dest.path().join("hard")).unwrap(), b"elf");

    // Hardlink to something outside the archive.
    let dest = tempfile::tempdir().unwrap();
    let tar = archive(&[(
        raw_link("h", EntryType::Link, "../../etc/passwd"),
        b"".as_slice(),
    )]);
    refused(unpack(&tar, dest.path(), &links));
    let tar = archive(&[(raw_link("h", EntryType::Link, "missing"), b"".as_slice())]);
    refused(unpack(&tar, dest.path(), &links));
}

#[test]
fn rejects_devices_and_fifos() {
    for kind in [EntryType::Char, EntryType::Block, EntryType::Fifo] {
        let dest = tempfile::tempdir().unwrap();
        let tar = archive(&[(raw_header("dev", kind, 0, 0o600), b"".as_slice())]);
        assert_eq!(
            refused(unpack(&tar, dest.path(), &ExtractOptions::default())),
            "device and FIFO entries are not allowed"
        );
        assert!(!dest.path().join("dev").exists());
    }
}

#[test]
fn limits_stop_bombs() {
    let dest = tempfile::tempdir().unwrap();
    let tar = archive(&[file("a", &[0u8; 600]), file("b", &[0u8; 600])]);
    let opts = ExtractOptions {
        max_total_bytes: 1000,
        ..ExtractOptions::default()
    };
    let err = unpack(&tar, dest.path(), &opts).unwrap_err();
    assert!(
        matches!(err, ArtifactError::ArchiveLimit { limit: 1000, .. }),
        "{err:?}"
    );
    assert!(!dest.path().join("b").exists());

    let tar = archive(&[file("a", b""), file("b", b""), file("c", b"")]);
    let opts = ExtractOptions {
        max_entries: 2,
        ..ExtractOptions::default()
    };
    let err = unpack(&tar, tempfile::tempdir().unwrap().path(), &opts).unwrap_err();
    assert!(
        matches!(err, ArtifactError::ArchiveLimit { limit: 2, .. }),
        "{err:?}"
    );
}

#[test]
fn strip_components() {
    let dest = tempfile::tempdir().unwrap();
    let tar = archive(&[
        (
            raw_header("pkg-1.0/", EntryType::Directory, 0, 0o755),
            b"".as_slice(),
        ),
        file("pkg-1.0/bin/x", b"1"),
        file("top", b"skipped"),
    ]);
    let opts = ExtractOptions {
        strip_components: 1,
        ..ExtractOptions::default()
    };
    let out = unpack(&tar, dest.path(), &opts).unwrap();
    assert_eq!(out, vec![dest.path().join("bin/x")]);
    assert_eq!(std::fs::read(dest.path().join("bin/x")).unwrap(), b"1");
    assert!(!dest.path().join("top").exists());
}

#[cfg(unix)]
#[test]
fn special_mode_bits_are_stripped() {
    use std::os::unix::fs::PermissionsExt;

    let dest = tempfile::tempdir().unwrap();
    let mut h = raw_header("suid", EntryType::Regular, 1, 0o4755);
    h.set_cksum();
    let mut d = raw_header("sticky/", EntryType::Directory, 0, 0o1555);
    d.set_cksum();
    let tar = archive(&[(h, b"x".as_slice()), (d, b"".as_slice())]);
    unpack(&tar, dest.path(), &ExtractOptions::default()).unwrap();
    let mode = |p: &str| {
        std::fs::metadata(dest.path().join(p))
            .unwrap()
            .permissions()
            .mode()
    };
    assert_eq!(mode("suid") & 0o7777, 0o755);
    assert_eq!(mode("sticky") & 0o7777, 0o755);
}

#[test]
fn overwrite_truncates() {
    let dest = tempfile::tempdir().unwrap();
    std::fs::write(dest.path().join("f"), b"a much longer stale content").unwrap();
    unpack(
        &archive(&[file("f", b"new")]),
        dest.path(),
        &ExtractOptions::default(),
    )
    .unwrap();
    assert_eq!(std::fs::read(dest.path().join("f")).unwrap(), b"new");
}
