//! Live CPU/RAM/GPU stats, sampled twice a second on a background thread.
//!
//! CPU is computed from `GetSystemTimes` deltas — the same source Task
//! Manager uses. sysinfo's PDH-based `global_cpu_usage()` stuck at 0% on
//! the user's machine, so it is not used for CPU here. The published CPU
//! is the mean of the last two 500 ms readings, i.e. a 1 s rolling window
//! like Task Manager's update interval: a single 1 s sample shown up to
//! 3 s stale read 18% while Task Manager showed 33% (v0.3.1). GPU
//! utilisation comes from the PDH `\GPU Engine(*engtype_3D*)\Utilization
//! Percentage` counters (summed, clamped to 100) with an `nvidia-smi`
//! fallback. Temperature is the NVIDIA GPU temperature from `nvidia-smi`
//! when an NVIDIA GPU is present; otherwise it is absent and the UI shows
//! "—". Everything degrades to 0 / absent instead of failing: a broken
//! counter must never take the dashboard down.

use serde::Serialize;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, Default, Serialize)]
pub struct Sample {
    pub cpu: f32,
    pub gpu: f32,
    #[serde(rename = "temp_c")]
    pub temp_c: Option<f32>,
    /// CPU temperature in °C when the motherboard exposes a thermal
    /// zone to Windows; absent otherwise (the UI shows "—").
    pub cpu_temp_c: Option<f32>,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
}

/// Latest sample, written by the sampler thread, read by `get_stats`.
pub struct Sampler(pub Arc<Mutex<Sample>>);

#[tauri::command]
pub fn get_stats(state: tauri::State<Sampler>) -> Sample {
    *state.0.lock().unwrap()
}

/// Latency = time to open a TCP connection to 1.1.1.1:443.
#[tauri::command]
pub async fn ping_ms() -> Result<u32, String> {
    use crate::util::bg;
    use std::net::{TcpStream, ToSocketAddrs};
    use std::time::Instant;
    bg(|| {
        let addr = ("1.1.1.1", 443)
            .to_socket_addrs()
            .map_err(|e| e.to_string())?
            .next()
            .ok_or("no address")?;
        let t = Instant::now();
        TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(|e| e.to_string())?;
        Ok(t.elapsed().as_millis() as u32)
    })
    .await
}

/// Start the 2 Hz sampler thread. Called once from `setup`.
pub fn spawn_sampler(shared: Arc<Mutex<Sample>>) {
    std::thread::spawn(move || {
        let mut cpu = CpuSampler::new();
        let mut gpu = GpuSampler::new();
        let mut ticks: u64 = 0;
        loop {
            let mut next = *shared.lock().unwrap();
            next.cpu = cpu.sample();
            next.gpu = gpu.sample();
            let (used, total) = ram_gb();
            next.ram_used_gb = used;
            next.ram_total_gb = total;
            // nvidia-smi takes ~100 ms; ask it every 5 s, not every tick.
            if ticks % 10 == 0 {
                if let Some(t) = gpu_temp_nvidia_smi() {
                    next.temp_c = Some(t);
                }
                next.cpu_temp_c = cpu_temp_c();
            }
            ticks += 1;
            *shared.lock().unwrap() = next;
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

fn ram_gb() -> (f32, f32) {
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    let gb = 1024.0 * 1024.0 * 1024.0;
    (
        sys.used_memory() as f32 / gb,
        sys.total_memory() as f32 / gb,
    )
}

// ---------------------------------------------------------------------------
// CPU: GetSystemTimes deltas (Windows); sysinfo fallback elsewhere
// ---------------------------------------------------------------------------
/// Push a raw reading, keep the last `cap`, return their mean.
/// Pure helper so the rolling window is unit-testable on the host.
fn rolling_mean(history: &mut VecDeque<f32>, raw: f32, cap: usize) -> f32 {
    history.push_back(raw);
    while history.len() > cap {
        history.pop_front();
    }
    history.iter().sum::<f32>() / history.len() as f32
}

struct CpuSampler {
    #[cfg(windows)]
    prev: Option<(u64, u64)>,
    /// Last raw 500 ms CPU readings; the published value is their mean
    /// (a 1 s rolling window at 2 Hz).
    history: VecDeque<f32>,
}

impl CpuSampler {
    fn new() -> Self {
        Self {
            #[cfg(windows)]
            prev: None,
            history: VecDeque::new(),
        }
    }

    fn sample(&mut self) -> f32 {
        #[cfg(windows)]
        {
            use windows::Win32::Foundation::FILETIME;
            use windows::Win32::System::Threading::GetSystemTimes;
            unsafe {
                let mut idle = FILETIME::default();
                let mut kernel = FILETIME::default();
                let mut user = FILETIME::default();
                if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_err() {
                    return 0.0;
                }
                let ft = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
                let idle_now = ft(idle);
                // Kernel time includes idle time on Windows.
                let total_now = ft(kernel) + ft(user);
                let raw = match self.prev {
                    Some((idle_prev, total_prev)) => {
                        let idle_d = idle_now.saturating_sub(idle_prev);
                        let total_d = total_now.saturating_sub(total_prev);
                        if total_d == 0 {
                            0.0
                        } else {
                            (100.0 * (1.0 - idle_d as f64 / total_d as f64)) as f32
                        }
                    }
                    // First sample: nothing to compare against yet; do not
                    // feed the 0 into the rolling mean.
                    None => {
                        self.prev = Some((idle_now, total_now));
                        return 0.0;
                    }
                };
                self.prev = Some((idle_now, total_now));
                rolling_mean(&mut self.history, raw.clamp(0.0, 100.0), 2)
            }
        }
        #[cfg(not(windows))]
        {
            let mut sys = sysinfo::System::new();
            sys.refresh_cpu_usage();
            rolling_mean(&mut self.history, sys.global_cpu_usage(), 2)
        }
    }
}

// ---------------------------------------------------------------------------
// GPU: PDH 3D-engine counters (Windows); nvidia-smi fallback; 0 elsewhere
// ---------------------------------------------------------------------------
struct GpuSampler {
    #[cfg(windows)]
    pdh: Option<PdhGpu>,
}

impl GpuSampler {
    fn new() -> Self {
        Self {
            #[cfg(windows)]
            pdh: PdhGpu::new(),
        }
    }

    fn sample(&mut self) -> f32 {
        #[cfg(windows)]
        {
            if let Some(p) = self.pdh.as_mut() {
                if let Some(v) = p.sample() {
                    return v;
                }
            }
            // PDH unavailable (no GPU counters): ask nvidia-smi.
            gpu_util_nvidia_smi().unwrap_or(0.0)
        }
        #[cfg(not(windows))]
        {
            0.0
        }
    }
}

#[cfg(windows)]
struct PdhGpu {
    query: windows::Win32::System::Performance::PDH_HQUERY,
    counter: windows::Win32::System::Performance::PDH_HCOUNTER,
}

#[cfg(windows)]
impl PdhGpu {
    fn new() -> Option<Self> {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
        use windows::Win32::System::Performance::{
            PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhOpenQueryW,
        };
        unsafe {
            let mut query = Default::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != ERROR_SUCCESS.0 {
                return None;
            }
            let path: Vec<u16> = "\\GPU Engine(*engtype_3D*)\\Utilization Percentage\0"
                .encode_utf16()
                .collect();
            let mut counter = Default::default();
            if PdhAddEnglishCounterW(query, PCWSTR(path.as_ptr()), 0, &mut counter)
                != ERROR_SUCCESS.0
            {
                PdhCloseQuery(query);
                return None;
            }
            // First collection primes the counters (values invalid until
            // the second one).
            let _ = PdhCollectQueryData(query);
            let _ = ERROR_MORE_DATA;
            Some(Self { query, counter })
        }
    }

    fn sample(&mut self) -> Option<f32> {
        use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
        use windows::Win32::System::Performance::{
            PdhCollectQueryData, PdhGetFormattedCounterArrayW, PDH_FMT_COUNTERVALUE_ITEM_W,
            PDH_FMT_DOUBLE,
        };
        unsafe {
            if PdhCollectQueryData(self.query) != ERROR_SUCCESS.0 {
                return None;
            }
            let mut buf_size: u32 = 0;
            let mut item_count: u32 = 0;
            let r = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buf_size,
                &mut item_count,
                None,
            );
            if r != ERROR_MORE_DATA.0 && r != ERROR_SUCCESS.0 {
                return None;
            }
            if item_count == 0 {
                return Some(0.0);
            }
            let mut items =
                vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); item_count as usize];
            let r = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buf_size,
                &mut item_count,
                Some(items.as_mut_ptr()),
            );
            if r != ERROR_SUCCESS.0 {
                return None;
            }
            let total: f64 = items
                .iter()
                .take(item_count as usize)
                .map(|i| i.FmtValue.Anonymous.doubleValue)
                .sum();
            Some((total as f32).clamp(0.0, 100.0))
        }
    }
}

#[cfg(windows)]
impl Drop for PdhGpu {
    fn drop(&mut self) {
        use windows::Win32::System::Performance::PdhCloseQuery;
        unsafe {
            let _ = PdhCloseQuery(self.query);
        }
    }
}

#[cfg(windows)]
fn gpu_util_nvidia_smi() -> Option<f32> {
    crate::util::run(
        "nvidia-smi",
        &[
            "--query-gpu=utilization.gpu",
            "--format=csv,noheader,nounits",
        ],
    )
    .ok()?
    .trim()
    .parse::<f32>()
    .ok()
}

/// NVIDIA GPU temperature in °C via nvidia-smi; None without NVIDIA.
#[cfg(windows)]
fn gpu_temp_nvidia_smi() -> Option<f32> {
    crate::util::run(
        "nvidia-smi",
        &["--query-gpu=temperature.gpu", "--format=csv,noheader,nounits"],
    )
    .ok()?
    .trim()
    .parse::<f32>()
    .ok()
}

#[cfg(not(windows))]
fn gpu_temp_nvidia_smi() -> Option<f32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_defaults_to_zero() {
        let s = super::Sample::default();
        assert_eq!(s.cpu, 0.0);
        assert_eq!(s.gpu, 0.0);
        assert!(s.temp_c.is_none());
    }

    #[test]
    fn rolling_mean_averages_last_two_readings() {
        let mut h = VecDeque::new();
        assert_eq!(rolling_mean(&mut h, 20.0, 2), 20.0);
        assert_eq!(rolling_mean(&mut h, 40.0, 2), 30.0);
        // Cap is 2: the 20 drops out, mean of 40 and 60.
        assert_eq!(rolling_mean(&mut h, 60.0, 2), 50.0);
    }
}

/// CPU temperature from the ACPI thermal zone (root\wmi
/// MSAcpi_ThermalZoneTemperature, tenths of Kelvin). Many boards expose
/// it; some report a fixed placeholder or nothing — values outside a
/// plausible 10–110 °C band are treated as absent rather than shown.
fn cpu_temp_c() -> Option<f32> {
    #[cfg(windows)]
    {
        let out = crate::util::ps(
            "Get-CimInstance -Namespace root/wmi -ClassName MSAcpi_ThermalZoneTemperature | Select-Object -ExpandProperty CurrentTemperature | ConvertTo-Json -Compress",
        )
        .ok()?;
        parse_thermal_zone(&out)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Thermal-zone JSON (a number, or an array of numbers) → hottest zone
/// in °C, if it looks like a real reading.
fn parse_thermal_zone(json: &str) -> Option<f32> {
    let v: serde_json::Value = serde_json::from_str(json.trim()).ok()?;
    let mut readings = Vec::new();
    match &v {
        serde_json::Value::Number(n) => readings.push(n.as_f64()?),
        serde_json::Value::Array(a) => {
            for n in a {
                if let Some(x) = n.as_f64() {
                    readings.push(x);
                }
            }
        }
        _ => return None,
    }
    readings
        .iter()
        .map(|tenths_k| (*tenths_k / 10.0 - 273.15) as f32)
        .filter(|c| (10.0..=110.0).contains(c))
        .fold(None, |acc: Option<f32>, c| Some(acc.map_or(c, |a| a.max(c))))
}

/// Detected hardware for the Dashboard: CPU model, RAM size + speed,
/// GPU model. Generic WMI queries — works for every CPU/RAM/GPU.
#[derive(Clone, Default, Serialize)]
pub struct Specs {
    pub cpu: String,
    pub cpu_cores: u32,
    pub cpu_threads: u32,
    pub ram_gb: f32,
    pub ram_mhz: u32,
    pub ram_modules: u32,
    pub gpu: String,
}

#[tauri::command]
pub async fn get_specs() -> Result<Specs, String> {
    crate::util::bg(detect_specs).await
}

fn detect_specs() -> Result<Specs, String> {
    #[cfg(windows)]
    {
        let out = crate::util::ps(
            "$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1 Name,NumberOfCores,NumberOfLogicalProcessors;              $mem = @(Get-CimInstance Win32_PhysicalMemory | Select-Object Capacity,Speed,ConfiguredClockSpeed);              $gpu = Get-CimInstance Win32_VideoController | Where-Object { $_.Name -notmatch 'Basic|Remote|Virtual' } | Select-Object -First 1 Name;              [pscustomobject]@{ cpu = $cpu; mem = $mem; gpu = $gpu } | ConvertTo-Json -Compress -Depth 4",
        )?;
        parse_specs(&out).ok_or_else(|| "could not read hardware info".to_string())
    }
    #[cfg(not(windows))]
    {
        Ok(Specs::default())
    }
}

fn parse_specs(json: &str) -> Option<Specs> {
    let v: serde_json::Value = serde_json::from_str(json.trim()).ok()?;
    let cpu = &v["cpu"];
    let mem = v["mem"].as_array().cloned().unwrap_or_default();
    let mut ram_bytes: u64 = 0;
    let mut ram_mhz: u32 = 0;
    for m in &mem {
        ram_bytes += m["Capacity"].as_u64().unwrap_or(0);
        // ConfiguredClockSpeed is the speed actually running (XMP/EXPO
        // applied); Speed is the module's rated speed. Prefer running.
        let mhz = m["ConfiguredClockSpeed"]
            .as_u64()
            .filter(|x| *x > 0)
            .or_else(|| m["Speed"].as_u64())
            .unwrap_or(0) as u32;
        ram_mhz = ram_mhz.max(mhz);
    }
    Some(Specs {
        cpu: cpu["Name"].as_str().unwrap_or("").trim().to_string(),
        cpu_cores: cpu["NumberOfCores"].as_u64().unwrap_or(0) as u32,
        cpu_threads: cpu["NumberOfLogicalProcessors"].as_u64().unwrap_or(0) as u32,
        ram_gb: ram_bytes as f32 / (1024.0 * 1024.0 * 1024.0),
        ram_mhz,
        ram_modules: mem.len() as u32,
        gpu: v["gpu"]["Name"].as_str().unwrap_or("").trim().to_string(),
    })
}

#[cfg(test)]
mod specs_tests {
    use super::*;

    #[test]
    fn thermal_zone_parsing() {
        // 3132 tenths-K = 40.05 °C
        assert!((parse_thermal_zone("3132").unwrap() - 40.05).abs() < 0.1);
        assert!((parse_thermal_zone("[3132, 3232]").unwrap() - 50.05).abs() < 0.1);
        assert_eq!(parse_thermal_zone("2732"), None); // 0 °C placeholder
        assert_eq!(parse_thermal_zone("null"), None);
    }

    #[test]
    fn specs_parsing() {
        let json = r#"{"cpu":{"Name":"Intel(R) Core(TM) i7-9700K CPU @ 3.60GHz","NumberOfCores":8,"NumberOfLogicalProcessors":8},"mem":[{"Capacity":8589934592,"Speed":3200,"ConfiguredClockSpeed":3200},{"Capacity":8589934592,"Speed":3200,"ConfiguredClockSpeed":3200}],"gpu":{"Name":"NVIDIA GeForce RTX 2070"}}"#;
        let s = parse_specs(json).unwrap();
        assert_eq!(s.cpu_cores, 8);
        assert_eq!(s.ram_mhz, 3200);
        assert!((s.ram_gb - 16.0).abs() < 0.01);
        assert_eq!(s.gpu, "NVIDIA GeForce RTX 2070");
    }
}
