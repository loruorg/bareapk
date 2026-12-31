//! Reads small disks that the tools of Linux made. `src/fs/disks` has them as raw deflate streams. To make them again:
//! `cargo test -p bareapk-image make_disks -- --ignored`

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::*;
use crate::disk::inflate::Inflate;
use crate::tree::Tree;

/// Name and the command that makes it. `OUT` and `ROOT` stand for the paths.
const DISKS: &[(&str, &str)] = &[
    ("plain.erofs", "mkfs.erofs EROFS -b4096 OUT ROOT"),
    ("chunks.erofs", "mkfs.erofs EROFS -b4096 --chunksize=8192 OUT ROOT"),
    ("lz4.erofs", "mkfs.erofs EROFS -b4096 -zlz4hc,12 OUT ROOT"),
    ("lz4-legacy.erofs", "mkfs.erofs EROFS -b4096 -zlz4hc,12 -Elegacy-compress OUT ROOT"),
    ("lz4-big.erofs", "mkfs.erofs EROFS -b4096 -zlz4hc,12 -C65536 OUT ROOT"),
    ("lz4-tail.erofs", "mkfs.erofs EROFS -b4096 -zlz4hc,12 -Eztailpacking OUT ROOT"),
    (
        "lz4-dedupe.erofs",
        "mkfs.erofs EROFS -b4096 -zlz4hc,12 -C16384 -Eztailpacking,fragments,dedupe OUT ROOT",
    ),
    ("lz4-fragments.erofs", "mkfs.erofs EROFS -b4096 -zlz4hc,12 -Eall-fragments OUT ROOT"),
    ("lz4-16k.erofs", "mkfs.erofs EROFS -b16384 -zlz4hc,12 -C65536 -Eztailpacking OUT ROOT"),
    ("deflate.erofs", "mkfs.erofs EROFS -b4096 -zdeflate,9 -C16384 OUT ROOT"),
    ("extents-1k.ext4", "mke2fs EXT -N 256 -t ext4 -b 1024 -O ^has_journal -d ROOT OUT 1600"),
    ("extents-4k.ext4", "mke2fs EXT -N 256 -t ext4 -b 4096 -O ^has_journal -d ROOT OUT 400"),
    ("blocks-1k.ext2", "mke2fs EXT -N 256 -t ext2 -b 1024 -d ROOT OUT 1600"),
];

fn noise(len: usize, seed: u32) -> Vec<u8> {
    let mut x = seed;
    std::iter::repeat_with(|| {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345) & 0x7fff_ffff;
        (x >> 16) as u8
    })
    .take(len)
    .collect()
}

/// The files of each disk.
fn files() -> BTreeMap<String, Vec<u8>> {
    let text: Vec<u8> =
        (0..6000).flat_map(|n| format!("line {n} of a text that repeats\n").into_bytes()).collect();
    let mixed = [noise(5000, 2), vec![0; 20_000], text[..30_000].to_vec()].concat().repeat(3);
    let sparse = [vec![0; 100_000], b"end".to_vec()].concat();
    let mut out = BTreeMap::from([
        ("empty".into(), Vec::new()),
        ("short.txt".into(), b"hello\n".to_vec()),
        ("text.txt".into(), text),
        ("noise.bin".into(), noise(9000, 1)),
        ("mixed.bin".into(), mixed),
        ("zeros.bin".into(), vec![0; 300_000]),
        ("sparse.bin".into(), sparse),
        ("dir/deep/file".into(), b"deep\n".to_vec()),
    ]);
    for n in 0..200 {
        out.insert(format!("many/a file with a rather long name {n:03}"), n.to_string().into_bytes());
    }
    out
}

fn folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/fs/disks")
}

fn load(name: &str) -> Vec<u8> {
    let packed = std::fs::read(folder().join(format!("{name}.deflate"))).unwrap();
    miniz_oxide::inflate::decompress_to_vec(&packed).unwrap()
}

#[cfg(unix)]
#[test]
#[ignore = "needs mkfs.erofs and mke2fs, and changes the files of the repository"]
fn make_disks() {
    use std::process::Command;
    const EROFS: &str = "--quiet -T0 -U00000000-0000-0000-0000-000000000000 --all-root";
    const EXT: &str = "-q -E hash_seed=00000000-0000-0000-0000-000000000000,root_owner=0:0 -U \
                       00000000-0000-0000-0000-000000000000";
    let work = std::env::temp_dir().join(format!("bareapk-disks-{}", std::process::id()));
    let root = work.join("root");
    for (name, data) in files() {
        let path = root.join(&name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, data).unwrap();
    }
    std::os::unix::fs::symlink("dir/deep/file", root.join("link")).unwrap();
    std::os::unix::fs::symlink(format!("/{}/far", "x".repeat(100)), root.join("long-link")).unwrap();
    std::os::unix::fs::symlink("loop", root.join("loop")).unwrap();
    std::fs::create_dir_all(folder()).unwrap();
    for (name, command) in DISKS {
        let out = work.join(name);
        let command = command.replace("EROFS ", &format!("{EROFS} ")).replace("EXT ", &format!("{EXT} "));
        let mut words = command.split_whitespace().map(|word| match word {
            "OUT" => out.clone().into_os_string(),
            "ROOT" => root.clone().into_os_string(),
            other => other.into(),
        });
        let program = words.next().unwrap();
        let done = Command::new(&program).args(words).env("E2FSPROGS_FAKE_TIME", "1").output().unwrap();
        assert!(done.status.success(), "{name}: {}", String::from_utf8_lossy(&done.stderr));
        let packed = miniz_oxide::deflate::compress_to_vec(&std::fs::read(&out).unwrap(), 9);
        std::fs::write(folder().join(format!("{name}.deflate")), packed).unwrap();
    }
    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn reads_all_files_of_each_disk() {
    let files = files();
    for (name, _) in DISKS {
        let mut tree = Tree::default();
        tree.mount("/", mount(Arc::new(Bytes::from(load(name)))).unwrap_or_else(|e| panic!("{name}: {e}")));
        for (path, data) in &files {
            let read = tree.read(path).unwrap_or_else(|e| panic!("{name}: {path}: {e}"));
            assert!(read == data, "{name}: {path} differs");
        }
        let many = tree.list("/many").unwrap();
        assert_eq!(many.len(), 200, "{name}");
        assert!(many.iter().all(|(_, kind)| *kind == Kind::File));
        assert_eq!(tree.read("/link").unwrap(), &b"deep\n"[..], "{name}");
        assert_eq!(tree.find("/link").unwrap().path, "/dir/deep/file");
        assert_eq!(tree.find_link("/link").unwrap().kind(), Kind::Symlink);
        let long = tree.find_link("/long-link").unwrap();
        assert_eq!(tree.read_link(&long).unwrap(), format!("/{}/far", "x".repeat(100)), "{name}");
        assert!(tree.find("/long-link").unwrap_err().is_missing());
        assert!(tree.find("/loop").unwrap_err().to_string().contains("too many links"));
        assert!(tree.find("/short.txt/x").unwrap_err().is_missing());
        assert!(tree.read("/dir").unwrap_err().is_missing());
    }
}

#[test]
fn links_go_through_mounts() {
    let disk = || mount(Arc::new(Bytes::from(load("plain.erofs")))).unwrap();
    let mut tree = Tree::default();
    tree.mount("/", disk());
    tree.mount("/apex/one", disk());
    assert_eq!(tree.find("/apex/one/link").unwrap().path, "/apex/one/dir/deep/file");
    assert_eq!(tree.find("/dir/../apex/./one/dir/../../../link").unwrap().path, "/dir/deep/file");
    tree.unmount("/apex/one");
    assert!(tree.find("/apex/one/link").unwrap_err().is_missing());
}

#[test]
fn a_compressed_disk_needs_no_unpacked_copy() {
    let name = "lz4.erofs";
    let packed = std::fs::read(folder().join(format!("{name}.deflate"))).unwrap();
    let disk = Inflate::new(packed.into(), load(name).len() as u64);
    let mut tree = Tree::default();
    tree.mount("/", mount(Arc::new(disk)).unwrap());
    assert!(tree.read("/text.txt").unwrap() == files()["text.txt"]);
}

/// Damaged disks give errors or wrong data, but no panic and no endless loop.
#[test]
fn damaged_disks_give_errors_only() {
    for (n, (name, _)) in DISKS.iter().enumerate() {
        let good = load(name);
        for round in 0..60 {
            let mut data = good.clone();
            for (place, value) in noise(12, 77 * round + n as u32 + 1).chunks(4).zip(noise(3, round + 5)) {
                let at = u32::from_le_bytes(place.try_into().unwrap()) as usize;
                // Most of the structure is in the first blocks.
                let area = if round % 2 == 0 { 8192 } else { data.len() };
                data[1024 + at % (area - 1024)] = value;
            }
            let Ok(files) = mount(Arc::new(Bytes::from(data))) else { continue };
            let mut tree = Tree::default();
            tree.mount("/", files);
            for path in ["/text.txt", "/mixed.bin", "/dir/deep/file", "/link", "/sparse.bin"] {
                let _ = tree.read(path);
            }
            let _ = tree.list("/many");
        }
    }
}

use bytes::Bytes;
