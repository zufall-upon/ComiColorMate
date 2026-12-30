use windows::core::Interface;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIFactory1, IDXGIFactory6,
    DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_GPU_PREFERENCE_MINIMUM_POWER,
};

pub const AUTO: &str = "auto";
pub const CPU: &str = "cpu";
/// Menu name of "Auto". Translated in i18n.rs.
pub const AUTO_NAME: &str = "自動（内蔵GPU優先 → CPU）";

#[derive(Clone)]
pub struct Choice {
    pub key: String,
    pub name: String,
}

struct Adapter {
    index: i32,
    luid: u64,
    choice: Choice,
    handle: IDXGIAdapter,
    /// Old Intel UHD / HD Graphics: "Auto" passes them over (they can still be chosen by name).
    weak: bool,
    /// Built-in GPUs known by name, for the screen capture (window_wgc.rs).
    integrated: bool,
}

fn adapters() -> Vec<Adapter> {
    let mut result = Vec::new();
    let Ok(factory): Result<IDXGIFactory1, _> = (unsafe { CreateDXGIFactory1() }) else {
        return result;
    };
    for i in 0..32 {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(i) }) else {
            break;
        };
        let Ok(d) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        let Ok(handle) = adapter.cast() else { continue };
        let end = d
            .Description
            .iter()
            .position(|&v| v == 0)
            .unwrap_or(d.Description.len());
        let name = String::from_utf16_lossy(&d.Description[..end]);
        let lower = name.to_lowercase();
        let weak = d.VendorId == 0x8086
            && ["uhd graphics", "hd graphics"].iter().any(|s| lower.contains(s));
        let integrated = d.VendorId == 0x1002
            && [
                "780m", "760m", "680m", "660m", "890m", "880m", "860m", "840m",
            ]
            .iter()
            .any(|s| lower.contains(s))
            || d.VendorId == 0x8086
                && ["uhd", "iris", "hd graphics"]
                    .iter()
                    .any(|s| lower.contains(s));
        // PCI identity survives reordering of the DXGI adapter list.
        let base = format!(
            "pci-{:04x}-{:04x}-{:08x}-",
            d.VendorId, d.DeviceId, d.SubSysId
        );
        let ordinal = result
            .iter()
            .filter(|a: &&Adapter| a.choice.key.starts_with(&base))
            .count();
        let choice = Choice {
            key: format!("{base}{ordinal}"),
            name,
        };
        result.push(Adapter {
            index: i as i32,
            luid: (u64::from(d.AdapterLuid.HighPart as u32) << 32)
                | u64::from(d.AdapterLuid.LowPart),
            choice,
            handle,
            weak,
            integrated,
        });
    }
    result
}

pub fn choices() -> Vec<Choice> {
    let cpu = Choice {
        key: CPU.into(),
        name: "CPU".into(),
    };
    if std::env::var_os("COMICOLORMATE_CPU_ONLY").is_some() {
        return vec![cpu];
    }
    let mut choices = vec![
        Choice {
            key: AUTO.into(),
            name: AUTO_NAME.into(),
        },
        cpu,
    ];
    choices.extend(adapters().into_iter().map(|a| a.choice));
    choices
}

fn selected_adapter(key: &str) -> Option<Adapter> {
    if key == CPU || std::env::var_os("COMICOLORMATE_CPU_ONLY").is_some() {
        return None;
    }
    let list = adapters();
    if key != AUTO {
        return list.into_iter().find(|a| a.choice.key == key);
    }
    // "Auto": Windows' own lowest-power order puts a built-in GPU (Radeon 7xxM,
    // Intel Arc / Iris Xe, ...) first and leaves a discrete card for games. Old Intel
    // UHD / HD Graphics are passed over; with nothing left, inference runs on the CPU.
    let order = minimum_power_luids();
    let rank = |a: &Adapter| order.iter().position(|&l| l == a.luid).unwrap_or(usize::MAX);
    list.into_iter()
        .filter(|a| !a.weak)
        .enumerate()
        .min_by_key(|(i, a)| (rank(a), !a.integrated, *i))
        .map(|(_, a)| a)
}

/// Adapter LUIDs in DXGI_GPU_PREFERENCE_MINIMUM_POWER order (Windows 10 1803+).
/// Empty on older Windows, where built-in GPUs known by name come first.
fn minimum_power_luids() -> Vec<u64> {
    let mut order = Vec::new();
    let Ok(factory): Result<IDXGIFactory6, _> = (unsafe { CreateDXGIFactory1() }) else {
        return order;
    };
    for i in 0..32 {
        let Ok(adapter): Result<IDXGIAdapter1, _> = (unsafe {
            factory.EnumAdapterByGpuPreference(i, DXGI_GPU_PREFERENCE_MINIMUM_POWER)
        }) else {
            break;
        };
        let Ok(d) = (unsafe { adapter.GetDesc1() }) else { continue };
        order.push((u64::from(d.AdapterLuid.HighPart as u32) << 32) | u64::from(d.AdapterLuid.LowPart));
    }
    order
}

pub fn inference_adapter(key: &str) -> Option<(i32, String)> {
    selected_adapter(key).map(|a| (a.index, a.choice.name))
}

pub fn inference_luid(key: &str) -> Option<u64> {
    selected_adapter(key).map(|a| a.luid)
}

/// Whether the adapter at this DXGI index is a GPU built into the CPU.
pub fn built_in_at(index: i32) -> bool {
    adapters().iter().any(|a| a.index == index && a.integrated)
}

pub fn physical_integrated_adapter() -> Option<(i32, IDXGIAdapter)> {
    adapters()
        .into_iter()
        .find(|a| a.integrated)
        .map(|a| (a.index, a.handle))
}

/// The DXGI index of the adapter with this LUID, which DirectML sessions take.
pub fn adapter_index(luid: u64) -> Option<i32> {
    adapters().into_iter().find(|a| a.luid == luid).map(|a| a.index)
}

/// The GPU lent to the AniSora AI loop tool (about 11 GB of VRAM): the app's
/// own models leave the GPU first and its GPU work waits until the lease is
/// dropped. With them resident the card ran over its 16 GB and the driver
/// reset (TDR, NOTES 2026-12-18 15:23).
struct Lent {
    leases: usize,
    /// Leases of an idle worker kept warm between batches (ai_loop::park_warm_worker).
    parked: usize,
}
static LENT: std::sync::Mutex<Lent> = std::sync::Mutex::new(Lent { leases: 0, parked: 0 });
static RETURNED: std::sync::Condvar = std::sync::Condvar::new();

/// Whether it is parked belongs to the lease itself: whoever takes or drops the
/// warm worker, the count goes with it. (A separate flag could stay set after the
/// worker was gone, and the page then kept moving beside a generating GPU.)
pub struct Lease {
    parked: bool,
}

/// Lends the GPU; only one lease at a time (see `lent`).
pub fn lend() -> Lease {
    LENT.lock().unwrap().leases += 1;
    Lease { parked: false }
}

impl Lease {
    /// Parked: its worker waits idle, nothing runs on the GPU.
    pub fn set_parked(&mut self, on: bool) {
        if self.parked != on {
            let mut lent = LENT.lock().unwrap();
            if on { lent.parked += 1 } else { lent.parked -= 1 }
            self.parked = on;
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.set_parked(false);
        LENT.lock().unwrap().leases -= 1;
        RETURNED.notify_all();
    }
}

pub fn lent() -> bool {
    LENT.lock().unwrap().leases > 0
}

/// Lent and generating: a parked, idle worker does not count (the page keeps moving).
pub fn lent_busy() -> bool {
    let lent = LENT.lock().unwrap();
    lent.leases > lent.parked
}

/// Blocks while the GPU is lent (call before the app's own GPU work).
pub fn wait_returned() {
    loop {
        crate::ai_loop::clear_warm_worker();
        let lent = LENT.lock().unwrap();
        if lent.leases == 0 { return; }
        // An active batch may park just after we first checked the slot.
        let _ = RETURNED.wait_timeout(lent, std::time::Duration::from_millis(100)).unwrap();
    }
}

/// The largest dedicated VRAM among the hardware adapters, in GB (1e9 bytes):
/// the card the AI loop tool picks.
pub fn largest_vram_gb() -> f64 {
    adapters()
        .iter()
        .filter_map(|a| a.handle.cast::<IDXGIAdapter1>().ok())
        .filter_map(|a| unsafe { a.GetDesc1() }.ok())
        .map(|d| d.DedicatedVideoMemory as f64 / 1e9)
        .fold(0.0, f64::max)
}
