//! JKSV `fs::SaveMetaData` (`.nx_save_meta.bin`): 86 bytes, packed, little-endian.

use crate::util::{bad, Result};
use alloc::vec::Vec;

pub const META_NAME: &str = ".nx_save_meta.bin";
pub const META_LEN: usize = 86;
pub const META_MAGIC: u32 = 0x5653_4B4A;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SaveMeta {
    pub revision: u8,
    pub application_id: u64,
    pub account_id: [u8; 16],
    pub system_save_id: u64,
    pub save_type: u8,
    pub rank: u8,
    pub index: u16,
    pub owner_id: u64,
    pub timestamp: u64,
    pub flags: u32,
    pub save_size: u64,
    pub journal_size: u64,
    pub commit_id: u64,
    pub space_id: u8,
}

impl SaveMeta {
    /// What SaveSquirrel writes for an account save.
    pub fn account_save(application_id: u64, account_id: [u8; 16]) -> SaveMeta {
        SaveMeta { revision: 1, application_id, account_id, save_type: 1, space_id: 1, ..Default::default() }
    }

    pub fn encode(&self) -> [u8; META_LEN] {
        let mut b = [0u8; META_LEN];
        b[0..4].copy_from_slice(&META_MAGIC.to_le_bytes());
        b[4] = self.revision;
        b[5..13].copy_from_slice(&self.application_id.to_le_bytes());
        b[13..29].copy_from_slice(&self.account_id);
        b[29..37].copy_from_slice(&self.system_save_id.to_le_bytes());
        b[37] = self.save_type;
        b[38] = self.rank;
        b[39..41].copy_from_slice(&self.index.to_le_bytes());
        b[41..49].copy_from_slice(&self.owner_id.to_le_bytes());
        b[49..57].copy_from_slice(&self.timestamp.to_le_bytes());
        b[57..61].copy_from_slice(&self.flags.to_le_bytes());
        b[61..69].copy_from_slice(&self.save_size.to_le_bytes());
        b[69..77].copy_from_slice(&self.journal_size.to_le_bytes());
        b[77..85].copy_from_slice(&self.commit_id.to_le_bytes());
        b[85] = self.space_id;
        b
    }

    pub fn decode(b: &[u8]) -> Result<SaveMeta> {
        if b.len() != META_LEN {
            return bad("meta: wrong length");
        }
        let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        if u32::from_le_bytes(b[0..4].try_into().unwrap()) != META_MAGIC {
            return bad("meta: bad magic");
        }
        let mut account_id = [0u8; 16];
        account_id.copy_from_slice(&b[13..29]);
        Ok(SaveMeta {
            revision: b[4],
            application_id: u64_at(5),
            account_id,
            system_save_id: u64_at(29),
            save_type: b[37],
            rank: b[38],
            index: u16::from_le_bytes(b[39..41].try_into().unwrap()),
            owner_id: u64_at(41),
            timestamp: u64_at(49),
            flags: u32::from_le_bytes(b[57..61].try_into().unwrap()),
            save_size: u64_at(61),
            journal_size: u64_at(69),
            commit_id: u64_at(77),
            space_id: b[85],
        })
    }

    pub fn title_hex(&self) -> alloc::string::String {
        alloc::format!("{:016x}", self.application_id)
    }
}

pub fn uid_bytes(uid: &str) -> Option<[u8; 16]> {
    let v = crate::util::unhex(uid)?;
    v.try_into().ok()
}

pub fn title_from_hex(t: &str) -> Option<u64> {
    if t.len() == 16 {
        u64::from_str_radix(t, 16).ok()
    } else {
        None
    }
}

/// A meta blob for a save when the shell could not read the extra data (CLI, tests).
pub fn default_meta(title: &str, uid: &str) -> Result<Vec<u8>> {
    let app = title_from_hex(title).ok_or_else(|| crate::util::Error::Bad("bad title id".into()))?;
    let acc = uid_bytes(uid).unwrap_or([0u8; 16]);
    Ok(SaveMeta::account_save(app, acc).encode().to_vec())
}
