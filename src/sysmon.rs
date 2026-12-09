//! CPU, memory, GPU and disk use, uptime and battery time for the System card.

use windows::core::w;
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::{GetLocalTime, GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime};

#[derive(Clone, Copy, Default, PartialEq)]
pub struct SysStats {
    pub cpu: u8,
    pub ram: u8,
    pub gpu: Option<u8>,
    pub disk: u8,
    /// Memory in use and installed, in tenths of a GB.
    pub ram_used: u16,
    pub ram_total: u16,
    /// Free and total space on C:, in GB.
    pub disk_free: u32,
    pub disk_total: u32,
    /// Minutes since Windows started (time asleep included, like Task Manager).
    pub uptime_min: u64,
    /// When Windows started, local time: (day of week 0-6, day of month, hour, minute).
    pub boot: Option<(u16, u16, u16, u16)>,
    pub processes: u32,
    pub cores: u32,
    /// Minutes of battery left, when unplugged and Windows has an estimate.
    pub battery_left_min: Option<u32>,
}

pub struct SysMon {
    last: Option<(u64, u64)>, // (idle, total)
    gpu_query: Option<(isize, isize)>,
    boot: Option<(u16, u16, u16, u16)>,
}

/// The local time Windows started, worked out once from the clock and the uptime.
fn boot_time() -> Option<(u16, u16, u16, u16)> {
    unsafe {
        let now = GetLocalTime();
        let mut f = FILETIME::default();
        SystemTimeToFileTime(&now, &mut f).ok()?;
        let b = ft(f).checked_sub(GetTickCount64() * 10_000)?;
        let bf = FILETIME { dwLowDateTime: b as u32, dwHighDateTime: (b >> 32) as u32 };
        let mut st = SYSTEMTIME::default();
        FileTimeToSystemTime(&bf, &mut st).ok()?;
        Some((st.wDayOfWeek, st.wDay, st.wHour, st.wMinute))
    }
}

fn ft(t: FILETIME) -> u64 {
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}

impl SysMon {
    pub fn new() -> SysMon {
        let mut gpu_query = None;
        unsafe {
            let mut q = 0isize;
            if PdhOpenQueryW(None, 0, &mut q) == 0 {
                let mut c = 0isize;
                if PdhAddEnglishCounterW(q, w!("\\GPU Engine(*engtype_3D)\\Utilization Percentage"), 0, &mut c) == 0 {
                    let _ = PdhCollectQueryData(q);
                    gpu_query = Some((q, c));
                } else {
                    let _ = PdhCloseQuery(q);
                }
            }
        }
        SysMon { last: None, gpu_query, boot: boot_time() }
    }

    pub fn sample(&mut self) -> SysStats {
        let mut s = SysStats::default();
        unsafe {
            // CPU: share of time not idle since the last sample.
            let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
            if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_ok() {
                let (i, t) = (ft(idle), ft(kernel) + ft(user)); // kernel time includes idle
                if let Some((li, lt)) = self.last {
                    let dt = t.saturating_sub(lt).max(1);
                    let di = i.saturating_sub(li);
                    s.cpu = (100 - (di * 100 / dt).min(100)) as u8;
                }
                self.last = Some((i, t));
            }

            let mut mem = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
            if GlobalMemoryStatusEx(&mut mem).is_ok() {
                s.ram = mem.dwMemoryLoad as u8;
                let tenths = |b: u64| (b as f64 / 1_073_741_824.0 * 10.0).round() as u16;
                s.ram_total = tenths(mem.ullTotalPhys);
                s.ram_used = tenths(mem.ullTotalPhys.saturating_sub(mem.ullAvailPhys));
            }

            let (mut free, mut total) = (0u64, 0u64);
            if GetDiskFreeSpaceExW(w!("C:\\"), None, Some(&mut total), Some(&mut free)).is_ok() && total > 0 {
                s.disk = (100 - free * 100 / total) as u8;
                s.disk_free = (free / 1_000_000_000) as u32;
                s.disk_total = (total / 1_000_000_000) as u32;
            }

            s.uptime_min = GetTickCount64() / 60_000;
            s.boot = self.boot;
            s.cores = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(0);

            let mut perf = PERFORMANCE_INFORMATION { cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32, ..Default::default() };
            if GetPerformanceInfo(&mut perf, perf.cb).is_ok() {
                s.processes = perf.ProcessCount;
            }

            let mut power = SYSTEM_POWER_STATUS::default();
            if GetSystemPowerStatus(&mut power).is_ok() && power.ACLineStatus == 0 && power.BatteryLifeTime != u32::MAX {
                s.battery_left_min = Some(power.BatteryLifeTime / 60);
            }

            if let Some((q, c)) = self.gpu_query {
                s.gpu = gpu_percent(q, c);
            }
        }
        s
    }
}

/// Adds up the 3D engine use of every process (what Task Manager shows as GPU).
unsafe fn gpu_percent(q: isize, c: isize) -> Option<u8> {
    unsafe {
        if PdhCollectQueryData(q) != 0 {
            return None;
        }
        let (mut size, mut count) = (0u32, 0u32);
        let _ = PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, None);
        if size == 0 {
            return Some(0);
        }
        let mut buf = vec![0u8; size as usize];
        let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        if PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) != 0 {
            return None;
        }
        let mut total = 0.0;
        for i in 0..count as usize {
            let item = &*items.add(i);
            total += item.FmtValue.Anonymous.doubleValue;
        }
        Some(total.clamp(0.0, 100.0).round() as u8)
    }
}

impl Drop for SysMon {
    fn drop(&mut self) {
        if let Some((q, _)) = self.gpu_query.take() {
            unsafe {
                let _ = PdhCloseQuery(q);
            }
        }
    }
}
