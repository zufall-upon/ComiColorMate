use windows::core::Interface;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
};

pub const AUTO: &str = "auto";
pub const CPU: &str = "cpu";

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
    preferred: bool,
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
        let preferred = d.VendorId == 0x1002 && lower.contains("780m");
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
            preferred,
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
            name: "自動（780M → CPU）".into(),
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
    adapters().into_iter().find(|a| {
        if key == AUTO {
            a.preferred
        } else {
            a.choice.key == key
        }
    })
}

pub fn inference_adapter(key: &str) -> Option<(i32, String)> {
    selected_adapter(key).map(|a| (a.index, a.choice.name))
}

pub fn inference_luid(key: &str) -> Option<u64> {
    selected_adapter(key).map(|a| a.luid)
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
