//! Real OS process memory (RSS/virtual) sampling and live telemetry snapshots.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};

use crate::image_buf::live_buffer_bytes;

/// Live process and subsystem memory diagnostics exposed to the Settings UI and tests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySnapshot {
    pub rss_bytes: u64,
    pub virtual_bytes: u64,
    pub active_pins: usize,
    pub pin_pixel_bytes: u64,
    pub live_buffer_bytes: u64,
    pub ocr_worker_running: bool,
    pub record_worker_running: bool,
    pub settings_webview_open: bool,
}

/// Raw OS-reported resident and virtual memory sizes for the current process.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProcessMemory {
    pub rss_bytes: u64,
    pub virtual_bytes: u64,
}

/// Shared atomic tracker aggregating live pin, worker, and ephemeral WebView state.
#[derive(Debug, Default)]
pub struct MemoryTracker {
    active_pins: AtomicUsize,
    pin_pixel_bytes: AtomicU64,
    ocr_worker_running: AtomicBool,
    record_worker_running: AtomicBool,
    settings_webview_open: AtomicBool,
}

impl MemoryTracker {
    /// Creates a new zeroed memory tracker.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            active_pins: AtomicUsize::new(0),
            pin_pixel_bytes: AtomicU64::new(0),
            ocr_worker_running: AtomicBool::new(false),
            record_worker_running: AtomicBool::new(false),
            settings_webview_open: AtomicBool::new(false),
        }
    }

    /// Updates active pin count and total pixel/compressed bytes backing pins.
    pub fn set_pin_stats(&self, active_pins: usize, pin_pixel_bytes: u64) {
        self.active_pins.store(active_pins, Ordering::Relaxed);
        self.pin_pixel_bytes.store(pin_pixel_bytes, Ordering::Relaxed);
    }

    /// Updates whether the ephemeral OCR worker child process is currently alive.
    pub fn set_ocr_worker_running(&self, running: bool) {
        self.ocr_worker_running.store(running, Ordering::Relaxed);
    }

    /// Updates whether the ephemeral screen-record worker child process is currently alive.
    pub fn set_record_worker_running(&self, running: bool) {
        self.record_worker_running.store(running, Ordering::Relaxed);
    }

    /// Updates whether the ephemeral Settings WebView window currently exists.
    pub fn set_settings_webview_open(&self, open: bool) {
        self.settings_webview_open.store(open, Ordering::Relaxed);
    }

    /// Samples OS RSS/virtual memory and merges all live subsystem counters.
    #[must_use]
    pub fn snapshot(&self) -> MemorySnapshot {
        let proc_mem = sample_process_memory();
        MemorySnapshot {
            rss_bytes: proc_mem.rss_bytes,
            virtual_bytes: proc_mem.virtual_bytes,
            active_pins: self.active_pins.load(Ordering::Relaxed),
            pin_pixel_bytes: self.pin_pixel_bytes.load(Ordering::Relaxed),
            live_buffer_bytes: live_buffer_bytes(),
            ocr_worker_running: self.ocr_worker_running.load(Ordering::Relaxed),
            record_worker_running: self.record_worker_running.load(Ordering::Relaxed),
            settings_webview_open: self.settings_webview_open.load(Ordering::Relaxed),
        }
    }
}

/// Samples current resident set size (RSS) in bytes for the running process.
#[must_use]
pub fn sample_rss_bytes() -> u64 {
    sample_process_memory().rss_bytes
}

/// Samples both resident (RSS) and virtual memory sizes in bytes for the running process.
#[must_use]
pub fn sample_process_memory() -> ProcessMemory {
    #[cfg(target_os = "macos")]
    {
        sample_macos_memory()
    }
    #[cfg(target_os = "windows")]
    {
        sample_windows_memory()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        sample_linux_memory()
    }
}

#[cfg(target_os = "macos")]
fn sample_macos_memory() -> ProcessMemory {
    const MACH_TASK_BASIC_INFO: u32 = 20;
    const TASK_VM_INFO: u32 = 22;
    const KERN_SUCCESS: i32 = 0;

    /// Matches Apple `<mach/task_info.h>` `struct task_vm_info` through rev1 (`phys_footprint`).
    /// All fields are naturally aligned (152 bytes = 38 `natural_t` words = `TASK_VM_INFO_REV1_COUNT`).
    #[repr(C)]
    #[derive(Default)]
    struct TaskVmInfoRev1 {
        virtual_size: u64,
        region_count: i32,
        page_size: i32,
        resident_size: u64,
        resident_size_peak: u64,
        device: u64,
        device_peak: u64,
        internal: u64,
        internal_peak: u64,
        external: u64,
        external_peak: u64,
        reusable: u64,
        reusable_peak: u64,
        purgeable_volatile_pmap: u64,
        purgeable_volatile_resident: u64,
        purgeable_volatile_virtual: u64,
        compressed: u64,
        compressed_peak: u64,
        compressed_lifetime: u64,
        phys_footprint: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct MachTimeValue {
        seconds: i32,
        microseconds: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct MachTaskBasicInfo {
        virtual_size: u64,
        resident_size: u64,
        resident_size_max: u64,
        user_time: MachTimeValue,
        system_time: MachTimeValue,
        policy: i32,
        suspend_count: i32,
    }

    unsafe extern "C" {
        static mach_task_self_: u32;
        fn task_info(
            target_task: u32,
            flavor: u32,
            task_info_out: *mut libc::c_void,
            task_info_out_cnt: *mut u32,
        ) -> i32;
    }

    // Primary: TASK_VM_INFO `phys_footprint` (matches Activity Monitor and `footprint(1)`,
    // excluding OS-shared dyld cache pages that inflate MACH_TASK_BASIC_INFO.resident_size).
    let mut vm_info = TaskVmInfoRev1::default();
    let mut vm_count = (std::mem::size_of::<TaskVmInfoRev1>() / std::mem::size_of::<u32>()) as u32;
    debug_assert_eq!(vm_count, 38);
    // SAFETY: `vm_info` matches `TASK_VM_INFO_REV1_COUNT` (38 u32 words) in `<mach/task_info.h>`.
    let vm_kr = unsafe {
        task_info(
            mach_task_self_,
            TASK_VM_INFO,
            (&mut vm_info as *mut TaskVmInfoRev1).cast::<libc::c_void>(),
            &mut vm_count,
        )
    };
    if vm_kr == KERN_SUCCESS && vm_info.phys_footprint > 0 {
        return ProcessMemory {
            rss_bytes: vm_info.phys_footprint,
            virtual_bytes: vm_info.virtual_size,
        };
    }

    // Fallback: MACH_TASK_BASIC_INFO.
    let mut basic_info = MachTaskBasicInfo::default();
    let mut basic_count =
        (std::mem::size_of::<MachTaskBasicInfo>() / std::mem::size_of::<u32>()) as u32;
    // SAFETY: `basic_info` is properly initialized and `basic_count` matches its 32-bit word size.
    let basic_kr = unsafe {
        task_info(
            mach_task_self_,
            MACH_TASK_BASIC_INFO,
            (&mut basic_info as *mut MachTaskBasicInfo).cast::<libc::c_void>(),
            &mut basic_count,
        )
    };
    if basic_kr == KERN_SUCCESS {
        return ProcessMemory {
            rss_bytes: basic_info.resident_size,
            virtual_bytes: basic_info.virtual_size,
        };
    }

    // Final fallback: getrusage peak RSS (reported in bytes on macOS).
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `usage` is a valid mutable rusage struct.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } == 0 {
        return ProcessMemory {
            rss_bytes: usage.ru_maxrss.max(0) as u64,
            virtual_bytes: 0,
        };
    }

    ProcessMemory::default()
}

#[cfg(target_os = "windows")]
fn sample_windows_memory() -> ProcessMemory {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut counters: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;

    // SAFETY: `counters` is initialized with `cb` set to its exact byte size.
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            counters.cb,
        )
    };
    if ok != 0 {
        // Match macOS `TASK_VM_INFO.phys_footprint` (Activity Monitor) and Windows Task Manager
        // "Memory (active private working set)" semantics by reporting `PrivateUsage` as the
        // primary process footprint instead of `WorkingSetSize`, which includes 20+ MB of
        // OS-shared Win32/GDI/DWM/COM DLL pages mapped across all desktop processes.
        let private_bytes = counters.PrivateUsage as u64;
        let working_set = counters.WorkingSetSize as u64;
        ProcessMemory {
            rss_bytes: if private_bytes > 0 {
                private_bytes
            } else {
                working_set
            },
            virtual_bytes: working_set.max(private_bytes),
        }
    } else {
        ProcessMemory::default()
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn sample_linux_memory() -> ProcessMemory {
    if let Ok(statm) = std::fs::read_to_string("/proc/self/statm") {
        let mut parts = statm.split_whitespace();
        let size_pages = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let rss_pages = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        // SAFETY: sysconf(_SC_PAGESIZE) is a standard POSIX query.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64;
        return ProcessMemory {
            rss_bytes: rss_pages.saturating_mul(page_size),
            virtual_bytes: size_pages.saturating_mul(page_size),
        };
    }
    ProcessMemory::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_rss_sampling_returns_nonzero() {
        let mem = sample_process_memory();
        assert!(mem.rss_bytes > 0, "expected non-zero RSS, got {mem:?}");
        assert!(sample_rss_bytes() > 0);
    }

    #[test]
    fn memory_tracker_builds_serializable_snapshot() {
        let tracker = MemoryTracker::new();
        tracker.set_pin_stats(2, 4096);
        tracker.set_ocr_worker_running(true);
        tracker.set_settings_webview_open(false);

        let snap = tracker.snapshot();
        assert!(snap.rss_bytes > 0);
        assert_eq!(snap.active_pins, 2);
        assert_eq!(snap.pin_pixel_bytes, 4096);
        assert!(snap.ocr_worker_running);
        assert!(!snap.record_worker_running);
        assert!(!snap.settings_webview_open);

        let json = serde_json::to_string(&snap).unwrap();
        let decoded: MemorySnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, snap);
    }
}
