use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use super::*;
use crate::Runtime;

/// A session that takes links with a scheme, and the links that it gets.
fn session(runtime: &Runtime, scheme: &str) -> (Waiter, Receiver<(String, Option<String>)>) {
    let (tell, links) = channel();
    let take = move |link: String, token| {
        if link.ends_with("bad") {
            return Err(Failure::new(FailureKind::InvalidRequest, "the app has no activity for this"));
        }
        tell.send((link, token)).unwrap();
        Ok(())
    };
    let wanted = Wanted { schemes: vec![scheme.into()], hosts: vec![] };
    (Waiter::new(&folder(runtime.data_folder()), wanted, Box::new(take)).unwrap(), links)
}

fn next(links: &Receiver<(String, Option<String>)>) -> String {
    links.recv_timeout(Duration::from_secs(10)).unwrap().0
}

#[test]
fn a_link_goes_to_the_app_that_opened_a_page_last() {
    let data = tempfile::tempdir().unwrap();
    let runtime = Runtime::in_folder(data.path()).unwrap();
    let refused = |link: &str| deliver(&runtime, link).unwrap_err();
    assert_eq!(refused("org.example:/1").kind, FailureKind::NotFound);
    assert_eq!(refused("no link").kind, FailureKind::InvalidRequest);

    let (mut first, to_first) = session(&runtime, "org.example");
    std::thread::sleep(Duration::from_millis(5));
    let (second, to_second) = session(&runtime, "org.example");
    std::thread::sleep(Duration::from_millis(5));
    let (_other, to_other) = session(&runtime, "other");
    deliver(&runtime, "org.example:/2?code=a%20b&c=ü").unwrap();
    assert_eq!(next(&to_second), "org.example:/2?code=a%20b&c=ü");

    std::thread::sleep(Duration::from_millis(5));
    first.renew().unwrap();
    deliver(&runtime, "ORG.example:/3").unwrap();
    assert_eq!(next(&to_first), "ORG.example:/3");

    drop(first);
    deliver(&runtime, "org.example:/4").unwrap();
    assert_eq!(next(&to_second), "org.example:/4");
    assert_eq!(refused("org.example:/bad").message, "the app has no activity for this");

    drop(second);
    assert_eq!(refused("org.example:/5").kind, FailureKind::NotFound);
    assert!(to_other.try_recv().is_err());
}

#[test]
fn a_session_that_died_gets_nothing_and_leaves_nothing() {
    let data = tempfile::tempdir().unwrap();
    let runtime = Runtime::in_folder(data.path()).unwrap();
    let (waiter, _links) = session(&runtime, "org.example");
    let dead = folder(data.path()).join("dead");
    std::fs::create_dir(&dead).unwrap();
    std::fs::copy(waiter.folder().join("ticket.json"), dead.join("ticket.json")).unwrap();
    std::fs::write(dead.join("lock"), "").unwrap();
    assert!(ticket::is_alive(waiter.folder()) && !ticket::is_alive(&dead));
    assert_eq!(ticket::all(&folder(data.path())).len(), 1);
    assert!(!dead.exists());
}
