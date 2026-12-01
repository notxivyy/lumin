//! The frame allocator gives its returned pages a queue token. At the next
//! allocation it checks that token and returns an exclusively owned record.
//! Observe the head submitted by each publisher and the actual token still
//! in that record on reuse. Other records in the return list may be shared
//! until the allocator takes its lock, so the observer never walks it.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicUsize, Ordering};
use victory_loader::callhook::{self, Before, Regs};

const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
const REUSE: [usize; 2] = [0x4e9b49c, 0x50b898c];
static RETURNS: OnceLock<[(usize, usize); 2]> = OnceLock::new();
static HEADS: OnceLock<Mutex<HashMap<usize, u64>>> = OnceLock::new();
static MATCHED: AtomicUsize = AtomicUsize::new(0);
struct Pool {
    at: usize,
    report: fn(usize, usize) -> bool,
    trace: bool,
}
static POOL: OnceLock<Pool> = OnceLock::new();
static SAMPLE_PAGE: OnceLock<usize> = OnceLock::new();

fn filled_range(base: usize, size: usize, stride: usize, offset: usize, len: usize) -> Option<(usize, usize)> {
    if base == 0 || stride == 0 || len == 0 || offset.checked_add(len)? > size {
        return None;
    }
    let start = base.checked_add(offset)?;
    start.checked_add(len)?;
    Some((start, start - offset % stride))
}

unsafe extern "C" fn filled(regs: *mut Regs) {
    let Some(pool) = POOL.get() else { return };
    // SAFETY: set up for these original five-argument calls during install.
    unsafe { report_fill(regs, pool) };
}

unsafe fn report_fill(regs: *const Regs, pool: &Pool) {
    // SAFETY: the verified CBV producer holds a live pool allocation.
    let (base, stride, size) = unsafe { pool_bounds(pool) };
    // SAFETY: the original five-argument Windows x64 call. The caller's
    // fifth argument follows the return address and four home slots.
    let (offset, len) = unsafe {
        ((*regs).r9 as u32 as usize, (&raw const (*regs).ret).add(5).read() as usize)
    };
    let Some((at, page)) = filled_range(base, size, stride, offset, len) else { return };
    let invalidated = (pool.report)(at, len);
    if pool.trace && *SAMPLE_PAGE.get_or_init(|| page) == page {
        static FILLS: AtomicUsize = AtomicUsize::new(0);
        let n = FILLS.fetch_add(1, Ordering::Relaxed) + 1;
        if n <= 4 || n.is_power_of_two() {
            tracing::info!(n, page = format_args!("{page:#x}"), address = format_args!("{at:#x}"), len, invalidated,
                "frame buffer fill returned before its constant buffer was bound");
        }
    }
}

/// At +0x4e51b03 the producer's writer has returned. The following raw
/// SRV binder takes the CPU pointer in r8 and the byte count in r9. It
/// translates the pointer to the GPU alias itself, so observe it before
/// the call. The pointer can be handed back to the caller for later edits.
unsafe extern "C" fn srv_filled(regs: *mut Regs) {
    let Some(pool) = POOL.get() else { return };
    // SAFETY: installed only at this verified call, with its live pool.
    unsafe { report_srv_fill(&*regs, pool) };
}

unsafe fn pool_bounds(pool: &Pool) -> (usize, usize, usize) {
    // SAFETY: the verified caller holds a live allocation; the base, stride
    // and size are fixed until the pool's users have finished with it.
    unsafe { (*(pool.at as *const usize), *((pool.at + 20) as *const u32) as usize, *((pool.at + 24) as *const usize)) }
}

unsafe fn report_srv_fill(regs: &Regs, pool: &Pool) {
    // SAFETY: the SRV producer allocated its destination from this pool.
    let (base, stride, size) = unsafe { pool_bounds(pool) };
    let len = regs.r9 as usize;
    let Some(offset) = (regs.r8 as usize).checked_sub(base) else { return };
    let Some((at, _)) = filled_range(base, size, stride, offset, len) else { return };
    let invalidated = (pool.report)(at, len);
    if pool.trace {
        static FILLS: AtomicUsize = AtomicUsize::new(0);
        static HITS: AtomicUsize = AtomicUsize::new(0);
        if invalidated { HITS.fetch_add(1, Ordering::Relaxed); }
        let n = FILLS.fetch_add(1, Ordering::Relaxed) + 1;
        if n <= 4 || n.is_power_of_two() {
            tracing::info!(n, cache_overlaps = HITS.load(Ordering::Relaxed), len, "frame buffer writer finished before its raw SRV was bound");
        }
    }
}

unsafe extern "C" fn publishing(regs: *mut Regs) {
    // SAFETY: saved register frame of the original four-argument call.
    let regs = unsafe { &*regs };
    if regs.r8 != 0 {
        HEADS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
            .insert(regs.r8 as usize, regs.r9);
    }
}

unsafe extern "C" fn acquiring<const SITE: usize>(regs: *mut Regs) {
    if let Some(entries) = RETURNS.get() {
        // SAFETY: the call thunk owns this return slot until it resumes.
        unsafe { (*regs).ret = entries[SITE].0 as u64 };
    }
}

unsafe extern "C" fn acquired<const SITE: usize>(record: u64, ret: *mut u64) {
    // Installed only after RETURNS is set. Each original call has a fixed
    // return address, also when another thread enters the same call.
    let Some(entries) = RETURNS.get() else { std::process::abort() };
    // SAFETY: the return thunk reserves this slot for the original address.
    unsafe { *ret = entries[SITE].1 as u64 };
    if record == 0 { return; }
    // SAFETY: a non-null record just returned to its sole owner.
    // The caller has not resumed. The backing and prior token are adjacent
    // aligned words in the verified build's 88-byte page record.
    let words = record as *const u64;
    let (backing, token) = unsafe { (*words.add(2), *words.add(3)) };
    if SAMPLE_PAGE.get() == Some(&(backing as usize)) && token < u64::MAX - 1 {
        static REUSES: AtomicUsize = AtomicUsize::new(0);
        let n = REUSES.fetch_add(1, Ordering::Relaxed) + 1;
        if n <= 4 || n.is_power_of_two() {
            tracing::info!(n, page = format_args!("{backing:#x}"), token = format_args!("{token:#018x}"),
                "sampled CPU-written frame page passed the allocator's reuse check");
        }
    }
    let Some(heads) = HEADS.get() else { return };
    let Some(candidate) = heads.lock().unwrap_or_else(|e| e.into_inner()).remove(&(record as usize)) else { return };
    if token != candidate || token >= u64::MAX - 1 {
        return;
    }
    let count = MATCHED.fetch_add(1, Ordering::Relaxed) + 1;
    if count <= 4 || count.is_power_of_two() {
        tracing::info!(count, page = format_args!("{backing:#x}"), token = format_args!("{token:#018x}"),
            "frame page reclaimed with its submitted retirement token");
    }
}

/// Installs observers only on the identified original build. The caller
/// propagates any failure before starting title threads.
///
/// # Safety
/// The identified image is mapped at `base` for `size` bytes and no title
/// code may run until this succeeds.
pub unsafe fn install(build: Option<&crate::KnownBuild>, base: usize, size: usize, report: fn(usize, usize) -> bool, trace: bool, cbv: bool, srv: bool) -> Result<(), String> {
    if build.is_none_or(|b| b.blake3 != BUILD) {
        return Err("unknown frame allocator build".into());
    }
    const POOL_RVA: usize = 0x75df1b8;
    if POOL_RVA + 32 > size { return Err("frame pool outside image".into()); }
    let fills: &[(usize, usize, Before)] = if cbv { &[
        (0x37918, 0x4da8e70, filled), (0x248d738, 0x4da8e70, filled),
    ] } else { &[] };
    let srv_fill: &[(usize, usize, Before)] = if srv { &[(0x4e51b03, 0x4d9dce0, srv_filled)] } else { &[] };
    let observer: &[(usize, usize, Before)] = if trace { &[
        (0x2a4478, 0x24749d0, publishing), (0x607680, 0x24749d0, publishing),
        (0x1f61d8, 0x1f75eb0, publishing),
        (REUSE[0], 0x5c280, acquiring::<0>), (REUSE[1], 0x5c280, acquiring::<1>),
    ] } else { &[] };
    let calls = fills.iter().chain(srv_fill).chain(observer);
    for &(site, target, _) in calls.clone() {
        if site + 5 > size || target >= size {
            return Err("frame allocator call outside image".into());
        }
        // SAFETY: both offsets are in the mapped, identified executable.
        let code = unsafe { std::slice::from_raw_parts((base + site) as *const u8, 5) };
        if !callhook::is_call_to(code, base + site, base + target) {
            return Err(format!("frame allocator call differs at {site:#x}"));
        }
    }
    if trace {
        let returns = [
            (callhook::after_stub(acquired::<0>).map_err(|e| e.to_string())?, base + REUSE[0] + 5),
            (callhook::after_stub(acquired::<1>).map_err(|e| e.to_string())?, base + REUSE[1] + 5),
        ];
        RETURNS.set(returns).map_err(|_| "frame page observer already installed")?;
    }
    POOL.set(Pool { at: base + POOL_RVA, report, trace }).map_err(|_| "frame buffer observer already installed")?;
    for &(site, target, observer) in calls {
        // SAFETY: every call was checked before the first redirect.
        unsafe { callhook::redirect_call(base + site, base + target, observer) }.map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Pool, Regs, filled_range, report_fill, report_srv_fill};

    #[test]
    fn reported_writes_use_the_cpu_base_and_stay_inside_the_pool() {
        let base = 0x1_2345_6000;
        assert_eq!(filled_range(base, 2048, 512, 520, 32), Some((base + 520, base + 512)));
        assert_eq!(filled_range(base, 2048, 512, 2040, 9), None);
        assert_eq!(filled_range(base, 2048, 512, 8, 0), None);
        assert_eq!(filled_range(usize::MAX - 8, 16, 8, 4, 8), None);
    }

    #[test]
    fn raw_srv_observes_the_cpu_pointer_and_exact_length_after_the_writer_returns() {
        let table: [u64; 4] = [0x1_2345_6000, 0, (512u64 << 32) | 4, 2048];
        let pool = Pool { at: table.as_ptr() as usize, trace: false, report: |at, len| {
            assert_eq!((at, len), (0x1_2345_6208, 29));
            true
        } };
        let mut regs = Regs { r11: 0, r10: 0, r9: 29, r8: 0x1_2345_6208, rdx: 0, rcx: 0, rax: 0, flags: 0, ret: 0 };
        // SAFETY: the synthetic pool and saved registers live through the call.
        unsafe { report_srv_fill(&regs, &pool) };
        let invalid = Pool { report: |_, _| panic!("unrelated address or out-of-range length"), ..pool };
        for (addr, len) in [(0x1_2345_5fff, 2), (0x1_2345_67ff, 2), (0x1_2345_6208, 0), (0x1_2345_6208, u64::MAX)] {
            regs.r8 = addr;
            regs.r9 = len;
            // SAFETY: no observed address is dereferenced; the pool header is live.
            unsafe { report_srv_fill(&regs, &invalid) };
        }
    }

    #[test]
    fn a_five_argument_bind_reports_the_completed_byte_range() {
        #[repr(C)]
        struct Stack {
            regs: Regs,
            home: [u64; 4],
            bytes: u64,
        }
        let mut stack = Stack {
            regs: Regs { r11: 0, r10: 0, r9: 520, r8: 0xf0000000, rdx: 0, rcx: 0, rax: 0, flags: 0, ret: 0 },
            home: [u64::MAX; 4],
            bytes: 32,
        };
        let table: [u64; 4] = [0x1_2345_6000, 0, (512u64 << 32) | 4, 2048];
        let pool = Pool {
            at: table.as_ptr() as usize,
            trace: false,
            report: |address, len| {
                assert_eq!((address, len), (0x1_2345_6208, 32));
                true
            },
        };
        // SAFETY: the synthetic pool header and complete call frame live
        // until both observations return.
        unsafe { report_fill(&raw const stack.regs, &pool) };
        stack.bytes = 2048;
        let invalid = Pool { at: pool.at, report: |_, _| panic!("write past the end of the pool"), trace: false };
        // SAFETY: same frame and header. This length must be refused.
        unsafe { report_fill(&raw const stack.regs, &invalid) };
    }
}
