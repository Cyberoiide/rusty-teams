//! Invented call history for `--demo`, as `demo_call_log` of app-state/src/call/history.rs.

use chrono::{DateTime, Duration, Utc};
use teams_core::{CallDirection, CallLogEntry, CallOutcome};

use super::ORGID_PREFIX;
use crate::demo::{JONAS, MARA, PRIYA};

/// The demo meeting chat of the chat list (chat_list/quick.rs).
const WEEKLY_MEETING: &str = "19:meeting_demo-weekly@thread.v2";

pub fn call_log(now: DateTime<Utc>) -> Vec<CallLogEntry> {
    use CallDirection::{Incoming, Outgoing};
    use CallOutcome::{Accepted, Missed};
    let entry = |id: &str,
                 minutes_ago: i64,
                 direction: CallDirection,
                 outcome: CallOutcome,
                 duration_seconds: Option<i64>,
                 peer: Option<(&str, &str)>,
                 thread_id: Option<&str>| CallLogEntry {
        call_id: id.to_owned(),
        started_at: now - Duration::minutes(minutes_ago),
        duration_seconds,
        direction,
        outcome,
        is_meeting: thread_id.is_some(),
        peer_id: peer.map(|(user_id, _)| format!("{ORGID_PREFIX}{user_id}")),
        peer_name: peer.map(|(_, name)| name.to_owned()),
        thread_id: thread_id.map(str::to_owned),
    };
    vec![
        entry("demo-call-1", 35, Incoming, Missed, None, Some(MARA), None),
        entry(
            "demo-call-2",
            190,
            Outgoing,
            Accepted,
            Some(252),
            Some(JONAS),
            None,
        ),
        entry(
            "demo-call-3",
            1500,
            Incoming,
            Accepted,
            Some(720),
            Some(PRIYA),
            None,
        ),
        entry(
            "demo-call-4",
            1620,
            Incoming,
            Accepted,
            Some(2280),
            None,
            Some(WEEKLY_MEETING),
        ),
        entry(
            "demo-call-5",
            4400,
            Incoming,
            Missed,
            None,
            Some(JONAS),
            None,
        ),
        entry(
            "demo-call-6",
            8200,
            Outgoing,
            Accepted,
            Some(95),
            Some(MARA),
            None,
        ),
        entry(
            "demo-call-7",
            11000,
            Incoming,
            Accepted,
            Some(3900),
            None,
            Some("19:meeting_demo-retro@thread.v2"),
        ),
    ]
}
