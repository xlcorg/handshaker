//! NDJSON frames. The read buffer stops at the cap before any JSON parse.

use std::io;

use handshaker_core::agent_wire::{Outcome, Reply, ServerFrame, WireError, WireErrorCode};
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug)]
pub enum FrameFault {
    Malformed,
    TooLarge,
    Io,
}

pub struct Framer {
    pending: Vec<u8>,
}

impl Framer {
    pub fn new() -> Self {
        Self {
            pending: Vec::new(),
        }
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
        loop {
            if let Some(line) = self.take_line(max)? {
                if line.is_empty() {
                    return Err(FrameFault::Malformed);
                }
                return serde_json::from_slice(&line)
                    .map(Some)
                    .map_err(|_| FrameFault::Malformed);
            }
            let mut tmp = [0u8; 8192];
            let n = reader.read(&mut tmp).await.map_err(|_| FrameFault::Io)?;
            if n == 0 {
                return if self.pending.is_empty() {
                    Ok(None)
                } else {
                    Err(FrameFault::Malformed)
                };
            }
            self.pending.extend_from_slice(&tmp[..n]);
            if self.over_cap(max) {
                return Err(FrameFault::TooLarge);
            }
        }
    }

    fn take_line(&mut self, max: usize) -> Result<Option<Vec<u8>>, FrameFault> {
        let Some(pos) = self.pending.iter().position(|b| *b == b'\n') else {
            return Ok(None);
        };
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

    fn over_cap(&self, max: usize) -> bool {
        if self.pending.len() <= max {
            return false;
        }
        match self.pending.iter().position(|b| *b == b'\n') {
            Some(pos) => pos > max,
            None => true,
        }
    }
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    frame: &impl Serialize,
) -> io::Result<()> {
    let mut bytes =
        serde_json::to_vec(frame).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await
}

/// Shrink a reply's body text until the frame fits. If it still does not fit,
/// replace that call's outcome with `ResultTooLarge` and keep the connection.
pub fn fit_reply(mut frame: ServerFrame, max: usize) -> ServerFrame {
    loop {
        let len = serde_json::to_vec(&frame)
            .map(|b| b.len())
            .unwrap_or(usize::MAX);
        if len <= max {
            return frame;
        }
        let ServerFrame::Reply(reply) = &mut frame else {
            return frame;
        };
        if !shrink_body(reply) {
            let id = reply.id;
            return ServerFrame::Reply(Reply {
                id,
                outcome: Outcome::Err {
                    error: WireError {
                        code: WireErrorCode::ResultTooLarge,
                        message: "Result is too large".into(),
                    },
                },
            });
        }
    }
}

fn shrink_body(reply: &mut Reply) -> bool {
    let Outcome::Ok { reply: value } = &mut reply.outcome else {
        return false;
    };
    let Some(body) = value.get_mut("body").filter(|body| body.is_object()) else {
        return false;
    };
    let Some(text) = body
        .get("text")
        .and_then(|t| t.as_str())
        .map(str::to_string)
    else {
        return false;
    };
    if text.is_empty() {
        return false;
    }
    let mut end = text.len() / 2;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let shortened = text[..end].to_string();
    // Unknown totals stay unknown even after multiple frame-size cuts.
    let total = body
        .get("total_bytes")
        .or_else(|| body.get("bytes"))
        .and_then(|v| v.as_u64());
    *body = serde_json::json!({
        "state": "truncated",
        "text": shortened,
        "shown_bytes": shortened.len() as u64,
        "total_bytes": total,
    });
    true
}

pub fn rejected(code: WireErrorCode, message: impl Into<String>) -> ServerFrame {
    ServerFrame::Rejected(handshaker_core::agent_wire::Rejected {
        error: WireError {
            code,
            message: message.into(),
        },
    })
}

pub fn err_reply(id: u64, code: WireErrorCode, message: impl Into<String>) -> ServerFrame {
    ServerFrame::Reply(Reply {
        id,
        outcome: Outcome::Err {
            error: WireError {
                code,
                message: message.into(),
            },
        },
    })
}

pub fn ok_reply(id: u64, reply: serde_json::Value) -> ServerFrame {
    ServerFrame::Reply(Reply {
        id,
        outcome: Outcome::Ok { reply },
    })
}
