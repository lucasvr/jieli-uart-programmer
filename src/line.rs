//! The chip's single-wire UART on PB9, as seen through a programmer.

use eyre::Result;
use std::time::{Duration, Instant};

pub trait Line {
    /// Writes to the line and waits until the bytes are sent.
    fn write(&mut self, data: &[u8]) -> Result<()>;

    /// Reads up to `max` bytes, waiting at most `timeout` for the first.
    fn read(&mut self, max: usize, timeout: Duration) -> Result<Vec<u8>>;

    /// Discards data received on the line.
    fn flush(&mut self) -> Result<()>;

    fn set_baud(&mut self, baud: u32) -> Result<()>;

    /// Releases the line and listens at `baud` for console output.
    fn console_mode(&mut self, baud: u32) -> Result<()>;

    /// Reads into `buf` until it is full or `timeout` expires. Returns the
    /// number of bytes read.
    fn read_exact(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        let deadline = Instant::now() + timeout;
        let mut got = 0;
        while got < buf.len() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let chunk = self.read(buf.len() - got, left.min(Duration::from_millis(500)))?;
            buf[got..got + chunk.len()].copy_from_slice(&chunk);
            got += chunk.len();
        }
        Ok(got)
    }
}

pub fn hex(data: &[u8]) -> String {
    let mut s: String = data.iter().take(48).map(|b| format!("{b:02x} ")).collect();
    if data.len() > 48 {
        s.push_str("...");
    }
    s
}
