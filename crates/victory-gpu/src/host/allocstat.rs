//! Which allocation actually paid each synchronous D3D12 MakeResident wait.
//! The total includes texture heaps, staging, CPU buffers and UAV scratch.
//! A logical buffer satisfied by an existing pool makes no such call.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::panic::Location;
use std::sync::Mutex;

#[derive(Clone, Copy)]
struct Source {
    kind: &'static str, bytes: u64, caller: &'static Location<'static>,
}

thread_local! { static SOURCE: Cell<Option<Source>> = const { Cell::new(None) }; }

pub(super) struct Scope(Option<Option<Source>>);

#[track_caller]
pub(super) fn source(kind: &'static str, bytes: u64) -> Scope {
    if !crate::asked_for!("VICTORY_RESIDENCY_PROFILE") { return Scope(None); }
    enter(kind, bytes)
}

#[track_caller]
fn enter(kind: &'static str, bytes: u64) -> Scope {
    let active = Source { kind, bytes, caller: Location::caller() };
    Scope(Some(SOURCE.replace(Some(active))))
}

impl Drop for Scope {
    fn drop(&mut self) {
        if let Some(previous) = self.0 { SOURCE.set(previous); }
    }
}

#[derive(Clone, Copy, Default)]
struct Counts { calls: u64, failed: u64, bytes: u64, us: u64, longest: u64 }

type Key = (&'static str, &'static str, u32, u64);

#[derive(Default)]
struct Window { calls: u64, groups: BTreeMap<Key, Counts> }

#[track_caller]
pub(super) fn paid(us: u64, ok: bool) {
    if !crate::asked_for!("VICTORY_RESIDENCY_PROFILE") { return; }
    static WINDOW: Mutex<Window> = Mutex::new(Window { calls: 0, groups: BTreeMap::new() });
    let s = SOURCE.get().unwrap_or(Source { kind: "direct resource residency", bytes: 0, caller: Location::caller() });
    let upper_bytes = if s.bytes == 0 { 0 } else { s.bytes.checked_next_power_of_two().unwrap_or(u64::MAX) };
    let finished = {
        let mut window = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
        let counts = window.groups.entry((s.kind, s.caller.file(), s.caller.line(), upper_bytes)).or_default();
        counts.calls += 1;
        counts.failed += u64::from(!ok);
        counts.bytes += s.bytes;
        counts.us += us;
        counts.longest = counts.longest.max(us);
        window.calls += 1;
        if window.calls < 1024 { return; }
        std::mem::take(&mut *window)
    };
    for ((kind, file, line, upper_bytes), c) in finished.groups {
        tracing::info!(kind, file, line, upper_bytes, calls = c.calls, failed = c.failed, requested_bytes = c.bytes,
            total_us = c.us, max_us = c.longest, "MakeResident attribution per 1024 calls");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn make_buffer() -> Scope { enter("upload", 1024) }

    #[test]
    fn allocation_scopes_capture_the_outer_call_site_and_restore_nested_owners() {
        assert!(SOURCE.get().is_none());
        let line = line!() + 1;
        let outer = make_buffer();
        let owner = SOURCE.get().unwrap();
        assert_eq!((owner.kind, owner.bytes, owner.caller.line()), ("upload", 1024, line));
        {
            let _nested = enter("scratch", 512);
            assert_eq!(SOURCE.get().unwrap().kind, "scratch");
        }
        assert_eq!(SOURCE.get().unwrap().caller.line(), line);
        drop(outer);
        assert!(SOURCE.get().is_none());
    }
}
