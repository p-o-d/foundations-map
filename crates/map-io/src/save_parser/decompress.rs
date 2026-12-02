//! Stage 1: gzip producer.
//!
//! Spawns a worker thread that decompresses the save file and sends 64 KB
//! chunks through a bounded `mpsc::SyncSender`. The caller drains the
//! receiver to feed the Stage 2 byte scanner.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::JoinHandle;

use flate2::read::MultiGzDecoder;

/// Number of chunks the producer may have in flight before blocking.
/// 32 × 64 KB = 2 MB backpressure window.
const CHANNEL_CAPACITY: usize = 32;
/// Size of each chunk pushed onto the channel.
pub const CHUNK_SIZE: usize = 64 * 1024;
/// BufReader capacity wrapping the underlying save file.
const FILE_BUF_CAPACITY: usize = 256 * 1024;

/// Handle returned by `spawn_decompressor`. The receiver yields owned chunks
/// in arrival order; the join handle reports any IO/gzip error after EOF.
pub struct Decompressor {
    pub rx: Receiver<Vec<u8>>,
    pub handle: JoinHandle<std::io::Result<()>>,
}

/// Spawn the decompressor thread. Caller must drain `rx` and may join `handle`
/// after the channel disconnects.
pub fn spawn_decompressor(path: &Path) -> std::io::Result<Decompressor> {
    let file = File::open(path)?;
    let (tx, rx): (SyncSender<Vec<u8>>, Receiver<Vec<u8>>) = mpsc::sync_channel(CHANNEL_CAPACITY);
    let handle = std::thread::spawn(move || pump(file, tx));
    Ok(Decompressor { rx, handle })
}

fn read_magic_two_bytes<R: Read>(reader: &mut R) -> std::io::Result<([u8; 2], usize)> {
    let mut magic = [0u8; 2];
    let mut got = 0usize;
    while got < 2 {
        match reader.read(&mut magic[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok((magic, got))
}

fn pump(mut file: File, tx: SyncSender<Vec<u8>>) -> std::io::Result<()> {
    use std::io::{Seek, SeekFrom};

    // Detect gzip magic bytes (0x1f, 0x8b) robustly across short reads so both
    // compressed `.xml.gz` (including multi-member gzip) and uncompressed `.xml`
    // X4 savegames stream seamlessly.
    let (magic, got) = read_magic_two_bytes(&mut file)?;
    let is_gzip = got == 2 && magic == [0x1f, 0x8b];
    file.seek(SeekFrom::Start(0))?;

    let buffered = BufReader::with_capacity(FILE_BUF_CAPACITY, file);
    let mut reader: Box<dyn Read> = if is_gzip {
        Box::new(MultiGzDecoder::new(buffered))
    } else {
        Box::new(buffered)
    };

    loop {
        let mut buf = vec![0u8; CHUNK_SIZE];
        let n = loop {
            match reader.read(&mut buf) {
                Ok(n) => break n,
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        };
        if n == 0 {
            return Ok(());
        }
        buf.truncate(n);
        if tx.send(buf).is_err() {
            // Receiver dropped → caller no longer interested.
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_gzipped(payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = flate2::write::GzEncoder::new(&mut out, flate2::Compression::default());
        enc.write_all(payload).unwrap();
        enc.finish().unwrap();
        out
    }

    fn write_temp_gz(bytes: &[u8]) -> tempfile::NamedTempFile {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(bytes).unwrap();
        f
    }

    #[test]
    fn producer_streams_chunks_until_eof() {
        let payload: Vec<u8> = (0..200_000u32)
            .flat_map(|i| (i as u8).to_le_bytes())
            .collect();
        let gz = make_gzipped(&payload);
        let f = write_temp_gz(&gz);

        let d = spawn_decompressor(f.path()).expect("spawn");
        let mut got: Vec<u8> = Vec::new();
        while let Ok(chunk) = d.rx.recv() {
            got.extend_from_slice(&chunk);
        }
        d.handle.join().unwrap().unwrap();
        assert_eq!(got, payload);
    }

    #[test]
    fn producer_handles_short_payload() {
        let gz = make_gzipped(b"hello");
        let f = write_temp_gz(&gz);

        let d = spawn_decompressor(f.path()).expect("spawn");
        let mut got = Vec::new();
        while let Ok(chunk) = d.rx.recv() {
            got.extend(chunk);
        }
        d.handle.join().unwrap().unwrap();
        assert_eq!(got, b"hello");
    }

    #[test]
    fn producer_streams_uncompressed_xml_plain() {
        let payload = b"<?xml version=\"1.0\"?><savegame/>";
        let f = write_temp_gz(payload);

        let d = spawn_decompressor(f.path()).expect("spawn");
        let mut got = Vec::new();
        while let Ok(chunk) = d.rx.recv() {
            got.extend(chunk);
        }
        d.handle.join().unwrap().unwrap();
        assert_eq!(got, payload);
    }

    #[test]
    fn producer_decompresses_multi_member_gzip() {
        let part1 = b"<?xml version=\"1.0\"?><savegame><info>";
        let part2 = b"<game version=\"800\"/></info></savegame>";
        let mut multi_gz = make_gzipped(part1);
        multi_gz.extend_from_slice(&make_gzipped(part2));
        let f = write_temp_gz(&multi_gz);

        let d = spawn_decompressor(f.path()).expect("spawn");
        let mut got = Vec::new();
        while let Ok(chunk) = d.rx.recv() {
            got.extend(chunk);
        }
        d.handle.join().unwrap().unwrap();
        let mut expected = Vec::new();
        expected.extend_from_slice(part1);
        expected.extend_from_slice(part2);
        assert_eq!(got, expected);
    }

    #[test]
    fn read_magic_handles_one_byte_short_reads() {
        struct OneByteReader<'a>(&'a [u8]);
        impl Read for OneByteReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.0.is_empty() || buf.is_empty() {
                    return Ok(0);
                }
                buf[0] = self.0[0];
                self.0 = &self.0[1..];
                Ok(1)
            }
        }
        let mut r = OneByteReader(&[0x1f, 0x8b, 0x08]);
        let (magic, got) = read_magic_two_bytes(&mut r).unwrap();
        assert_eq!(got, 2);
        assert_eq!(magic, [0x1f, 0x8b]);
    }
}
