mod common;
use common::*;
use savesync_server::archive::*;
use std::io::Write;

#[test]
fn meta_layout_is_the_packed_86_byte_jksv_struct() {
    let m = SaveMeta {
        revision: 1,
        application_id: 0x0102030405060708,
        account_id: [0xA0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 0xAF],
        system_save_id: 0x1112131415161718,
        save_data_type: 1,
        save_data_rank: 2,
        save_data_index: 0x0304,
        owner_id: 0x2122232425262728,
        timestamp: 0x3132333435363738,
        flags: 0x41424344,
        save_data_size: 0x5152535455565758,
        journal_size: 0x6162636465666768,
        commit_id: 0x7172737475767778,
        save_data_space_id: 1,
    };
    let b = m.encode();
    assert_eq!(b.len(), 86);
    assert_eq!(&b[0..4], b"JKSV");
    assert_eq!(u32::from_le_bytes(b[0..4].try_into().unwrap()), 0x56534B4A);
    assert_eq!(b[4], 1);
    assert_eq!(&b[5..13], &0x0102030405060708u64.to_le_bytes());
    assert_eq!(&b[13..29], &m.account_id);
    assert_eq!(&b[29..37], &0x1112131415161718u64.to_le_bytes());
    assert_eq!((b[37], b[38]), (1, 2));
    assert_eq!(&b[39..41], &0x0304u16.to_le_bytes());
    assert_eq!(&b[41..49], &0x2122232425262728u64.to_le_bytes());
    assert_eq!(&b[49..57], &0x3132333435363738u64.to_le_bytes());
    assert_eq!(&b[57..61], &0x41424344u32.to_le_bytes());
    assert_eq!(&b[61..69], &0x5152535455565758u64.to_le_bytes());
    assert_eq!(&b[69..77], &0x6162636465666768u64.to_le_bytes());
    assert_eq!(&b[77..85], &0x7172737475767778u64.to_le_bytes());
    assert_eq!(b[85], 1);
    assert_eq!(SaveMeta::parse(&b), Some(m.clone()));
    assert_eq!(m.title_hex(), "0102030405060708");
    assert_eq!(m.uid_hex(), "a0010203040506070809 0a0b0c0d0eaf".replace(' ', ""));
    assert!(SaveMeta::parse(&b[..85]).is_none());
    let mut bad = b;
    bad[3] = 0;
    assert!(SaveMeta::parse(&bad).is_none());
}

#[test]
fn entry_name_safety() {
    for ok in ["a", "a/b.txt", "dir/", "a b/c d", ".hidden", "ünï/çode"] {
        assert!(safe_entry_name(ok).is_some(), "{ok}");
    }
    assert_eq!(safe_entry_name("dir/").unwrap(), "dir");
    for bad in ["", "/", "/abs", "../x", "a/../b", "a/./b", "a//b", "a\\b", "C:x", "a:b", "a\0b", "a\n"] {
        assert!(safe_entry_name(bad).is_none(), "{bad:?}");
    }
}

fn inspect(z: &Z) -> Result<Inspected, ArchiveError> {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("z.zip");
    std::fs::write(&p, &z.bytes).unwrap();
    inspect_zip(&p, 1 << 30)
}

#[test]
fn content_hash_matches_the_spec_and_ignores_meta_and_compression() {
    let files: &[(&str, &[u8])] = &[("b.bin", b"two"), ("a/x.txt", b"one"), ("a/b/c.txt", b"three"), ("z", b"")];
    let dirs: &[&str] = &["empty/", "a/"];
    let z = build_zip_with(Some(&default_meta(TITLE, uid_bytes(1))), files, dirs, true);
    let got = inspect(&z).unwrap();
    assert_eq!(got.content, z.content, "server == independent spec implementation");
    assert_eq!(got.meta.title_hex(), title_hex(TITLE));
    // hand-computed for a tiny tree
    let tiny = build_zip(TITLE, uid_bytes(1), &[("d/f", b"hi")]);
    let expect = sha_hex(format!("D d\nF d/f 2 {}\n", sha_hex(b"hi")).as_bytes());
    assert_eq!(inspect(&tiny).unwrap().content, expect);
    // stored vs deflate, other meta, other entry order: same content
    let mut m = default_meta(TITLE, uid_bytes(9));
    m.timestamp = 1;
    let rev: Vec<(&str, &[u8])> = files.iter().rev().cloned().collect();
    let z2 = build_zip_with(Some(&m), &rev, dirs, false);
    assert_eq!(inspect(&z2).unwrap().content, got.content);
    assert_ne!(sha_hex(&z.bytes), sha_hex(&z2.bytes));
    // content changes: bytes, name, size, extra dir
    for other in [
        build_zip(TITLE, uid_bytes(1), &[("d/f", b"ho")]),
        build_zip(TITLE, uid_bytes(1), &[("d/g", b"hi")]),
        build_zip(TITLE, uid_bytes(1), &[("d/f", b"hi"), ("e", b"")]),
    ] {
        assert_ne!(inspect(&other).unwrap().content, inspect(&tiny).unwrap().content);
    }
    // a meta file only at the root is special; a nested one is data
    let nested = build_zip(TITLE, uid_bytes(1), &[("sub/.nx_save_meta.bin", b"data")]);
    assert_eq!(inspect(&nested).unwrap().content, nested.content);
}

#[test]
fn inspect_rejects_bad_archives() {
    assert_eq!(inspect(&Z { bytes: b"nope".to_vec(), content: String::new() }).unwrap_err(), ArchiveError::NotZip);
    assert_eq!(inspect(&build_zip_with(None, &[("a", b"1")], &[], true)).unwrap_err(), ArchiveError::NoMeta);
    let dup = {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
        let o = zip::write::SimpleFileOptions::default();
        w.start_file(".nx_save_meta.bin", o).unwrap();
        w.write_all(&default_meta(TITLE, uid_bytes(1)).encode()).unwrap();
        w.start_file("a", o).unwrap();
        w.write_all(b"1").unwrap();
        w.start_file("a/b", o).unwrap(); // "a" is a file and a parent
        w.write_all(b"2").unwrap();
        w.finish().unwrap().into_inner()
    };
    assert!(matches!(inspect(&Z { bytes: dup, content: String::new() }), Err(ArchiveError::Conflict(_))));
    let unsafe_ = build_zip_with(Some(&default_meta(TITLE, uid_bytes(1))), &[("../x", b"1")], &[], true);
    assert!(matches!(inspect(&unsafe_), Err(ArchiveError::UnsafeName(_))));
    // expanded-size cap
    let z = build_zip_with(Some(&default_meta(TITLE, uid_bytes(1))), &[("big", &vec![0u8; 100_000])], &[], true);
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("z.zip");
    std::fs::write(&p, &z.bytes).unwrap();
    assert_eq!(inspect_zip(&p, 50_000).unwrap_err(), ArchiveError::TooBig);
    // corrupt data (CRC) is detected
    let z = build_zip_with(Some(&default_meta(TITLE, uid_bytes(1))), &[("f", b"hello world hello world")], &[], false);
    let mut bytes = z.bytes.clone();
    let at = bytes.windows(11).position(|w| w == b"hello world").unwrap();
    bytes[at] = b'J';
    assert!(matches!(inspect(&Z { bytes, content: String::new() }), Err(ArchiveError::Corrupt(_))));
}

#[test]
fn constant_time_compare() {
    use savesync_server::app::ct_eq;
    assert!(ct_eq("abc", "abc"));
    assert!(!ct_eq("abc", "abd"));
    assert!(!ct_eq("abc", "abcd"));
    assert!(!ct_eq("", "a"));
    assert!(ct_eq("", ""));
}

#[test]
fn naming_helpers() {
    use savesync_server::store::*;
    assert_eq!(slugify("Wilson").unwrap(), "wilson");
    assert_eq!(slugify("  Guest 1 ").unwrap(), "guest-1");
    assert_eq!(slugify("a__b--c").unwrap(), "a__b-c");
    assert_eq!(slugify("名字"), None);
    assert_eq!(slugify(&"x".repeat(50)).unwrap().len(), 32);
    assert_eq!(ascii_safe_name("Super Mario: Odyssey?").unwrap(), "Super Mario Odyssey");
    assert_eq!(ascii_safe_name("名字"), None);
    assert_eq!(ascii_safe_name("  "), None);
    assert!(valid_slug("a-b_c9") && !valid_slug("A") && !valid_slug("") && !valid_slug("a b"));
    assert!(valid_uid(&"ab".repeat(16)) && !valid_uid(&"AB".repeat(16)) && !valid_uid("ab"));
    assert!(valid_title("0100abcdef012345") && !valid_title("0100ABCDEF012345"));
}
