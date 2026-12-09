//! CPU, memory, GPU and disk use for the System card.

use windows::core::w;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

#[derive(Clone, Copy, Default, PartialEq)]
pub struct SysStats {
    pub cpu: u8,
    pub ram: u8,
    pub gpu: Option<u8>,
    pub disk: u8,
}

pub struct SysMon {
    last: Option<(u64, u64)>, // (idle, total)
    gpu_query: Option<(isize, isize)>,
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
        SysMon { last: None, gpu_query }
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
            }

            let (mut free, mut total) = (0u64, 0u64);
            if GetDiskFreeSpaceExW(w!("C:\\"), None, Some(&mut total), Some(&mut free)).is_ok() && total > 0 {
                s.disk = (100 - free * 100 / total) as u8;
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
