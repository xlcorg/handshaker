//! NDJSON frames. The read buffer stops at the cap before any JSON parse.

use std::io;

use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const PROTOCOL: u32 = 1;
pub const CATALOG_PROTOCOL: u32 = 2;
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug)]
pub enum FrameFault {
    Malformed,
    TooLarge,
    Io,
}

#[derive(Default)]
pub struct Framer {
    pending: Vec<u8>,
}

impl Framer {
    pub fn new() -> Self {
        Self::default()
    }

    /// One frame, or `Ok(None)` on a clean EOF between frames.
    pub async fn next_frame<R, T>(
        &mut self,
        reader: &mut R,
        max: usize,
    ) -> Result<Option<T>, FrameFault>
    where
        R: AsyncRead + Unpin,
        T: for<'de> serde::Deserialize<'de>,
    {
        let mut scanned = 0;
        loop {
            if let Some(line) = self.take_line(max, scanned)? {
                if line.is_empty() {
                    return Err(FrameFault::Malformed);
                }
                return serde_json::from_slice(&line)
                    .map(Some)
                    .map_err(|_| FrameFault::Malformed);
            }
            scanned = self.pending.len();
            if scanned > max {
                return Err(FrameFault::TooLarge);
            }
            let mut tmp = [0u8; 8192];
            // Leave room for LF, but never accumulate a larger unterminated line.
            let remaining = tmp.len().min((max - scanned).saturating_add(1));
            let n = reader
                .read(&mut tmp[..remaining])
                .await
                .map_err(|_| FrameFault::Io)?;
            if n == 0 {
                return if self.pending.is_empty() {
                    Ok(None)
                } else {
                    Err(FrameFault::Malformed)
                };
            }
            self.pending.extend_from_slice(&tmp[..n]);
        }
    }

    fn take_line(&mut self, max: usize, scanned: usize) -> Result<Option<Vec<u8>>, FrameFault> {
        let Some(pos) = self.pending[scanned..].iter().position(|b| *b == b'\n') else {
            return Ok(None);
        };
        let pos = scanned + pos;
        if pos > max {
            return Err(FrameFault::TooLarge);
        }
        let mut line: Vec<u8> = self.pending.drain(..=pos).collect();
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        Ok(Some(line))
    }
}

pub fn encode_frame(frame: &impl Serialize) -> Result<Vec<u8>, FrameFault> {
    let mut bytes = serde_json::to_vec(frame).map_err(|_| FrameFault::Malformed)?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(FrameFault::TooLarge);
    }
    bytes.push(b'\n');
    Ok(bytes)
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    frame: &impl Serialize,
) -> io::Result<()> {
    let bytes = encode_frame(frame).map_err(|_| io::ErrorKind::InvalidData)?;
    writer.write_all(&bytes).await?;
    writer.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[tokio::test]
    async fn limit_excludes_lf_and_applies_per_frame_before_parsing() {
        let mut input = &b"{}\n[]\n123\n"[..];
        let mut framer = Framer::new();
        assert!(framer
            .next_frame::<_, Value>(&mut input, 2)
            .await
            .unwrap()
            .unwrap()
            .is_object());
        assert!(framer
            .next_frame::<_, Value>(&mut input, 2)
            .await
            .unwrap()
            .unwrap()
            .is_array());
        assert!(matches!(
            framer.next_frame::<_, Value>(&mut input, 2).await,
            Err(FrameFault::TooLarge)
        ));
    }

    #[tokio::test]
    async fn eof_in_a_frame_is_malformed() {
        let mut input = &b"{}"[..];
        assert!(matches!(
            Framer::new().next_frame::<_, Value>(&mut input, 2).await,
            Err(FrameFault::Malformed)
        ));
    }
}
