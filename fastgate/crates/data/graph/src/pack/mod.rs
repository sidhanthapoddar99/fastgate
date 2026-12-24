//! A packed file: tables in blocks of a few kilobytes, each with its own check sum. It is written
//! once, by a fold, and never changed.
//!
//! ```text
//! 0      head        life, number, the file below, and for each table its first block, blocks and items
//! 4096   blocks      each ends with its check sum
//!        directory   where each block ends, in pieces of 4096 bytes
//! ```
//!
//! | Table | A block is found by |
//! |---|---|
//! | things (names, sets, details, snapshots) | the number, because a block holds a fixed count of them |
//! | what is kept under a print | the first bits of the print |
//! | links, withdrawals | reading all of them |

mod block;
mod read;
mod write;

use crate::format::table::TABLES;
pub(crate) use read::Pack;
pub(crate) use write::{Changes, Halt, Writer};

const MAGIC: &[u8; 8] = b"fg-packs";
const HEAD: usize = 4096;
/// A piece of the directory: where its first block starts, where each of them ends, a check sum.
const PIECE: usize = 4096;
const ENDS: usize = PIECE / 8 - 2;
/// Things that are written in full or as a difference in one run. A lookup reads one run.
const RUN: usize = 16;

#[derive(Debug, Clone, Copy, Default)]
struct Table {
    first_block: u32,
    blocks: u32,
    /// The number of the first thing in it.
    first: u32,
    items: u32,
}

struct Head {
    life: u64,
    number: u32,
    /// The packed file that this one stands on, 0 for none.
    below: u32,
    blocks: u32,
    directory: u64,
    tables: [Table; TABLES],
}

const TABLES_AT: usize = 8 + 8 + 4 + 4 + 4 + 8;
const HEAD_USED: usize = TABLES_AT + TABLES * 16;

impl Head {
    fn to_bytes(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend(self.life.to_le_bytes());
        out.extend(self.number.to_le_bytes());
        out.extend(self.below.to_le_bytes());
        out.extend(self.blocks.to_le_bytes());
        out.extend(self.directory.to_le_bytes());
        for t in &self.tables {
            for n in [t.first_block, t.blocks, t.first, t.items] {
                out.extend(n.to_le_bytes());
            }
        }
        out.extend(crc32fast::hash(&out).to_le_bytes());
        out.resize(HEAD, 0);
        out
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        let used = bytes.get(..HEAD_USED)?;
        let sum = bytes.get(HEAD_USED..HEAD_USED + 4)?;
        if crc32fast::hash(used).to_le_bytes() != sum || &used[..8] != MAGIC {
            return None;
        }
        let small = |at: usize| u32_at(used, at);
        let mut tables = [Table::default(); TABLES];
        for (i, table) in tables.iter_mut().enumerate() {
            let at = TABLES_AT + i * 16;
            *table = Table {
                first_block: small(at)?,
                blocks: small(at + 4)?,
                first: small(at + 8)?,
                items: small(at + 12)?,
            };
        }
        Some(Self {
            life: u64_at(used, 8)?,
            number: small(16)?,
            below: small(20)?,
            blocks: small(24)?,
            directory: u64_at(used, 28)?,
            tables,
        })
    }
}

#[inline]
fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

#[inline]
fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}
