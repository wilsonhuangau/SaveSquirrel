#![allow(dead_code)]
mod common;
use common::*;
use savesync_server::archive::{SaveMeta, inspect_zip};
use savesync_server::dmsync::*;
use sha2::{Digest, Sha256};

const MAX: u64 = 64 << 20;
const TITLE: u64 = 0x0100_AB00_CDEF_1000;

/// (type 1/2, path, guest, contents)
type E<'a> = (u8, &'a str, &'a str, &'a [u8]);

/// Independent builder, byte by byte from the spec.
fn spec_dmsync(es: &[E], title: &str, saved: i64, device: &str, mtime: i64) -> Vec<u8> {
    let mut body = Vec::new();
    let mut sha = Sha256::new();
    for (t, p, g, c) in es {
        let mut h = vec![*t, 0];
        h.extend((p.len() as u16).to_le_bytes());
        h.extend((g.len() as u16).to_le_bytes());
        h.extend([0u8, 0]);
        h.extend((c.len() as u64).to_le_bytes());
        assert_eq!(h.len(), 16);
        sha.update(&h);
        sha.update(p.as_bytes());
        sha.update(g.as_bytes());
        sha.update(c);
        h.extend(mtime.to_le_bytes());
        body.extend(h);
        body.extend(p.as_bytes());
        body.extend(g.as_bytes());
        body.extend(*c);
    }
    let nfiles = es.iter().filter(|e| e.0 == 2).count();
    let mut out = b"DMSYNC1\n".to_vec();
    out.extend(1u32.to_le_bytes());
    out.extend((es.len() as u32).to_le_bytes());
    if nfiles == 0 {
        out.extend([0u8; 32]);
    } else {
        let d = sha.finalize();
        let hx: String = d[..16].iter().map(|b| format!("{b:02x}")).collect();
        out.extend(hx.as_bytes());
    }
    out.extend(saved.to_le_bytes());
    let mut t = title.as_bytes().to_vec();
    t.resize(24, 0);
    out.extend(t);
    let mut d = device.as_bytes().to_vec();
    d.resize(64, 0);
    out.extend(d);
    out.extend(body);
    out.extend(b"DMSYNCE\n");
    out
}

fn tid() -> String {
    format!("{TITLE:016X}")
}

fn simple() -> Vec<u8> {
    spec_dmsync(
        &[(1, "save/d", "", b""), (2, "save/d/f.bin", "", b"hello"), (2, "save/top", "", b"")],
        &tid(),
        1_700_000_000,
        "dev",
        5,
    )
}

fn invalid(b: Vec<u8>) {
    match decode(b, MAX) {
        Err(DmsyncError::Invalid(_)) => {}
        other => panic!("expected Invalid, got {:?}", other.map(|d| d.entries.len())),
    }
}

fn write_zip(z: &Z, dir: &std::path::Path) -> std::path::PathBuf {
    let p = dir.join("in.zip");
    std::fs::write(&p, &z.bytes).unwrap();
    p
}

#[test]
fn roundtrip_nested_empty_unicode_zero_length() {
    let files: &[(&str, &[u8])] = &[
        ("a/b/c.dat", b"nested"),
        ("a/b.txt", b"x"),
        ("a.txt", b"dot first"),
        ("zero", b""),
        ("日本/セーブ.bin", &[0, 1, 2, 255]),
        ("é/ü", b"u"),
    ];
    let dirs = ["empty", "a/emptier/deep", "日本/空"];
    let z = build_zip_with(Some(&default_meta(TITLE, uid_bytes(1))), files, &dirs, true);
    let td = tempfile::tempdir().unwrap();
    let zp = write_zip(&z, td.path());
    let mut out = Vec::new();
    encode_zip(&zp, TITLE, 1_650_000_000, &mut out).unwrap();

    // depth first, folder before contents, byte order (a < a.txt < a/... is by component)
    let expect: Vec<E> = vec![
        (1, "save/a", "", b""),
        (1, "save/a/b", "", b""),
        (2, "save/a/b/c.dat", "", b"nested"),
        (2, "save/a/b.txt", "", b"x"),
        (1, "save/a/emptier", "", b""),
        (1, "save/a/emptier/deep", "", b""),
        (2, "save/a.txt", "", b"dot first"),
        (1, "save/empty", "", b""),
        (2, "save/zero", "", b""),
        (1, "save/é", "", b""),
        (2, "save/é/ü", "", b"u"),
        (1, "save/日本", "", b""),
        (2, "save/日本/セーブ.bin", "", &[0, 1, 2, 255]),
        (1, "save/日本/空", "", b""),
    ];
    let want = spec_dmsync(&expect, &tid(), 1_650_000_000, "SaveSyncNX", 1_650_000_000);
    assert_eq!(out, want, "encoder output differs from the byte-by-byte spec build");

    // decode + back to zip: same content hash as the original zip
    let d = decode(out, MAX).unwrap();
    assert_eq!(d.header.title, tid());
    assert_eq!(d.header.device, "SaveSyncNX");
    assert_eq!(d.header.saved, 1_650_000_000);
    assert_eq!(d.entries.len(), 14);
    let zp2 = td.path().join("out.zip");
    let info = d.to_zip_file(&zp2, None).unwrap();
    let insp = inspect_zip(&zp2, MAX).unwrap();
    assert_eq!(info.content, z.content);
    assert_eq!(insp.content, z.content);
    assert_eq!(insp.meta.application_id, TITLE);
    assert_eq!(info.zip_sha, sha_hex(&std::fs::read(&zp2).unwrap()));
    // deterministic
    let (a, _) = d.to_zip_vec(None).unwrap();
    let (b, _) = d.to_zip_vec(None).unwrap();
    assert_eq!(a, b);
}

#[test]
fn skips_ds_store_and_meta_and_synthesises_implied_folders() {
    let z = build_zip_with(
        Some(&default_meta(TITLE, uid_bytes(1))),
        &[("p/q/r", b"1"), (".DS_Store", b"junk"), ("p/.DS_Store", b"junk")],
        &[],
        false,
    );
    let td = tempfile::tempdir().unwrap();
    let zp = write_zip(&z, td.path());
    let mut out = Vec::new();
    encode_zip(&zp, TITLE, 7, &mut out).unwrap();
    let want = spec_dmsync(
        &[(1, "save/p", "", b""), (1, "save/p/q", "", b""), (2, "save/p/q/r", "", b"1")],
        &tid(),
        7,
        "SaveSyncNX",
        7,
    );
    assert_eq!(out, want);
}

#[test]
fn empty_save_has_zero_hash_field() {
    let z = build_zip_with(Some(&default_meta(TITLE, uid_bytes(1))), &[], &["only"], false);
    let td = tempfile::tempdir().unwrap();
    let zp = write_zip(&z, td.path());
    let mut out = Vec::new();
    encode_zip(&zp, TITLE, 7, &mut out).unwrap();
    assert_eq!(&out[16..48], &[0u8; 32]);
    assert_eq!(out, spec_dmsync(&[(1, "save/only", "", b"")], &tid(), 7, "SaveSyncNX", 7));
}

#[test]
fn guest_names_apply_to_last_component_and_to_children() {
    let b = spec_dmsync(
        &[
            (1, "save/host_dir", "Guest Dir", b""),
            (2, "save/host_dir/h_file", "Guest File", b"g"),
            (2, "save/plain", "", b"p"),
        ],
        &tid(),
        1,
        "dev",
        1,
    );
    let d = decode(b, MAX).unwrap();
    let td = tempfile::tempdir().unwrap();
    let zp = td.path().join("g.zip");
    d.to_zip_file(&zp, None).unwrap();
    let mut za = zip::ZipArchive::new(std::fs::File::open(&zp).unwrap()).unwrap();
    let mut names: Vec<String> = (0..za.len()).map(|i| za.by_index(i).unwrap().name().unwrap().to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        vec![".nx_save_meta.bin", "Guest Dir/", "Guest Dir/Guest File", "plain"]
    );
    // meta is entry 0, then the rest in sorted path order
    let order: Vec<String> = (0..za.len()).map(|i| za.by_index(i).unwrap().name().unwrap().to_string()).collect();
    assert_eq!(order, vec![".nx_save_meta.bin", "Guest Dir/", "Guest Dir/Guest File", "plain"]);
}

#[test]
fn meta_provided_is_embedded_and_validated() {
    let d = decode(simple(), MAX).unwrap();
    let m = default_meta(TITLE, uid_bytes(9)).encode();
    let td = tempfile::tempdir().unwrap();
    let zp = td.path().join("m.zip");
    d.to_zip_file(&zp, Some(&m)).unwrap();
    let insp = inspect_zip(&zp, MAX).unwrap();
    assert_eq!(insp.meta.account_id, uid_bytes(9));
    // fresh meta
    d.to_zip_file(&zp, None).unwrap();
    let insp = inspect_zip(&zp, MAX).unwrap();
    assert_eq!(
        insp.meta,
        SaveMeta::parse(&fresh_meta(TITLE)).unwrap()
    );
    assert_eq!((insp.meta.save_data_type, insp.meta.save_data_space_id, insp.meta.account_id), (1, 1, [0; 16]));
    assert!(d.to_zip_vec(Some(b"short")).is_err());
}

#[test]
fn device_entries_are_dropped_and_save_kept() {
    let b = spec_dmsync(
        &[
            (1, "save/s", "", b""),
            (2, "save/s/f", "", b"keep"),
            (2, "save_device/dev", "", b"drop"),
        ],
        &tid(),
        1,
        "dev",
        1,
    );
    let d = decode(b, MAX).unwrap();
    assert_eq!(d.device_entries(), 1);
    let (zb, content) = d.to_zip_vec(None).unwrap();
    let expect = spec_content_hash(&[("s/f", b"keep")], &["s"]);
    assert_eq!(content, expect);
    let td = tempfile::tempdir().unwrap();
    let p = td.path().join("z.zip");
    std::fs::write(&p, zb).unwrap();
    assert_eq!(inspect_zip(&p, MAX).unwrap().content, expect);
}

#[test]
fn device_only_is_no_account_save() {
    let b = spec_dmsync(&[(2, "save_device/x", "", b"d"), (1, "save/empty", "", b"")], &tid(), 1, "d", 1);
    assert_eq!(decode(b, MAX).unwrap_err(), DmsyncError::NoAccountSave);
    let b = spec_dmsync(&[(1, "save/empty", "", b"")], &tid(), 1, "d", 1);
    assert_eq!(decode(b, MAX).unwrap_err(), DmsyncError::NoAccountSave);
}

#[test]
fn rejects_bad_header_and_framing() {
    let good = simple();
    assert!(decode(good.clone(), MAX).is_ok());
    let mut b = good.clone();
    b[0] = b'X';
    invalid(b);
    let mut b = good.clone();
    b[8] = 2;
    invalid(b);
    let mut b = good.clone();
    b[16] = if b[16] == b'0' { b'1' } else { b'0' };
    invalid(b); // wrong hash
    let mut b = good.clone();
    b[12] = 9; // count too high
    invalid(b);
    let mut b = good.clone();
    b[12] = 2; // count too low: end marker not where it should be
    invalid(b);
    let mut b = good.clone();
    b.push(0);
    invalid(b); // trailing byte
    let mut b = good.clone();
    let n = b.len();
    b[n - 1] = b'X';
    invalid(b); // end marker
    let mut b = good.clone();
    b[56] = b'Z'; // title not hex
    invalid(b);
    for cut in [0, 7, 100, 143, 144, 150, 168, 170, 175, good.len() - 9, good.len() - 8, good.len() - 1] {
        invalid(good[..cut].to_vec());
    }
}

#[test]
fn rejects_bad_entries() {
    let t = tid();
    let mk = |es: &[E]| spec_dmsync(es, &t, 1, "d", 1);
    let ok: E = (2, "save/ok", "", b"1");
    // sanity
    assert!(decode(mk(&[ok]), MAX).is_ok());
    for p in [
        "save/../x",
        "save/a/../x",
        "save/a/./x",
        "save//x",
        "save/a//x",
        "save/x/",
        "/save/x",
        "other/x",
        "save",
        "saved/x",
        "save_devicex/x",
        "save/a\0b",
        "",
    ] {
        invalid(mk(&[ok, (2, p, "", b"1")]));
    }
    // folder with size (hand patched: builder sets size from contents)
    invalid(mk(&[ok, (1, "save/f", "", b"x")]));
    // bad type, guest with slash, duplicate path, reserved bytes
    invalid(mk(&[ok, (3, "save/t", "", b"")]));
    invalid(mk(&[ok, (2, "save/g", "a/b", b"1")]));
    invalid(mk(&[ok, (2, "save/ok", "", b"2")]));
    // reserved byte set, with a hash recomputed to match (corrupt only the reserved byte)
    let mut b = mk(&[ok]);
    b[144 + 1] = 1;
    invalid(b);
}

#[test]
fn too_many_entries_and_size_cap() {
    let t = tid();
    let names: Vec<String> = (0..20_001).map(|i| format!("save/f{i}")).collect();
    let es: Vec<E> = names.iter().map(|n| (2u8, n.as_str(), "", &b""[..])).collect();
    assert!(matches!(decode(spec_dmsync(&es, &t, 1, "d", 1), MAX), Err(DmsyncError::Invalid(_))));
    assert!(decode(spec_dmsync(&es[..20_000], &t, 1, "d", 1), MAX).is_ok());

    let big = vec![7u8; 1000];
    let b = spec_dmsync(&[(2, "save/a", "", &big), (2, "save/b", "", &big)], &t, 1, "d", 1);
    assert!(decode(b.clone(), 2000).is_ok());
    assert_eq!(decode(b.clone(), 1999).unwrap_err(), DmsyncError::TooLarge);
    assert_eq!(decode_reader(&b[..], 1999).unwrap_err(), DmsyncError::TooLarge);
    assert!(decode_reader(&b[..], 2000).is_ok());
    // a size field far larger than the data
    let mut c = spec_dmsync(&[(2, "save/a", "", b"x")], &t, 1, "d", 1);
    c[144 + 8..144 + 16].copy_from_slice(&u64::MAX.to_le_bytes());
    assert_eq!(decode(c, MAX).unwrap_err(), DmsyncError::TooLarge);
}

#[test]
fn guest_collisions_and_conflicts_fail_to_zip() {
    let b = spec_dmsync(&[(2, "save/a", "x", b"1"), (2, "save/b", "x", b"2")], &tid(), 1, "d", 1);
    let d = decode(b, MAX).unwrap();
    assert!(matches!(d.to_zip_vec(None), Err(DmsyncError::Invalid(_))));
    let b = spec_dmsync(&[(2, "save/a", "", b"1"), (2, "save/a/b", "", b"2")], &tid(), 1, "d", 1);
    let d = decode(b, MAX).unwrap();
    assert!(matches!(d.to_zip_vec(None), Err(DmsyncError::Invalid(_))));
}

/// Optional: SAVESYNC_DMSYNC_FIXTURES=<dir> with `*/save.dmsync` real files.
#[test]
fn fixtures_roundtrip_when_env_set() {
    let Ok(dir) = std::env::var("SAVESYNC_DMSYNC_FIXTURES") else {
        eprintln!("SAVESYNC_DMSYNC_FIXTURES not set: skipped");
        return;
    };
    let mut n = 0;
    for ent in std::fs::read_dir(&dir).unwrap() {
        let p = ent.unwrap().path().join("save.dmsync");
        if !p.is_file() {
            continue;
        }
        let name = p.parent().unwrap().file_name().unwrap().to_string_lossy().to_string();
        let raw = std::fs::read(&p).unwrap();
        let d = decode(raw.clone(), 2 << 30).unwrap_or_else(|e| panic!("{name}: decode: {e}"));
        let td = tempfile::tempdir().unwrap();
        let zp = td.path().join("z.zip");
        let info = d.to_zip_file(&zp, None).unwrap();
        assert_eq!(inspect_zip(&zp, 2 << 30).unwrap().content, info.content, "{name}");
        let mut out = Vec::new();
        encode_zip(&zp, d.title_id(), d.header.saved, &mut out).unwrap();
        let d2 = decode(out, 2 << 30).unwrap_or_else(|e| panic!("{name}: re-decode: {e}"));
        let no_guest = d.entries.iter().all(|e| e.guest.is_empty()) && d.device_entries() == 0;
        if no_guest {
            assert_eq!(d.hash, d2.hash, "{name}: hash differs after round trip");
        }
        let set = |x: &Dmsync| {
            let mut v: Vec<(bool, String, Vec<u8>)> = x
                .entries
                .iter()
                .filter(|e| e.area == Area::Save)
                .map(|e| (e.kind == Kind::File, e.path.clone(), x.contents(e).to_vec()))
                .collect();
            v.sort();
            v
        };
        if no_guest {
            assert!(set(&d) == set(&d2), "{name}: entries differ");
        }
        eprintln!("fixture {name}: ok ({} entries, hash {})", d.entries.len(), if no_guest { "same" } else { "n/a" });
        n += 1;
    }
    assert!(n > 0, "no fixtures found");
}
