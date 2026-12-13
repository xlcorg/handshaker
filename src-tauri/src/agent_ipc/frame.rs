//! App-side reply shaping and error frames.

use handshaker_core::agent_wire::{Outcome, Reply, ServerFrame, WireError, WireErrorCode};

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
