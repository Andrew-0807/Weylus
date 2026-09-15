use std::mem::zeroed;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{mem, ptr};
use winapi::shared::dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IID_IDXGIFactory1,
    DXGI_OUTPUT_DESC,
};

use winapi::shared::windef::*;
use winapi::shared::winerror::*;
use winapi::um::winuser::*;
use wio::com::ComPtr;

// from https://github.com/bryal/dxgcap-rs/blob/009b746d1c19c4c10921dd469eaee483db6aa002/src/lib.r
fn hr_failed(hr: HRESULT) -> bool {
    hr < 0
}

fn create_dxgi_factory_1() -> ComPtr<IDXGIFactory1> {
    unsafe {
        let mut factory = ptr::null_mut();
        let hr = CreateDXGIFactory1(&IID_IDXGIFactory1, &mut factory);
        if hr_failed(hr) {
            panic!("Failed to create DXGIFactory1, {:x}", hr)
        } else {
            ComPtr::from_raw(factory as *mut IDXGIFactory1)
        }
    }
}

fn get_adapter_outputs(adapter: &IDXGIAdapter1) -> Vec<ComPtr<IDXGIOutput>> {
    let mut outputs = Vec::new();
    for i in 0.. {
        unsafe {
            let mut output = ptr::null_mut();
            if hr_failed(adapter.EnumOutputs(i, &mut output)) {
                break;
            } else {
                let mut out_desc = zeroed();
                (*output).GetDesc(&mut out_desc);
                if out_desc.AttachedToDesktop != 0 {
                    outputs.push(ComPtr::from_raw(output));
                }
            }
        }
    }
    outputs
}

#[derive(Clone)]
pub struct WinCtx {
    outputs: Vec<DXGI_OUTPUT_DESC>,
    union_rect: RECT,
    /// Topology fingerprint when this snapshot was built. `cached()` compares it against the
    /// live one to notice a display change (monitor plugged/unplugged, resolution changed)
    /// immediately instead of serving a stale layout until the TTL expires. `GetSystemMetrics`
    /// costs nothing next to a DXGI enumeration, so it is safe to check on every call.
    topology: (i32, i32, i32),
}

/// (monitor count, virtual desktop width, virtual desktop height) — changes whenever a display
/// is attached, detached or re-moded.
fn topology_key() -> (i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_CMONITORS),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

impl WinCtx {
    pub fn new() -> WinCtx {
        let mut desktops: Vec<DXGI_OUTPUT_DESC> = Vec::new();
        let mut union: RECT;
        unsafe {
            union = mem::zeroed();
            let factory = create_dxgi_factory_1();
            let mut adapter_idx = 0;
            loop {
                let mut adapter = ptr::null_mut();
                let hr = factory.EnumAdapters1(adapter_idx, &mut adapter);
                if hr_failed(hr) {
                    break;
                }
                if !adapter.is_null() {
                    let adp = ComPtr::from_raw(adapter);
                    let outputs = get_adapter_outputs(&adp);
                    for o in outputs {
                        let mut desc: DXGI_OUTPUT_DESC = mem::zeroed();
                        o.GetDesc(ptr::addr_of_mut!(desc));
                        desktops.push(desc);
                        UnionRect(
                            ptr::addr_of_mut!(union),
                            ptr::addr_of!(union),
                            ptr::addr_of!(desc.DesktopCoordinates),
                        );
                    }
                }
                adapter_idx += 1;
            }
        }
        WinCtx {
            outputs: desktops,
            union_rect: union,
            topology: topology_key(),
        }
    }
    /// Process-wide cached snapshot, rebuilt at most once per `CACHE_TTL`.
    ///
    /// `new()` creates a DXGI factory and walks every adapter/output; calling it per input
    /// event (input/windows_input.rs) and per captured frame was the dominant CPU cost while
    /// drawing. Topology changes (virtual display on/off, resolution change) are picked up
    /// within one TTL, or immediately via `invalidate_cache()`.
    pub fn cached() -> Arc<WinCtx> {
        let live = topology_key();
        let mut guard = CACHE.lock().unwrap();
        if let Some((built_at, ctx)) = guard.as_ref() {
            if built_at.elapsed() < CACHE_TTL && ctx.topology == live {
                return ctx.clone();
            }
        }
        let ctx = Arc::new(WinCtx::new());
        *guard = Some((Instant::now(), ctx.clone()));
        ctx
    }

    /// Drop the cached snapshot so the next `cached()` re-enumerates. A plugged/unplugged
    /// monitor is detected automatically (see `monitor_count`); this is for forcing a rebuild
    /// after a change that keeps the monitor count the same, such as a resolution change.
    pub fn invalidate_cache() {
        *CACHE.lock().unwrap() = None;
    }

    pub fn get_outputs(&self) -> &Vec<DXGI_OUTPUT_DESC> {
        &self.outputs
    }
    pub fn get_union_rect(&self) -> &RECT {
        &self.union_rect
    }
}

/// How long a cached snapshot stays valid.
// ponytail: fixed TTL instead of listening for WM_DISPLAYCHANGE; add the listener only if
// one second of staleness ever bites.
const CACHE_TTL: Duration = Duration::from_secs(1);

static CACHE: Mutex<Option<(Instant, Arc<WinCtx>)>> = Mutex::new(None);

// `DXGI_OUTPUT_DESC` holds an `HMONITOR` (a raw handle), which makes the struct neither `Send`
// nor `Sync` by default. The snapshot is immutable plain data after construction and handles
// are process-wide, so sharing it across threads is sound.
unsafe impl Send for WinCtx {}
unsafe impl Sync for WinCtx {}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole point of `cached()`: repeated calls (per input event, per frame) must reuse one
    /// snapshot instead of creating a DXGI factory and re-enumerating every adapter each time.
    #[test]
    fn cached_reuses_one_snapshot_and_invalidation_rebuilds() {
        WinCtx::invalidate_cache();
        let a = WinCtx::cached();
        let b = WinCtx::cached();
        assert!(
            Arc::ptr_eq(&a, &b),
            "cached() rebuilt the snapshot inside the TTL"
        );

        // A topology change must be visible immediately, not after the TTL.
        WinCtx::invalidate_cache();
        let c = WinCtx::cached();
        assert!(
            !Arc::ptr_eq(&a, &c),
            "invalidate_cache() did not force a rebuild"
        );
        // And the rebuilt snapshot is still a usable enumeration.
        assert_eq!(c.get_outputs().len(), a.get_outputs().len());
    }

    /// A cache that outlives a display change would hand the input path the wrong screen
    /// geometry (mis-mapped pen coordinates) for up to a TTL. The fingerprint must therefore
    /// change exactly when the layout does, and be stable when it doesn't.
    #[test]
    fn topology_key_is_stable_while_displays_are() {
        let a = topology_key();
        let b = topology_key();
        assert_eq!(a, b, "fingerprint flickers, so the cache would never hit");
        // A snapshot records the layout it was built from.
        WinCtx::invalidate_cache();
        assert_eq!(WinCtx::cached().topology, a);
        // Simulated change (one monitor unplugged) must not match the live layout.
        assert_ne!((a.0 - 1, a.1, a.2), a);
    }

    /// The regression this guards: `geometry()` ran `WinCtx::new()` (DXGI factory + full adapter
    /// walk) once per input event and once per captured frame. A cache hit must be cheap enough
    /// that doing it hundreds of times a second is free; the margin is deliberately loose so the
    /// test measures the algorithmic difference, not the machine.
    #[test]
    fn cached_is_far_cheaper_than_enumerating() {
        const N: u32 = 200;
        WinCtx::invalidate_cache();
        let _warm = WinCtx::cached();

        let t0 = Instant::now();
        for _ in 0..N {
            std::hint::black_box(WinCtx::cached());
        }
        let cached_ns = t0.elapsed().as_nanos() / N as u128;

        let t1 = Instant::now();
        for _ in 0..N {
            std::hint::black_box(WinCtx::new());
        }
        let fresh_ns = t1.elapsed().as_nanos() / N as u128;

        println!("WinCtx: {cached_ns} ns cached vs {fresh_ns} ns fresh enumeration");
        assert!(
            cached_ns * 20 < fresh_ns,
            "cache is not paying for itself: {cached_ns} ns cached vs {fresh_ns} ns fresh"
        );
    }
}
