use std::io::{self, Cursor, Seek, SeekFrom, Write};

use fastgate_segment::segment::{BLOCK_MAX, PAGE};
use fastgate_segment::{Error, SegmentWriter};

use crate::common::{ID, key};

#[derive(Default)]
struct InterruptedBlock {
    sink: Cursor<Vec<u8>>,
    interrupted: bool,
}

impl Write for InterruptedBlock {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let position = self.sink.position() as usize;
        if position == PAGE {
            return self.sink.write(&bytes[..bytes.len().min(4)]);
        }
        if position == PAGE + 4 && !self.interrupted {
            self.interrupted = true;
            return Err(io::Error::other("fixture interrupts a partial block write"));
        }
        self.sink.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.sink.flush()
    }
}

impl Seek for InterruptedBlock {
    fn seek(&mut self, seek: SeekFrom) -> io::Result<u64> {
        self.sink.seek(seek)
    }
}

#[test]
fn an_incomplete_block_write_prevents_finishing() {
    let mut writer = SegmentWriter::new(InterruptedBlock::default(), ID, 1).expect("a writer");
    writer
        .push(1, &key(0), &vec![0; BLOCK_MAX])
        .expect("the first record is buffered");
    assert!(matches!(writer.push(1, &key(1), b""), Err(Error::Io(_))));
    assert!(writer.finish().is_err());
}
