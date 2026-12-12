use serde::{Deserialize, Serialize};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use zeroize::{Zeroize, Zeroizing};

use super::{
    display::{self, Lease},
    wait, PromptBridge,
};

const MAXIMUM_TEXT: usize = 32 * 1024;
const POLL: Duration = Duration::from_millis(300);
const REQUEST_TIME: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Cursor {
    local: Option<u32>,
    remote: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
    session_id: &'a str,
    sequence: Option<u32>,
    text: Option<&'a str>,
}

#[derive(Deserialize)]
struct Snapshot {
    sequence: u32,
    text: Option<String>,
    applied: bool,
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        self.text.zeroize();
    }
}

pub(super) fn sync(lease: &Lease<'_>, prompts: &PromptBridge<'_>, cancel: &AtomicBool) {
    let mut cursor = Cursor::default();
    while !cancel.load(Ordering::Acquire) {
        match poll(&mut cursor, lease, prompts, cancel) {
            Ok(true) => {}
            Ok(false) => break,
            Err(()) if cancel.load(Ordering::Acquire) => break,
            Err(()) => {}
        }
        if wait(cancel, POLL).is_err() {
            break;
        }
    }
}

fn poll(
    cursor: &mut Cursor,
    lease: &Lease<'_>,
    prompts: &PromptBridge<'_>,
    cancel: &AtomicBool,
) -> Result<bool, ()> {
    let deadline = Some(Instant::now() + REQUEST_TIME);
    let status = prompts
        .ask("clipboard", "", "", "", None, None, cancel, deadline)
        .map_err(|_| ())?;
    let Some(current) = status.sequence else {
        return Ok(true);
    };
    let previous = *cursor.local.get_or_insert(current);
    let mut non_text = false;
    let mut pending = None;
    if cursor.remote.is_some() && current != previous {
        let mut snapshot = prompts
            .ask(
                "clipboard",
                "",
                "",
                "",
                Some(previous),
                None,
                cancel,
                deadline,
            )
            .map_err(|_| ())?;
        let Some(sequence) = snapshot.sequence else {
            return Ok(true);
        };
        if let Some(text) = snapshot
            .text
            .take()
            .map(Zeroizing::new)
            .filter(|text| valid(text))
        {
            pending = Some((sequence, text));
        } else if sequence != previous {
            cursor.local = Some(sequence);
            non_text = true;
        }
    }
    let request = Request {
        session_id: &lease.id,
        sequence: cursor.remote,
        text: pending.as_ref().map(|(_, value)| value.as_str()),
    };
    let response = display::post(
        lease,
        "/v1/displays/clipboard",
        &request,
        MAXIMUM_TEXT * 6 + 256,
        Instant::now() + REQUEST_TIME,
        Some(cancel),
    )
    .map_err(|_| ())?;
    if response.status == 404 {
        return Ok(false);
    }
    if !matches!(response.status, 200..=299) {
        return Ok(true);
    }
    let body = Zeroizing::new(response.body);
    let received: Snapshot = display::parse(&body).map_err(|_| ())?;
    if received.text.as_ref().is_some_and(|text| !valid(text))
        || (received.applied && (pending.is_none() || received.text.is_some()))
    {
        return Err(());
    }
    if let Some((sequence, _)) = pending {
        if received.applied {
            cursor.local = Some(sequence);
        }
    } else if !non_text && cursor.remote.is_some_and(|last| last != received.sequence) {
        if let Some(text) = &received.text {
            let result = prompts
                .ask(
                    "clipboard",
                    "",
                    "",
                    "",
                    cursor.local,
                    Some(text),
                    cancel,
                    Some(Instant::now() + REQUEST_TIME),
                )
                .map_err(|_| ())?;
            let Some(sequence) = result.sequence else {
                return Ok(true);
            };
            if result.applied {
                cursor.local = Some(sequence);
            }
        }
    }
    cursor.remote = Some(received.sequence);
    Ok(true)
}

fn valid(text: &str) -> bool {
    !text.contains('\0') && text.encode_utf16().take(MAXIMUM_TEXT + 1).count() <= MAXIMUM_TEXT
}
