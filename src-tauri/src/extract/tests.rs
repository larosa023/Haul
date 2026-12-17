use super::*;
use std::io::Write;
use std::sync::atomic::Ordering;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("haul-x-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn fixture(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/extract").join(name), &p).unwrap();
    p
}

fn pattern(n: usize, k: usize) -> Vec<u8> {
    (0..n).map(|i| ((i * k + 3) % 251) as u8).collect()
}

/// Pseudo-random bytes (doesn't compress, so archives get big quickly).
fn noise(n: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

fn opts(pw: Option<&str>) -> Opts {
    Opts { delete_after: false, password: pw.map(String::from) }
}

fn run1(a: &Path, pw: Option<&str>) -> Result<Done, Error> {
    run(a, &opts(pw), &Ctl::default())
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    v.sort();
    v
}

/// The `Game` folder inside the RAR test archives.
fn check_game(out: &Path) {
    assert_eq!(out.file_name().unwrap(), "Game");
    assert_eq!(std::fs::read(out.join("data.bin")).unwrap(), pattern(70000, 7));
    assert_eq!(std::fs::read_to_string(out.join("readme.txt")).unwrap(), "readme\n");
    assert_eq!(std::fs::read_to_string(out.join("Data/Sub/notes – ünïcödé ✓.txt")).unwrap(), "hello from haul\n".repeat(50));
    assert!(out.join("Empty").is_dir());
    assert_eq!(std::fs::metadata(out.join("zero.txt")).unwrap().len(), 0);
}

/// Nothing left behind but what's expected.
fn no_leftovers(dir: &Path) {
    for n in names_in(dir) {
        assert!(!n.contains(".haul-extracting"), "left behind: {n}");
    }
}

// --- names ---------------------------------------------------------------------------------

#[test]
fn archive_names() {
    for n in ["a.zip", "a.7z", "a.rar", "a.tar", "a.tar.gz", "a.tgz", "a.tar.bz2", "a.tar.xz", "a.7z.001", "a.zip.001", "A.ZIP"] {
        assert!(is_archive(n), "{n}");
    }
    for n in ["a.mp4", "a.gz", "a.001", "a.exe"] {
        assert!(!is_archive(n), "{n}");
    }
    assert!(is_secondary_part("a.part2.rar"));
    assert!(is_secondary_part("a.part02.rar"));
    assert!(!is_secondary_part("a.part1.rar"));
    assert!(!is_secondary_part("a.part01.rar"));
    assert!(!is_secondary_part("a.rar"));
    assert!(is_secondary_part("a.r00"));
    assert!(is_secondary_part("a.r17"));
    assert!(is_secondary_part("a.s02"));
    assert!(is_secondary_part("a.7z.002"));
    assert!(!is_secondary_part("a.7z.001"));
    assert!(is_secondary_part("a.z01"));
    assert!(!is_secondary_part("a.mp4"));
    assert!(!is_secondary_part("a.zip"));
}

#[test]
fn first_parts() {
    let d = tmp("first");
    for n in ["g.part01.rar", "g.part02.rar", "g.part10.rar", "o.rar", "o.r00", "s.7z.001", "s.7z.002"] {
        std::fs::write(d.join(n), b"x").unwrap();
    }
    assert_eq!(first_part(&d.join("g.part10.rar")), Some(d.join("g.part01.rar")));
    assert_eq!(first_part(&d.join("o.r00")), Some(d.join("o.rar")));
    assert_eq!(first_part(&d.join("s.7z.002")), Some(d.join("s.7z.001")));
    assert_eq!(first_part(&d.join("g.part01.rar")), None);
    assert_eq!(first_part(&d.join("x.part2.rar")), None);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn clean_names() {
    let c = |s: &str| clean(s).map(|p| key(&p));
    assert_eq!(c("a/b/c.txt").as_deref(), Some("a/b/c.txt"));
    assert_eq!(c("a\\b\\c.txt").as_deref(), Some("a/b/c.txt"));
    assert_eq!(c("../evil.txt"), None);
    assert_eq!(c("a/../../evil.txt"), None);
    assert_eq!(c("/etc/passwd").as_deref(), Some("etc/passwd"));
    assert_eq!(c("C:\\Windows\\x.dll").as_deref(), Some("C_/Windows/x.dll"));
    assert_eq!(c("./a/./b").as_deref(), Some("a/b"));
    assert_eq!(c("con.txt").as_deref(), Some("_con.txt"));
    assert_eq!(c("dir/NUL").as_deref(), Some("dir/_NUL"));
    assert_eq!(c("COM1.log").as_deref(), Some("_COM1.log"));
    assert_eq!(c("COM10.log").as_deref(), Some("COM10.log"));
    assert_eq!(c("what?*.txt ").as_deref(), Some("what__.txt"));
    assert_eq!(c("dots.../x").as_deref(), Some("dots/x"));
    assert_eq!(c("tab\there").as_deref(), Some("tab_here"));
    assert_eq!(c("ünïcödé – ✓/名前.txt").as_deref(), Some("ünïcödé – ✓/名前.txt"));
    assert_eq!(c(""), None);
    assert_eq!(c("/"), None);
}

// --- ZIP -----------------------------------------------------------------------------------

fn make_zip(path: &Path, files: &[(&str, Vec<u8>)], dirs: &[&str], method: ::zip::CompressionMethod, pw: Option<&str>) {
    let f = File::create(path).unwrap();
    let mut z = ::zip::ZipWriter::new(f);
    for d in dirs {
        z.add_directory(*d, ::zip::write::SimpleFileOptions::default()).unwrap();
    }
    for (n, data) in files {
        let mut o = ::zip::write::SimpleFileOptions::default().compression_method(method).large_file(data.len() > u32::MAX as usize);
        if let Some(p) = pw {
            o = o.with_aes_encryption(::zip::AesMode::Aes256, p);
        }
        z.start_file(*n, o).unwrap();
        z.write_all(data).unwrap();
    }
    z.finish().unwrap();
}

#[test]
fn zip_folder_unicode_nested_and_empty() {
    let d = tmp("zip1");
    // A zip inside the zip must come out untouched (not extracted too).
    let inner = d.join("inner.zip");
    make_zip(&inner, &[("x.txt", b"inner".to_vec())], &[], ::zip::CompressionMethod::Deflated, None);
    let inner_bytes = std::fs::read(&inner).unwrap();
    std::fs::remove_file(&inner).unwrap();
    let a = d.join("pack.zip");
    make_zip(
        &a,
        &[("top/ünïcödé ✓ 名前.txt", "unicode".into()), ("top/nested/inner.zip", inner_bytes.clone()), ("top/empty.txt", vec![]), ("top/data.bin", pattern(300_000, 13))],
        &["top/emptydir/"],
        ::zip::CompressionMethod::Deflated,
        None,
    );
    let done = run1(&a, None).unwrap();
    assert_eq!(done.out, d.join("top"));
    assert_eq!(done.files, 4);
    assert_eq!(std::fs::read_to_string(d.join("top/ünïcödé ✓ 名前.txt")).unwrap(), "unicode");
    assert_eq!(std::fs::read(d.join("top/nested/inner.zip")).unwrap(), inner_bytes);
    assert_eq!(std::fs::read(d.join("top/data.bin")).unwrap(), pattern(300_000, 13));
    assert!(d.join("top/emptydir").is_dir());
    assert_eq!(std::fs::metadata(d.join("top/empty.txt")).unwrap().len(), 0);
    assert!(a.exists(), "the archive is kept");
    no_leftovers(&d);
    // Again: the first copy isn't overwritten.
    let again = run1(&a, None).unwrap();
    assert_eq!(again.out, d.join("top (1)"));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn zip_several_top_entries_go_in_a_folder_and_delete_after() {
    let d = tmp("zip2");
    let a = d.join("My Pack.zip");
    make_zip(&a, &[("a.txt", b"a".to_vec()), ("b/c.txt", b"c".to_vec())], &[], ::zip::CompressionMethod::Deflated, None);
    std::fs::create_dir(d.join("My Pack")).unwrap();
    let done = run(&a, &Opts { delete_after: true, password: None }, &Ctl::default()).unwrap();
    assert_eq!(done.out, d.join("My Pack (1)"));
    assert_eq!(std::fs::read_to_string(done.out.join("b/c.txt")).unwrap(), "c");
    assert!(!a.exists(), "deleted after");
    no_leftovers(&d);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn zip_single_file_lands_next_to_archive() {
    let d = tmp("zip3");
    let a = d.join("movie.zip");
    make_zip(&a, &[("movie.mkv", pattern(1000, 3))], &[], ::zip::CompressionMethod::Stored, None);
    std::fs::write(d.join("movie.mkv"), b"already here").unwrap();
    let done = run1(&a, None).unwrap();
    assert_eq!(done.out, d.join("movie (1).mkv"));
    assert_eq!(std::fs::read(&done.out).unwrap(), pattern(1000, 3));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn zip_unsafe_names_and_links_are_skipped() {
    let d = tmp("zip4");
    let a = d.join("evil.zip");
    {
        let f = File::create(&a).unwrap();
        let mut z = ::zip::ZipWriter::new(f);
        let o = ::zip::write::SimpleFileOptions::default();
        for (n, data) in [("../escape.txt", "bad"), ("ok/../../escape2.txt", "bad"), ("/abs.txt", "abs"), ("ok/fine.txt", "fine"), ("ok/CON", "con")] {
            z.start_file(n, o).unwrap();
            z.write_all(data.as_bytes()).unwrap();
        }
        z.add_symlink("ok/link", "../../etc/passwd", o).unwrap();
        z.finish().unwrap();
    }
    let done = run1(&a, None).unwrap();
    assert_eq!(done.skipped, 3);
    let out = d.join("evil");
    assert_eq!(done.out, out);
    assert_eq!(std::fs::read_to_string(out.join("abs.txt")).unwrap(), "abs");
    assert_eq!(std::fs::read_to_string(out.join("ok/fine.txt")).unwrap(), "fine");
    assert_eq!(std::fs::read_to_string(out.join("ok/_CON")).unwrap(), "con");
    assert!(!out.join("ok/link").exists());
    assert!(!d.join("escape.txt").exists() && !d.parent().unwrap().join("escape.txt").exists() && !d.join("escape2.txt").exists());
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn zip_damaged_is_reported_and_cleaned_up() {
    let d = tmp("zip5");
    let a = d.join("bad.zip");
    make_zip(&a, &[("one.bin", pattern(200_000, 5)), ("two.bin", pattern(200_000, 11))], &[], ::zip::CompressionMethod::Stored, None);
    let mut bytes = std::fs::read(&a).unwrap();
    bytes[150_000] ^= 0x55; // inside one.bin's data
    std::fs::write(&a, &bytes).unwrap();
    match run1(&a, None) {
        Err(Error::Damaged(m)) => assert!(m.contains("one.bin"), "{m}"),
        r => panic!("{r:?}"),
    }
    assert_eq!(names_in(&d), vec!["bad.zip"], "half-done files are removed, the archive is kept");
    // A cut-off download.
    std::fs::write(&a, &bytes[..bytes.len() / 2]).unwrap();
    assert!(matches!(run1(&a, None), Err(Error::Damaged(_))));
    assert_eq!(names_in(&d), vec!["bad.zip"]);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn zip_passwords() {
    // AES (made here) and the older ZipCrypto (made by Info-ZIP's zip -P).
    for aes in [true, false] {
        let d = tmp(if aes { "zip6a" } else { "zip6z" });
        let a = if aes {
            let a = d.join("secret.zip");
            make_zip(&a, &[("s/one.txt", b"top secret".to_vec()), ("s/two.bin", pattern(100_000, 9))], &[], ::zip::CompressionMethod::Deflated, Some("pässwörd"));
            a
        } else {
            fixture(&d, "zipcrypto.zip")
        };
        assert_eq!(run1(&a, None).unwrap_err(), Error::Password { wrong: false });
        assert_eq!(run1(&a, Some("nope")).unwrap_err(), Error::Password { wrong: true });
        let done = run1(&a, Some("pässwörd")).unwrap();
        assert_eq!(std::fs::read_to_string(done.out.join("one.txt")).unwrap(), "top secret");
        assert_eq!(std::fs::read(done.out.join("two.bin")).unwrap(), pattern(100_000, 9));
        no_leftovers(&d);
        std::fs::remove_dir_all(&d).unwrap();
    }
}

fn split(a: &Path, n: usize) -> Vec<PathBuf> {
    let bytes = std::fs::read(a).unwrap();
    std::fs::remove_file(a).unwrap();
    let per = bytes.len().div_ceil(n);
    bytes
        .chunks(per)
        .enumerate()
        .map(|(i, c)| {
            let p = PathBuf::from(format!("{}.{:03}", a.display(), i + 1));
            std::fs::write(&p, c).unwrap();
            p
        })
        .collect()
}

#[test]
fn zip_split_001() {
    let d = tmp("zip7");
    let a = d.join("big.zip");
    make_zip(&a, &[("big/a.bin", noise(150_000, 1)), ("big/b.bin", noise(90_000, 2))], &[], ::zip::CompressionMethod::Deflated, None);
    let parts = split(&a, 3);
    assert!(is_archive("big.zip.001") && is_secondary_part("big.zip.002"));
    // A part still downloading: wait.
    std::fs::write(d.join("big.zip.003.haul"), b"").unwrap();
    assert!(matches!(run1(&parts[0], None), Err(Error::Waiting(_))));
    std::fs::remove_file(d.join("big.zip.003.haul")).unwrap();
    let done = run(&parts[0], &Opts { delete_after: true, password: None }, &Ctl::default()).unwrap();
    assert_eq!(done.out, d.join("big"));
    assert_eq!(std::fs::read(d.join("big/a.bin")).unwrap(), noise(150_000, 1));
    assert_eq!(std::fs::read(d.join("big/b.bin")).unwrap(), noise(90_000, 2));
    assert!(parts.iter().all(|p| !p.exists()), "all parts deleted after");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn zip_many_files_in_parallel() {
    let d = tmp("zip8");
    let a = d.join("many.zip");
    let files: Vec<(String, Vec<u8>)> = (0..240).map(|i| (format!("many/f{i:03}.bin"), noise(200_000 + i * 7, i as u64))).collect();
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    make_zip(&a, &refs, &[], ::zip::CompressionMethod::Stored, None);
    let ctl = Ctl::default();
    let done = run(&a, &opts(None), &ctl).unwrap();
    assert_eq!(done.files, 240);
    for (n, b) in &files {
        assert_eq!(&std::fs::read(d.join(n)).unwrap(), b, "{n}");
    }
    let total: u64 = files.iter().map(|(_, b)| b.len() as u64).sum();
    assert_eq!(ctl.done.load(Ordering::Relaxed), total);
    assert_eq!(ctl.total.load(Ordering::Relaxed), total);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn zip_stop_then_continue() {
    let d = tmp("zip9");
    let a = d.join("resume.zip");
    let files: Vec<(String, Vec<u8>)> = (0..40).map(|i| (format!("r/f{i:02}.bin"), noise(50_000, 100 + i as u64))).collect();
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    make_zip(&a, &refs, &[], ::zip::CompressionMethod::Deflated, None);
    let ctl = Ctl::default();
    ctl.stop_after.store(10, Ordering::Relaxed);
    assert_eq!(run(&a, &opts(None), &ctl).unwrap_err(), Error::Stopped);
    assert!(d.join(".resume.haul-extracting").is_dir(), "finished files are kept");
    assert!(!d.join("r").exists());
    // Continue: only what's left is written.
    let ctl = Ctl::default();
    let done = run(&a, &opts(None), &ctl).unwrap();
    assert_eq!(done.out, d.join("r"));
    assert_eq!(done.files, 40);
    for (n, b) in &files {
        assert_eq!(&std::fs::read(d.join(n)).unwrap(), b, "{n}");
    }
    no_leftovers(&d);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn not_enough_room() {
    let d = tmp("space");
    let a = d.join("room.zip");
    make_zip(&a, &[("room/a.bin", pattern(500_000, 3))], &[], ::zip::CompressionMethod::Deflated, None);
    let ctl = Ctl::default();
    ctl.free.store(crate::space::MARGIN + 1000, Ordering::Relaxed);
    match run(&a, &opts(None), &ctl) {
        Err(Error::NoSpace { needed, .. }) => assert_eq!(needed, 500_000),
        r => panic!("{r:?}"),
    }
    assert!(!d.join("room").exists());
    // Room freed up: Continue works.
    run1(&a, None).unwrap();
    assert_eq!(std::fs::read(d.join("room/a.bin")).unwrap(), pattern(500_000, 3));
    no_leftovers(&d);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn changed_archive_starts_over() {
    let d = tmp("changed");
    let a = d.join("c.zip");
    let files: Vec<(String, Vec<u8>)> = (0..6).map(|i| (format!("c/f{i}.txt"), format!("v1 {i}").into_bytes())).collect();
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    make_zip(&a, &refs, &[], ::zip::CompressionMethod::Deflated, None);
    let ctl = Ctl::default();
    ctl.stop_after.store(3, Ordering::Relaxed);
    assert_eq!(run(&a, &opts(None), &ctl).unwrap_err(), Error::Stopped);
    // Downloaded again with different contents (and size).
    let files: Vec<(String, Vec<u8>)> = (0..6).map(|i| (format!("c/f{i}.txt"), format!("version two {i}").into_bytes())).collect();
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    make_zip(&a, &refs, &[], ::zip::CompressionMethod::Deflated, None);
    run1(&a, None).unwrap();
    for (n, b) in &files {
        assert_eq!(&std::fs::read(d.join(n)).unwrap(), b);
    }
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn mislabeled_archive_is_read_by_its_contents() {
    let d = tmp("label");
    let a = d.join("actually-a-zip.rar");
    make_zip(&a, &[("x/y.txt", b"zip".to_vec())], &[], ::zip::CompressionMethod::Deflated, None);
    let done = run1(&a, None).unwrap();
    assert_eq!(std::fs::read_to_string(done.out.join("y.txt")).unwrap(), "zip");
    // Not an archive at all.
    let b = d.join("fake.zip");
    std::fs::write(&b, b"<html>404</html>").unwrap();
    assert!(matches!(run1(&b, None), Err(Error::Failed(_)) | Err(Error::Damaged(_))));
    std::fs::remove_dir_all(&d).unwrap();
}

// --- 7z ------------------------------------------------------------------------------------

fn tree(src: &Path) {
    std::fs::create_dir_all(src.join("Sub/Deeper")).unwrap();
    std::fs::create_dir_all(src.join("EmptyDir")).unwrap();
    std::fs::write(src.join("a.txt"), "alpha").unwrap();
    std::fs::write(src.join("Sub/ünïcödé ✓.txt"), "unicode").unwrap();
    std::fs::write(src.join("Sub/Deeper/big.bin"), noise(400_000, 7)).unwrap();
    std::fs::write(src.join("Sub/pattern.bin"), pattern(250_000, 3)).unwrap();
    std::fs::write(src.join("zero.txt"), "").unwrap();
}

fn check_tree(out: &Path) {
    assert_eq!(std::fs::read_to_string(out.join("a.txt")).unwrap(), "alpha");
    assert_eq!(std::fs::read_to_string(out.join("Sub/ünïcödé ✓.txt")).unwrap(), "unicode");
    assert_eq!(std::fs::read(out.join("Sub/Deeper/big.bin")).unwrap(), noise(400_000, 7));
    assert_eq!(std::fs::read(out.join("Sub/pattern.bin")).unwrap(), pattern(250_000, 3));
    assert_eq!(std::fs::metadata(out.join("zero.txt")).unwrap().len(), 0);
    assert!(out.join("EmptyDir").is_dir());
}

fn make_7z(src: &Path, dest: &Path, solid: bool, pw: Option<&str>) {
    let mut w = sevenz_rust2::ArchiveWriter::create(dest).unwrap();
    if let Some(p) = pw {
        w.set_content_methods(vec![sevenz_rust2::encoder_options::AesEncoderOptions::new(p.into()).into(), sevenz_rust2::EncoderMethod::LZMA2.into()]);
    }
    if solid {
        w.push_source_path(src, |_| true).unwrap();
    } else {
        w.push_source_path_non_solid(src, |_| true).unwrap();
    }
    // The writer only collects files, so add the empty folder by hand.
    w.push_archive_entry::<File>(sevenz_rust2::ArchiveEntry::new_directory("EmptyDir"), None).unwrap();
    w.finish().unwrap();
}

#[test]
fn sevenz_solid_and_not() {
    for solid in [true, false] {
        let d = tmp(if solid { "7z-solid" } else { "7z-blocks" });
        let src = d.join("src");
        tree(&src);
        let a = d.join("set.7z");
        make_7z(&src, &a, solid, None);
        std::fs::remove_dir_all(&src).unwrap();
        let ctl = Ctl::default();
        let done = run(&a, &opts(None), &ctl).unwrap();
        assert_eq!(done.out, d.join("set"));
        check_tree(&done.out);
        assert_eq!(ctl.done.load(Ordering::Relaxed), ctl.total.load(Ordering::Relaxed));
        no_leftovers(&d);
        std::fs::remove_dir_all(&d).unwrap();
    }
}

#[test]
fn sevenz_password_split_and_damage() {
    let d = tmp("7z-pw");
    let src = d.join("src");
    tree(&src);
    let a = d.join("locked.7z");
    make_7z(&src, &a, true, Some("pässwörd ✓"));
    assert_eq!(run1(&a, None).unwrap_err(), Error::Password { wrong: false });
    assert_eq!(run1(&a, Some("wrong")).unwrap_err(), Error::Password { wrong: true });
    let done = run1(&a, Some("pässwörd ✓")).unwrap();
    check_tree(&done.out);
    std::fs::remove_dir_all(&done.out).unwrap();

    // Byte-split into .7z.001 … .7z.004
    let b = d.join("parts.7z");
    make_7z(&src, &b, false, None);
    let parts = split(&b, 4);
    let done = run1(&parts[0], None).unwrap();
    assert_eq!(done.out, d.join("parts"));
    check_tree(&done.out);

    // Damaged in the middle of the data.
    let c = d.join("bad.7z");
    make_7z(&src, &c, true, None);
    let mut bytes = std::fs::read(&c).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xff;
    std::fs::write(&c, &bytes).unwrap();
    assert!(matches!(run1(&c, None), Err(Error::Damaged(_))), "damaged 7z");
    assert!(!d.join(".bad.haul-extracting").exists());
    // Cut off.
    std::fs::write(&c, &bytes[..bytes.len() * 3 / 4]).unwrap();
    assert!(run1(&c, None).is_err());
    assert!(!d.join("bad").exists());
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn sevenz_stop_then_continue() {
    for solid in [true, false] {
        let d = tmp(if solid { "7z-rs" } else { "7z-rn" });
        let src = d.join("src");
        tree(&src);
        let a = d.join("r.7z");
        make_7z(&src, &a, solid, None);
        std::fs::remove_dir_all(&src).unwrap();
        let ctl = Ctl::default();
        ctl.stop_after.store(2, Ordering::Relaxed);
        assert_eq!(run(&a, &opts(None), &ctl).unwrap_err(), Error::Stopped);
        let done = run1(&a, None).unwrap();
        check_tree(&done.out);
        no_leftovers(&d);
        std::fs::remove_dir_all(&d).unwrap();
    }
}

// --- tar -----------------------------------------------------------------------------------

fn make_tar() -> Vec<u8> {
    let mut b = ::tar::Builder::new(Vec::new());
    let mut add = |name: &str, data: &[u8], kind: ::tar::EntryType| {
        let mut h = ::tar::Header::new_gnu();
        h.set_entry_type(kind);
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_mtime(1_600_000_000);
        // Written straight into the header, so the builder's own path checks don't fix it.
        let raw = &mut h.as_old_mut().name;
        raw.fill(0);
        raw[..name.len()].copy_from_slice(name.as_bytes());
        h.set_cksum();
        b.append(&h, data).unwrap();
    };
    add("pkg/", b"", ::tar::EntryType::Directory);
    add("pkg/readme.txt", b"tarball", ::tar::EntryType::Regular);
    add("pkg/bin/data.bin", &pattern(120_000, 17), ::tar::EntryType::Regular);
    add("pkg/ünï ✓.txt", "unicode".as_bytes(), ::tar::EntryType::Regular);
    add("../escape.txt", b"bad", ::tar::EntryType::Regular);
    let mut h = ::tar::Header::new_gnu();
    h.set_entry_type(::tar::EntryType::Symlink);
    h.set_size(0);
    b.append_link(&mut h, "pkg/link", "/etc/passwd").unwrap();
    b.into_inner().unwrap()
}

#[test]
fn tar_family() {
    let d = tmp("tar");
    let raw = make_tar();
    let gz = {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(&raw).unwrap();
        e.finish().unwrap()
    };
    let bz = {
        let mut e = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
        e.write_all(&raw).unwrap();
        e.finish().unwrap()
    };
    let xz = {
        let mut e = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(1)).unwrap();
        e.write_all(&raw).unwrap();
        e.finish().unwrap()
    };
    for (name, bytes) in [("p.tar", &raw), ("p.tar.gz", &gz), ("p.tgz", &gz), ("p.tar.bz2", &bz), ("p.tar.xz", &xz)] {
        let a = d.join(name);
        std::fs::write(&a, bytes).unwrap();
        let ctl = Ctl::default();
        let done = run(&a, &opts(None), &ctl).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(done.out, d.join("pkg"), "{name}");
        assert_eq!(done.skipped, 2, "{name}: the link and ../escape.txt");
        assert_eq!(std::fs::read_to_string(d.join("pkg/readme.txt")).unwrap(), "tarball");
        assert_eq!(std::fs::read(d.join("pkg/bin/data.bin")).unwrap(), pattern(120_000, 17));
        assert_eq!(std::fs::read_to_string(d.join("pkg/ünï ✓.txt")).unwrap(), "unicode");
        assert!(!d.join("escape.txt").exists() && !d.parent().unwrap().join("escape.txt").exists());
        assert!(!d.join("pkg/link").exists());
        let t = std::fs::metadata(d.join("pkg/readme.txt")).unwrap().modified().unwrap();
        assert_eq!(t, SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000), "{name}: dates kept");
        assert_eq!(ctl.done.load(Ordering::Relaxed), bytes.len() as u64, "{name}: progress");
        std::fs::remove_dir_all(d.join("pkg")).unwrap();
        std::fs::remove_file(&a).unwrap();
        no_leftovers(&d);
    }
    // A damaged .tar.gz: gzip's own checksum catches it even past the last file.
    let mut bad = gz.clone();
    let n = bad.len();
    bad[n - 6] ^= 0x01; // in the CRC trailer
    let a = d.join("bad.tar.gz");
    std::fs::write(&a, &bad).unwrap();
    assert!(matches!(run1(&a, None), Err(Error::Damaged(_))));
    assert!(!d.join("pkg").exists());
    let mut bad = gz.clone();
    bad[n / 2] ^= 0x40;
    std::fs::write(&a, &bad).unwrap();
    assert!(matches!(run1(&a, None), Err(Error::Damaged(_))));
    no_leftovers(&d);
    std::fs::remove_dir_all(&d).unwrap();
}

// --- RAR -----------------------------------------------------------------------------------

#[test]
fn rar_multi_part() {
    let d = tmp("rar-multi");
    let p1 = fixture(&d, "multi.part1.rar");
    fixture(&d, "multi.part2.rar");
    // Part 3 hasn't arrived.
    assert!(matches!(run1(&p1, None), Err(Error::Waiting(_))));
    // Part 3 is still downloading.
    let p3 = fixture(&d, "multi.part3.rar");
    std::fs::write(d.join("multi.part3.rar.haul"), b"").unwrap();
    assert!(matches!(run1(&p1, None), Err(Error::Waiting(_))));
    std::fs::remove_file(d.join("multi.part3.rar.haul")).unwrap();
    assert_eq!(first_part(&p3), Some(p1.clone()));
    let ctl = Ctl::default();
    let done = run(&p1, &Opts { delete_after: true, password: None }, &ctl).unwrap();
    check_game(&done.out);
    assert_eq!(done.files, 4);
    assert_eq!(ctl.done.load(Ordering::Relaxed), ctl.total.load(Ordering::Relaxed));
    assert_eq!(names_in(&d), vec!["Game"], "all three parts deleted, nothing left behind");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn rar_missing_middle_part() {
    let d = tmp("rar-gap");
    let p1 = fixture(&d, "multi.part1.rar");
    fixture(&d, "multi.part3.rar");
    match run1(&p1, None) {
        Err(Error::Waiting(m)) => assert!(m.contains("2"), "{m}"),
        r => panic!("{r:?}"),
    }
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn rar_passwords() {
    let d = tmp("rar-pw");
    // RAR5, files encrypted (names visible).
    let a = fixture(&d, "pass5.rar");
    assert_eq!(run1(&a, None).unwrap_err(), Error::Password { wrong: false });
    assert_eq!(run1(&a, Some("nope")).unwrap_err(), Error::Password { wrong: true });
    check_game(&run1(&a, Some("pässwörd ✓")).unwrap().out);
    std::fs::remove_dir_all(d.join("Game")).unwrap();
    // RAR5, names encrypted too.
    let a = fixture(&d, "hp5.rar");
    assert_eq!(run1(&a, None).unwrap_err(), Error::Password { wrong: false });
    assert_eq!(run1(&a, Some("nope")).unwrap_err(), Error::Password { wrong: true });
    check_game(&run1(&a, Some("secret")).unwrap().out);
    std::fs::remove_dir_all(d.join("Game")).unwrap();
    // RAR 4 (older format) with a password.
    let a = fixture(&d, "rar4-crypted.rar");
    assert_eq!(run1(&a, None).unwrap_err(), Error::Password { wrong: false });
    assert_eq!(run1(&a, Some("nope")).unwrap_err(), Error::Password { wrong: true });
    let done = run1(&a, Some("unrar")).unwrap();
    assert_eq!(std::fs::read_to_string(&done.out).unwrap(), "target\nCargo.lock\n");
    // Encrypted names and an archive comment.
    let a = fixture(&d, "hpw-comment.rar");
    assert_eq!(run1(&a, None).unwrap_err(), Error::Password { wrong: false });
    run1(&a, Some("password")).unwrap();
    no_leftovers(&d);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn rar_solid_comment_unicode() {
    let d = tmp("rar-misc");
    check_game(&run1(&fixture(&d, "solid.rar"), None).unwrap().out);
    std::fs::remove_dir_all(d.join("Game")).unwrap();
    check_game(&run1(&fixture(&d, "comment.rar"), None).unwrap().out);
    let done = run1(&fixture(&d, "unicode5.rar"), None).unwrap();
    assert_eq!(done.out.file_name().unwrap(), "te…―st✌");
    no_leftovers(&d);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn rar_stop_then_continue() {
    for name in ["solid.rar", "multi.part1.rar"] {
        let d = tmp(&format!("rar-resume-{name}"));
        let a = fixture(&d, name);
        if name.starts_with("multi") {
            fixture(&d, "multi.part2.rar");
            fixture(&d, "multi.part3.rar");
        }
        let ctl = Ctl::default();
        ctl.stop_after.store(2, Ordering::Relaxed);
        assert_eq!(run(&a, &opts(None), &ctl).unwrap_err(), Error::Stopped, "{name}");
        let done = run1(&a, None).unwrap();
        check_game(&done.out);
        no_leftovers(&d);
        std::fs::remove_dir_all(&d).unwrap();
    }
}

#[test]
fn rar_damaged() {
    let d = tmp("rar-bad");
    let a = fixture(&d, "multi.part1.rar");
    fixture(&d, "multi.part2.rar");
    fixture(&d, "multi.part3.rar");
    let mut b = std::fs::read(&a).unwrap();
    b[20_000] ^= 0x10; // inside data.bin's stored data
    std::fs::write(&a, &b).unwrap();
    assert!(matches!(run1(&a, None), Err(Error::Damaged(_))));
    assert!(!d.join("Game").exists());
    no_leftovers(&d);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn errors_read_plainly() {
    assert_eq!(Error::Password { wrong: false }.to_string(), "Needs a password");
    let e = Error::NoSpace { needed: 3 << 30, free: 2 << 30 };
    assert!(e.to_string().contains("4.0 GB") && e.to_string().contains("2.0 GB"), "{e}");
    assert!(e.resumable() && Error::Stopped.resumable() && !Error::Damaged("x".into()).resumable());
}
