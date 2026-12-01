//! GPU timestamps immediately around a selected compute command. The bind meter
//! also includes intervening barriers and clears. For indirect execution the
//! scratch record produced by the clamp and the GPU count determine the work;
//! the title's CPU-side argument memory can still hold an older packet.

use std::sync::{Mutex, OnceLock};
use windows::Win32::Graphics::Direct3D12::*;
use crate::host::HostList;

const PAIRS: u32 = 16384;
const ARG_BYTES: u64 = 8 << 20;
const TIME_BYTES: u64 = PAIRS as u64 * 16;

struct Settings { hashes: Vec<String>, first_frame: u64 }

fn settings() -> &'static Settings {
    static SETTINGS: OnceLock<Settings> = OnceLock::new();
    SETTINGS.get_or_init(|| Settings {
        hashes: crate::hot::var("VICTORY_DISPATCH_PROBE").unwrap_or_default()
            .split(',').map(str::trim).filter(|s| (4..=16).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_hexdigit()))
            .map(str::to_ascii_lowercase).collect(),
        first_frame: crate::hot::var("VICTORY_DISPATCH_PROBE_FIRST_FRAME")
            .and_then(|s| s.parse().ok()).unwrap_or(0),
    })
}

pub(crate) fn selected(p: &crate::pipeline::host::HostPipeline) -> Option<&str> {
    let settings = settings();
    if settings.hashes.is_empty() || crate::frame::current() < settings.first_frame { return None; }
    let hash = &p.stages.first()?.shader.hash;
    settings.hashes.iter().any(|prefix| hash.starts_with(prefix)).then_some(hash.as_str())
}

pub(crate) enum Args<'a> {
    Direct([u32; 3]),
    Indirect {
        buffer: &'a ID3D12Resource, at: u64, step: u32, max: u32,
        counter: Option<(&'a ID3D12Resource, u64)>,
    },
}

enum Read {
    Direct([u32; 3]),
    Indirect { at: usize, step: usize, max: u32, counted: bool },
}

struct Sample { pair: u32, frame: u64, hash: String, read: Read }

#[derive(Default)]
struct Pending { next: u32, bytes: u64, full: bool, submitted: Vec<Sample> }

struct Probe {
    heap: ID3D12QueryHeap, back: ID3D12Resource, mapped: usize, frequency: u64, pending: Mutex<Pending>,
}

static PROBE: OnceLock<Option<Probe>> = OnceLock::new();

fn make() -> Option<Probe> {
    let host = crate::host::host()?;
    let frequency = host.timestamp_frequency();
    if frequency == 0 { return None; }
    let back = host.read_back_buffer(TIME_BYTES + ARG_BYTES)?;
    let mut heap = None;
    let mut mapped = std::ptr::null_mut();
    // SAFETY: the heap holds two timestamps per sample. The dedicated mapping
    // stays alive for the process; a range is reserved only once in a run.
    unsafe {
        host.device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC {
            Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: PAIRS * 2, NodeMask: 0,
        }, &mut heap).ok()?;
        back.Map(0, None, Some(&mut mapped)).ok()?;
        if mapped.is_null() { return None; }
        std::ptr::write_bytes(mapped.cast::<u8>(), 0, TIME_BYTES as usize);
    }
    Some(Probe { heap: heap?, back, mapped: mapped as usize, frequency, pending: Mutex::default() })
}

pub(crate) struct Started { probe: &'static Probe, sample: Sample }

fn arg_bytes(step: u32, max: u32) -> Option<u64> {
    if step < 12 { return None; }
    Some(if max == 0 { 0 } else { u64::from(max - 1) * u64::from(step) + 12 })
}

pub(crate) fn begin(list: &HostList, hash: &str, args: Args<'_>) -> Option<Started> {
    let probe = PROBE.get_or_init(make).as_ref()?;
    let size = match args {
        Args::Direct(_) => 0,
        Args::Indirect { step, max, .. } => arg_bytes(step, max)?.checked_add(8)?,
    };
    let (pair, offset) = {
        let mut p = probe.pending.lock().unwrap_or_else(|e| e.into_inner());
        let Some(end) = p.bytes.checked_add(size) else { return None };
        if p.next >= PAIRS || end > ARG_BYTES {
            if !p.full { tracing::warn!("dispatch probe storage exhausted; subsequent samples may be omitted"); }
            p.full = true;
            return None;
        }
        let result = (p.next, TIME_BYTES + p.bytes);
        p.next += 1;
        p.bytes = end.next_multiple_of(8);
        result
    };
    let read = match args {
        Args::Direct(groups) => Read::Direct(groups),
        Args::Indirect { buffer, at, step, max, counter } => {
            // SAFETY: the clamped scratch is in INDIRECT_ARGUMENT at this
            // point. Restore it exactly. The CPU-visible shadow used by the
            // count is a read-only source as in indirect::bound.
            unsafe {
                if size > 8 {
                    let barrier = crate::host::transition(buffer, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT, D3D12_RESOURCE_STATE_COPY_SOURCE);
                    list.list.ResourceBarrier(&[barrier]);
                    list.list.CopyBufferRegion(&probe.back, offset + 8, buffer, at, size - 8);
                    let barrier = crate::host::transition(buffer, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT);
                    list.list.ResourceBarrier(&[barrier]);
                }
                if let Some((count, from)) = counter {
                    list.list.CopyBufferRegion(&probe.back, offset, count, from, 4);
                }
            }
            Read::Indirect { at: offset as usize, step: step as usize, max, counted: counter.is_some() }
        }
    };
    // SAFETY: one reserved query immediately before the selected command.
    unsafe { list.list.EndQuery(&probe.heap, D3D12_QUERY_TYPE_TIMESTAMP, pair * 2) };
    Some(Started { probe, sample: Sample { pair, frame: crate::frame::current(), hash: hash.to_owned(), read } })
}

impl Started {
    pub(crate) fn end(self, list: &HostList) {
        let pair = self.sample.pair;
        // SAFETY: these are the two timestamps reserved for this command.
        // Resolve follows any argument snapshots and the dispatch itself.
        unsafe {
            list.list.EndQuery(&self.probe.heap, D3D12_QUERY_TYPE_TIMESTAMP, pair * 2 + 1);
            list.list.ResolveQueryData(&self.probe.heap, D3D12_QUERY_TYPE_TIMESTAMP, pair * 2, 2, &self.probe.back, u64::from(pair) * 16);
        }
        let sample = Mutex::new(Some(self.sample));
        list.defer_host(move || {
            if let Some(sample) = sample.lock().unwrap_or_else(|e| e.into_inner()).take() {
                self.probe.pending.lock().unwrap_or_else(|e| e.into_inner()).submitted.push(sample);
            }
        });
    }
}

pub(super) fn collect() {
    let Some(Some(probe)) = PROBE.get() else { return };
    let mut p = probe.pending.lock().unwrap_or_else(|e| e.into_inner());
    p.submitted.retain(|sample| {
        let pair = sample.pair as usize;
        // SAFETY: initialized once to zero; only this command's GPU resolve
        // writes the pair. Both endpoints must have arrived before decoding.
        let (a, b) = unsafe {
            let t = (probe.mapped as *const u64).add(2 * pair);
            (t.read_volatile(), t.add(1).read_volatile())
        };
        if a == 0 || b < a { return true; }
        let us = (b - a) as f64 * 1e6 / probe.frequency as f64;
        match sample.read {
            Read::Direct(groups) => tracing::info!(hash = sample.hash, frame = sample.frame, gpu_us = us, ?groups, "dispatch probe: direct"),
            Read::Indirect { at, step, max, counted } => {
                // SAFETY: the query resolved after the snapshots. Every row
                // and the optional count fit the reserved range at this stride.
                let base = (probe.mapped + at) as *const u8;
                let n = if counted { unsafe { base.cast::<u32>().read_volatile() }.min(max) } else { max };
                let mut histogram = std::collections::BTreeMap::new();
                for i in 0..n as usize {
                    // SAFETY: indirect records and stride are DWORD aligned.
                    let groups = unsafe { base.add(8 + i * step).cast::<[u32; 3]>().read_volatile() };
                    *histogram.entry(groups).or_insert(0u32) += 1;
                }
                tracing::info!(hash = sample.hash, frame = sample.frame, gpu_us = us, max_records = max, executed_records = n, ?histogram, "dispatch probe: indirect post-clamp groups");
            }
        }
        false
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indirect_snapshots_end_at_the_last_group_count() {
        assert_eq!(arg_bytes(12, 0), Some(0));
        assert_eq!(arg_bytes(24, 3), Some(60));
        assert_eq!(arg_bytes(4, 1), None);
        assert_eq!(arg_bytes(u32::MAX, 2), Some(u64::from(u32::MAX) + 12));
    }

    #[test]
    fn card_resolves_dispatch_endpoints_and_padded_post_clamp_records() {
        use windows::core::s;
        let Some(host) = crate::host::host() else { return };
        let code = crate::host::compile(r#"[RootSignature("")] [numthreads(1,1,1)] void main() {}"#, s!("main"), s!("cs_5_1")).unwrap();
        let list = host.new_list().unwrap();
        let stride = 16;
        let desc = D3D12_INDIRECT_ARGUMENT_DESC { Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, ..Default::default() };
        let sig = D3D12_COMMAND_SIGNATURE_DESC { ByteStride: stride, NumArgumentDescs: 1, pArgumentDescs: &desc, ..Default::default() };
        let (upload, ptr) = host.upload_buffer(48).unwrap();
        let args = host.uav_buffer(48).unwrap();
        let words = [3u32, 2, 1, u32::MAX, 1, 0, 3, 0, 9, 6, 2, 2];
        let max = 3;
        // SAFETY: the empty compute shader has its own empty root signature.
        // The upload and scratch buffers hold three records, with a count at
        // byte 44 in the upload's last padding word. All objects live to completion.
        unsafe {
            let root: ID3D12RootSignature = host.device.CreateRootSignature(0, &code).unwrap();
            let pso: ID3D12PipelineState = host.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            }).unwrap();
            let mut signature: Option<ID3D12CommandSignature> = None;
            host.device.CreateCommandSignature(&sig, None::<&ID3D12RootSignature>, &mut signature).unwrap();
            let signature = signature.unwrap();
            ptr.cast::<u32>().copy_from_nonoverlapping(words.as_ptr(), words.len());
            list.list.CopyBufferRegion(&args, 0, &upload, 0, 48);
            list.list.ResourceBarrier(&[crate::host::transition(&args, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT)]);
            list.list.SetComputeRootSignature(&root);
            list.list.SetPipelineState(&pso);
            let direct = begin(&list, "synthetic-direct", Args::Direct([1, 2, 3])).unwrap();
            let first = direct.sample.pair;
            list.list.Dispatch(1, 2, 3);
            direct.end(&list);
            let indirect = begin(&list, "synthetic-indirect", Args::Indirect {
                buffer: &args, at: 0, step: stride, max, counter: Some((&upload, 44)),
            }).unwrap();
            let second = indirect.sample.pair;
            let Read::Indirect { at, .. } = indirect.sample.read else { unreachable!() };
            let base = indirect.probe.mapped;
            list.list.ExecuteIndirect(&signature, max, &args, 0, &upload, 44);
            indirect.end(&list);
            list.close();
            host.execute(&[&list]);
            for pair in [first, second] {
                let t = (base as *const u64).add(pair as usize * 2);
                assert!(t.read_volatile() > 0 && t.add(1).read_volatile() >= t.read_volatile());
            }
            let snapshot = (base + at) as *const u32;
            assert_eq!(snapshot.read_volatile(), 2);
            assert_eq!(snapshot.add(2).cast::<[u32; 3]>().read_volatile(), [3, 2, 1]);
            assert_eq!(snapshot.add(6).cast::<[u32; 3]>().read_volatile(), [1, 0, 3]);
            println!("D3D12 resolved both exact dispatch intervals and the two counted GPU records");
        }
    }
}
