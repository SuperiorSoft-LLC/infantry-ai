// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! INFANTRY-MAIL-1: mail held in a session's queue goes out before mail delivered later. A mail handed over at the
//! moment a turn ended used to start the next turn itself, in front of every older mail still waiting in that queue, and
//! did so again at each turn end: the oldest instructions came last.
use infantry_daemon::harness::stub::Stub;
use infantry_daemon::sessions::{Config, Daemon, NewOpts};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
fn mail_delivered_later_never_overtakes_mail_already_waiting() {
    let d = tempfile::tempdir().unwrap();
    // One thread that only runs inside block_on, so the queue's own drain waits until the test lets it run.
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let _g = rt.enter();
    let dm = Daemon::new(Arc::new(Stub { start_ms: 50, line_ms: 5 }), Config::new(d.path().to_path_buf(), d.path().to_path_buf())).unwrap();
    let s = dm.launch(NewOpts::default()).unwrap();
    dm.pause_turns(true);
    dm.deliver(&s, "first").unwrap();
    dm.deliver(&s, "second").unwrap();
    dm.pause_turns(false);
    // The session is at rest, the drain is due but has not run yet: the third mail arrives now.
    dm.deliver(&s, "third").unwrap();
    let waiting = |dm: &Arc<Daemon>| dm.record(&s).unwrap().queued.into_iter().map(|q| q.text).collect::<Vec<_>>();
    assert_eq!(waiting(&dm), ["first", "second", "third"], "the third joins behind the two that wait");

    let mut seen = vec![waiting(&dm)];
    rt.block_on(async {
        let end = Instant::now() + Duration::from_secs(20);
        while !waiting(&dm).is_empty() {
            assert!(Instant::now() < end, "still waiting: {:?}", waiting(&dm));
            let now = waiting(&dm);
            if seen.last() != Some(&now) {
                seen.push(now);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    assert_eq!(seen, [vec!["first", "second", "third"], vec!["second", "third"], vec!["third"]], "one by one, oldest first");
}
