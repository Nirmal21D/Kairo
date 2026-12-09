use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use sysinfo::{Components, Disks, Networks, Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use time::OffsetDateTime;
use tokio::sync::mpsc;

use crate::sampler::{PowerEvent, SessionEndAck, SystemSnapshot, TopProcess};

pub fn local_now() -> (i64, i32) {
    let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    let utc_ms = (now.unix_timestamp_nanos() / 1_000_000) as i64;
    let offset_secs = now.offset().whole_seconds();
    (utc_ms, offset_secs)
}

#[cfg(windows)]
pub fn os_uptime_ms() -> u64 {
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() }
}

#[cfg(not(windows))]
pub fn os_uptime_ms() -> u64 {
    0
}

/// Collects machine metrics and agent self-usage via `sysinfo` without exposing paths or cmdlines.
pub struct MetricsCollector {
    sys: System,
    components: Components,
    disks: Disks,
    networks: Networks,
    self_pid: Option<Pid>,
    nvml: NvmlProbe,
    last_disk_read_bytes: u64,
    last_disk_write_bytes: u64,
    last_net_rx_bytes: u64,
    last_net_tx_bytes: u64,
    last_sample_instant: std::time::Instant,
}

impl MetricsCollector {
    pub fn new() -> Self {
        let mut sys = System::new_all();
        sys.refresh_all();
        let components = Components::new_with_refreshed_list();
        let disks = Disks::new_with_refreshed_list();
        let networks = Networks::new_with_refreshed_list();
        let self_pid = sysinfo::get_current_pid().ok();
        let nvml = NvmlProbe::load();

        Self {
            sys,
            components,
            disks,
            networks,
            self_pid,
            nvml,
            last_disk_read_bytes: 0,
            last_disk_write_bytes: 0,
            last_net_rx_bytes: 0,
            last_net_tx_bytes: 0,
            last_sample_instant: std::time::Instant::now(),
        }
    }

    /// Refreshes CPU, RAM, temperature, disk I/O, network KB/s, battery, audio/mic state, and top 5 processes.
    pub fn collect(&mut self) -> SystemSnapshot {
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory()
                .with_disk_usage(),
        );
        self.components.refresh(true);
        self.disks.refresh(true);
        self.networks.refresh(true);

        let now = std::time::Instant::now();
        let elapsed_secs = now
            .duration_since(self.last_sample_instant)
            .as_secs_f64()
            .max(0.1);
        self.last_sample_instant = now;

        let cpu_pct = f64::from(self.sys.global_cpu_usage());
        let num_cpus = (self.sys.cpus().len() as f64).max(1.0);
        let ram_used_mb = self.sys.used_memory() as f64 / (1024.0 * 1024.0);
        let ram_total_mb = self.sys.total_memory() as f64 / (1024.0 * 1024.0);

        let temp_c = self
            .components
            .iter()
            .filter_map(|c| c.temperature())
            .filter(|t| t.is_finite() && *t > 0.0)
            .map(f64::from)
            .reduce(f64::max);

        // Sum process disk usage counters when available to estimate KB/s delta.
        let mut total_read = 0u64;
        let mut total_write = 0u64;
        let mut procs: Vec<TopProcess> = Vec::new();
        let mut running_exes: HashSet<String> = HashSet::new();
        let mut pid_to_exe: HashMap<u32, String> = HashMap::new();
        let mut agent_cpu_pct = 0.0;
        let mut agent_ram_mb = 0.0;

        for (pid, proc_info) in self.sys.processes() {
            let disk = proc_info.disk_usage();
            total_read = total_read.saturating_add(disk.total_read_bytes);
            total_write = total_write.saturating_add(disk.total_written_bytes);

            let norm_cpu = f64::from(proc_info.cpu_usage()) / num_cpus;
            let mem_mb = proc_info.memory() as f64 / (1024.0 * 1024.0);

            if Some(*pid) == self.self_pid {
                agent_cpu_pct = norm_cpu;
                agent_ram_mb = mem_mb;
            }

            let raw_name = proc_info.name().to_string_lossy();
            let clean_name = sanitize_exe_name(&raw_name);
            if !clean_name.is_empty() {
                running_exes.insert(clean_name.to_ascii_lowercase());
                pid_to_exe.insert(pid.as_u32(), clean_name.clone());
                procs.push(TopProcess {
                    name: clean_name,
                    cpu_pct: norm_cpu,
                    ram_mb: mem_mb,
                });
            }
        }

        let disk_read_kb_s = if self.last_disk_read_bytes > 0 && total_read >= self.last_disk_read_bytes {
            (total_read - self.last_disk_read_bytes) as f64 / 1024.0 / elapsed_secs
        } else {
            0.0
        };
        let disk_write_kb_s =
            if self.last_disk_write_bytes > 0 && total_write >= self.last_disk_write_bytes {
                (total_write - self.last_disk_write_bytes) as f64 / 1024.0 / elapsed_secs
            } else {
                0.0
            };
        self.last_disk_read_bytes = total_read;
        self.last_disk_write_bytes = total_write;

        procs.sort_by(|a, b| {
            b.cpu_pct
                .partial_cmp(&a.cpu_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    b.ram_mb
                        .partial_cmp(&a.ram_mb)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });
        procs.truncate(telemetry_core::MAX_TOP_PROCESSES);

        let mut total_rx = 0u64;
        let mut total_tx = 0u64;
        for (iface, data) in self.networks.iter() {
            if iface.to_ascii_lowercase().contains("loopback") {
                continue;
            }
            total_rx = total_rx.saturating_add(data.total_received());
            total_tx = total_tx.saturating_add(data.total_transmitted());
        }
        let net_rx_kb_s = if self.last_net_rx_bytes > 0 && total_rx >= self.last_net_rx_bytes {
            (total_rx - self.last_net_rx_bytes) as f64 / 1024.0 / elapsed_secs
        } else {
            0.0
        };
        let net_tx_kb_s = if self.last_net_tx_bytes > 0 && total_tx >= self.last_net_tx_bytes {
            (total_tx - self.last_net_tx_bytes) as f64 / 1024.0 / elapsed_secs
        } else {
            0.0
        };
        self.last_net_rx_bytes = total_rx;
        self.last_net_tx_bytes = total_tx;

        let disk_free_pct = self
            .disks
            .iter()
            .filter(|d| d.total_space() > 0)
            .find(|d| {
                let mp = d.mount_point().to_string_lossy();
                mp.eq_ignore_ascii_case("C:\\") || mp == "/"
            })
            .or_else(|| self.disks.iter().find(|d| d.total_space() > 0))
            .map(|d| (d.available_space() as f64 / d.total_space() as f64) * 100.0);

        let (battery_pct, on_ac_power) = sample_power_status();
        let (audio_playing, audio_app) = probe_audio_session(&pid_to_exe);
        let mic_in_use = is_mic_in_use(&running_exes);
        let docked = is_multi_monitor_docked();
        let (gpu_pct, gpu_temp_c) = self.nvml.sample();

        SystemSnapshot {
            cpu_pct,
            ram_used_mb,
            ram_total_mb,
            disk_read_kb_s,
            disk_write_kb_s,
            temp_c,
            top_processes: procs,
            agent_cpu_pct,
            agent_ram_mb,
            net_rx_kb_s,
            net_tx_kb_s,
            disk_free_pct,
            battery_pct,
            on_ac_power,
            audio_playing,
            mic_in_use,
            gpu_pct,
            gpu_temp_c,
            docked,
            audio_app,
        }
    }
}

#[cfg(windows)]
fn sample_power_status() -> (Option<u8>, Option<bool>) {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut sps: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { GetSystemPowerStatus(&mut sps) } == 0 {
        return (None, None);
    }
    let ac = match sps.ACLineStatus {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    };
    let pct = if sps.BatteryLifePercent <= 100 {
        Some(sps.BatteryLifePercent)
    } else {
        None
    };
    (pct, ac)
}

#[cfg(not(windows))]
fn sample_power_status() -> (Option<u8>, Option<bool>) {
    (None, None)
}

#[cfg(windows)]
fn boot_filetime_100ns() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};

    const WINDOWS_TO_UNIX_EPOCH_100NS: u64 = 116_444_736_000_000_000;
    let unix_100ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| (d.as_nanos() / 100) as u64)
        .unwrap_or(0);
    let now_ft = unix_100ns.saturating_add(WINDOWS_TO_UNIX_EPOCH_100NS);
    let up_100ns = os_uptime_ms().saturating_mul(10_000);
    now_ft.saturating_sub(up_100ns)
}

fn is_consent_entry_active(
    subkey_name: &str,
    is_non_packaged: bool,
    start_val: u64,
    stop_val: u64,
    boot_ft_100ns: u64,
    running_exes: &HashSet<String>,
) -> bool {
    if start_val == 0 || stop_val != 0 {
        return false;
    }
    // Guard against stuck ConsentStore flags left behind before the current OS boot.
    if boot_ft_100ns > 0 && start_val < boot_ft_100ns {
        return false;
    }
    // For NonPackaged entries (`C:#...#app.exe`), also verify that executable is currently running.
    if is_non_packaged && !running_exes.is_empty() {
        if let Some(exe) = subkey_name
            .rsplit('#')
            .next()
            .map(sanitize_exe_name)
            .filter(|s| s.to_ascii_lowercase().ends_with(".exe"))
        {
            return running_exes.contains(&exe.to_ascii_lowercase());
        }
    }
    true
}

#[cfg(windows)]
fn is_mic_in_use(running_exes: &HashSet<String>) -> bool {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, REG_QWORD, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW,
        RegQueryValueExW,
    };

    let boot_ft = boot_filetime_100ns();

    unsafe fn check_consent_branch(
        root: HKEY,
        sub_path: &[u16],
        is_non_packaged: bool,
        boot_ft: u64,
        running_exes: &HashSet<String>,
    ) -> bool {
        unsafe {
            let mut branch_key: HKEY = std::ptr::null_mut();
            if RegOpenKeyExW(root, sub_path.as_ptr(), 0, KEY_READ, &mut branch_key) != ERROR_SUCCESS
            {
                return false;
            }
            let mut active = false;
            let stop_name: Vec<u16> = "LastUsedTimeStop\0".encode_utf16().collect();
            let start_name: Vec<u16> = "LastUsedTimeStart\0".encode_utf16().collect();
            let mut idx: u32 = 0;
            loop {
                let mut name_buf = [0u16; 256];
                let mut name_len = name_buf.len() as u32;
                let rc = RegEnumKeyExW(
                    branch_key,
                    idx,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                if rc != ERROR_SUCCESS {
                    break;
                }
                idx += 1;
                let subkey_name =
                    String::from_utf16_lossy(&name_buf[..(name_len as usize).min(name_buf.len())]);
                let mut app_key: HKEY = std::ptr::null_mut();
                if RegOpenKeyExW(branch_key, name_buf.as_ptr(), 0, KEY_READ, &mut app_key)
                    == ERROR_SUCCESS
                {
                    let mut start_val: u64 = 0;
                    let mut stop_val: u64 = 1;
                    let mut ty: u32 = 0;
                    let mut sz: u32 = std::mem::size_of::<u64>() as u32;
                    let got_start = RegQueryValueExW(
                        app_key,
                        start_name.as_ptr(),
                        std::ptr::null_mut(),
                        &mut ty,
                        &mut start_val as *mut u64 as *mut u8,
                        &mut sz,
                    ) == ERROR_SUCCESS
                        && ty == REG_QWORD;
                    let mut sz2: u32 = std::mem::size_of::<u64>() as u32;
                    let got_stop = RegQueryValueExW(
                        app_key,
                        stop_name.as_ptr(),
                        std::ptr::null_mut(),
                        &mut ty,
                        &mut stop_val as *mut u64 as *mut u8,
                        &mut sz2,
                    ) == ERROR_SUCCESS
                        && ty == REG_QWORD;
                    RegCloseKey(app_key);
                    if got_start
                        && got_stop
                        && is_consent_entry_active(
                            &subkey_name,
                            is_non_packaged,
                            start_val,
                            stop_val,
                            boot_ft,
                            running_exes,
                        )
                    {
                        active = true;
                        break;
                    }
                }
            }
            RegCloseKey(branch_key);
            active
        }
    }

    let packaged: Vec<u16> =
        "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone\0"
            .encode_utf16()
            .collect();
    let non_packaged: Vec<u16> =
        "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone\\NonPackaged\0"
            .encode_utf16()
            .collect();
    unsafe {
        check_consent_branch(HKEY_CURRENT_USER, &packaged, false, boot_ft, running_exes)
            || check_consent_branch(HKEY_CURRENT_USER, &non_packaged, true, boot_ft, running_exes)
    }
}

#[cfg(not(windows))]
fn is_mic_in_use(_running_exes: &HashSet<String>) -> bool {
    false
}

#[cfg(windows)]
fn is_multi_monitor_docked() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CMONITORS};
    unsafe { GetSystemMetrics(SM_CMONITORS) > 1 }
}

#[cfg(not(windows))]
fn is_multi_monitor_docked() -> bool {
    false
}

#[cfg(windows)]
struct NvmlProbe {
    module: windows_sys::Win32::Foundation::HMODULE,
    device: *mut std::ffi::c_void,
    fn_util: Option<unsafe extern "C" fn(*mut std::ffi::c_void, *mut NvmlUtilization) -> i32>,
    fn_temp: Option<unsafe extern "C" fn(*mut std::ffi::c_void, u32, *mut u32) -> i32>,
    fn_shutdown: Option<unsafe extern "C" fn() -> i32>,
}

#[cfg(windows)]
unsafe impl Send for NvmlProbe {}

#[cfg(windows)]
#[repr(C)]
struct NvmlUtilization {
    gpu: u32,
    memory: u32,
}

#[cfg(windows)]
impl NvmlProbe {
    fn load() -> Self {
        use windows_sys::Win32::Foundation::FreeLibrary;
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        let wide: Vec<u16> = "nvml.dll\0".encode_utf16().collect();
        let module = unsafe { LoadLibraryW(wide.as_ptr()) };
        if module.is_null() {
            return Self::empty();
        }
        unsafe {
            let p_init = GetProcAddress(module, c"nvmlInit_v2".as_ptr() as *const u8);
            let p_handle = GetProcAddress(module, c"nvmlDeviceGetHandleByIndex_v2".as_ptr() as *const u8);
            let p_util = GetProcAddress(module, c"nvmlDeviceGetUtilizationRates".as_ptr() as *const u8);
            let p_temp = GetProcAddress(module, c"nvmlDeviceGetTemperature".as_ptr() as *const u8);
            let p_shut = GetProcAddress(module, c"nvmlShutdown".as_ptr() as *const u8);

            let (Some(f_init), Some(f_handle)) = (p_init, p_handle) else {
                FreeLibrary(module);
                return Self::empty();
            };

            let nvml_init: unsafe extern "C" fn() -> i32 = std::mem::transmute(f_init);
            let nvml_get_handle: unsafe extern "C" fn(u32, *mut *mut std::ffi::c_void) -> i32 =
                std::mem::transmute(f_handle);
            let fn_shutdown: Option<unsafe extern "C" fn() -> i32> =
                p_shut.map(|p| std::mem::transmute(p));

            if nvml_init() != 0 {
                FreeLibrary(module);
                return Self::empty();
            }
            let mut device = std::ptr::null_mut();
            if nvml_get_handle(0, &mut device) != 0 || device.is_null() {
                if let Some(s) = fn_shutdown {
                    s();
                }
                FreeLibrary(module);
                return Self::empty();
            }

            Self {
                module,
                device,
                fn_util: p_util.map(|p| std::mem::transmute(p)),
                fn_temp: p_temp.map(|p| std::mem::transmute(p)),
                fn_shutdown,
            }
        }
    }

    fn empty() -> Self {
        Self {
            module: std::ptr::null_mut(),
            device: std::ptr::null_mut(),
            fn_util: None,
            fn_temp: None,
            fn_shutdown: None,
        }
    }

    fn sample(&self) -> (Option<f64>, Option<f64>) {
        if self.device.is_null() {
            return (None, None);
        }
        let util = self.fn_util.and_then(|f| {
            let mut u = NvmlUtilization { gpu: 0, memory: 0 };
            if unsafe { f(self.device, &mut u) } == 0 {
                Some(f64::from(u.gpu))
            } else {
                None
            }
        });
        // NVML_TEMPERATURE_GPU = 0
        let temp = self.fn_temp.and_then(|f| {
            let mut t = 0u32;
            if unsafe { f(self.device, 0, &mut t) } == 0 && t > 0 {
                Some(f64::from(t))
            } else {
                None
            }
        });
        (util, temp)
    }
}

#[cfg(windows)]
impl Drop for NvmlProbe {
    fn drop(&mut self) {
        if !self.module.is_null() {
            unsafe {
                if let Some(s) = self.fn_shutdown {
                    s();
                }
                windows_sys::Win32::Foundation::FreeLibrary(self.module);
            }
        }
    }
}

#[cfg(not(windows))]
struct NvmlProbe;

#[cfg(not(windows))]
impl NvmlProbe {
    fn load() -> Self {
        Self
    }
    fn sample(&self) -> (Option<f64>, Option<f64>) {
        (None, None)
    }
}

#[cfg(windows)]
fn probe_audio_session(pid_to_exe: &HashMap<u32, String>) -> (bool, Option<String>) {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows_sys::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::core::{GUID, HRESULT};

    const CLSID_MM_DEVICE_ENUMERATOR: GUID = GUID {
        data1: 0xBCDE_0395,
        data2: 0xE52F,
        data3: 0x467C,
        data4: [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E],
    };
    const IID_IMM_DEVICE_ENUMERATOR: GUID = GUID {
        data1: 0xA956_64D2,
        data2: 0x9614,
        data3: 0x4F35,
        data4: [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6],
    };
    const IID_IAUDIO_METER_INFORMATION: GUID = GUID {
        data1: 0xC022_16F6,
        data2: 0x8C67,
        data3: 0x4B5B,
        data4: [0x9D, 0x00, 0xD0, 0x08, 0xE7, 0x3E, 0x00, 0x64],
    };
    const IID_IAUDIO_SESSION_MANAGER2: GUID = GUID {
        data1: 0x77AA_99A0,
        data2: 0x1BD6,
        data3: 0x484F,
        data4: [0x8B, 0xC7, 0x2C, 0x65, 0x4C, 0x9A, 0x9B, 0x6F],
    };
    const IID_IAUDIO_SESSION_CONTROL2: GUID = GUID {
        data1: 0xBFB7_FF88,
        data2: 0x7239,
        data3: 0x4FC9,
        data4: [0x8F, 0xA2, 0x07, 0xC9, 0x50, 0xBE, 0x9C, 0x6D],
    };

    #[repr(C)]
    struct RawComObj {
        vtable: *const *const c_void,
    }

    unsafe fn release_com(ptr: *mut c_void) {
        if !ptr.is_null() {
            unsafe {
                let vtbl = (*(ptr as *const RawComObj)).vtable;
                let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(*vtbl.add(2));
                release(ptr);
            }
        }
    }

    unsafe fn query_interface(ptr: *mut c_void, iid: &GUID) -> *mut c_void {
        if ptr.is_null() {
            return std::ptr::null_mut();
        }
        let mut out: *mut c_void = std::ptr::null_mut();
        unsafe {
            let vtbl = (*(ptr as *const RawComObj)).vtable;
            let qi: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(*vtbl.add(0));
            if qi(ptr, iid, &mut out) >= 0 {
                out
            } else {
                std::ptr::null_mut()
            }
        }
    }

    unsafe {
        let hr_init = CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32);
        let should_uninit = hr_init == S_OK || hr_init == S_FALSE;
        if hr_init < 0 && hr_init != RPC_E_CHANGED_MODE {
            return (false, None);
        }

        let mut enumerator: *mut c_void = std::ptr::null_mut();
        let hr_enum = CoCreateInstance(
            &CLSID_MM_DEVICE_ENUMERATOR,
            std::ptr::null_mut(),
            CLSCTX_ALL,
            &IID_IMM_DEVICE_ENUMERATOR,
            &mut enumerator,
        );
        if hr_enum < 0 || enumerator.is_null() {
            if should_uninit {
                CoUninitialize();
            }
            return (false, None);
        }

        let mut device: *mut c_void = std::ptr::null_mut();
        let vtbl_enum = (*(enumerator as *const RawComObj)).vtable;
        let get_default: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(*vtbl_enum.add(4));
        // eRender = 0, eMultimedia = 1
        let hr_dev = get_default(enumerator, 0, 1, &mut device);
        release_com(enumerator);

        if hr_dev < 0 || device.is_null() {
            if should_uninit {
                CoUninitialize();
            }
            return (false, None);
        }

        let vtbl_dev = (*(device as *const RawComObj)).vtable;
        let activate: unsafe extern "system" fn(
            *mut c_void,
            *const GUID,
            u32,
            *mut c_void,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(*vtbl_dev.add(3));

        // 1) Device-level peak meter
        let mut playing = false;
        let mut meter: *mut c_void = std::ptr::null_mut();
        if activate(
            device,
            &IID_IAUDIO_METER_INFORMATION,
            CLSCTX_ALL,
            std::ptr::null_mut(),
            &mut meter,
        ) >= 0
            && !meter.is_null()
        {
            let mut peak: f32 = 0.0;
            let vtbl_meter = (*(meter as *const RawComObj)).vtable;
            let get_peak: unsafe extern "system" fn(*mut c_void, *mut f32) -> HRESULT =
                std::mem::transmute(*vtbl_meter.add(3));
            if get_peak(meter, &mut peak) >= 0 && peak > 0.0005 {
                playing = true;
            }
            release_com(meter);
        }

        // 2) Per-session audio attribution via IAudioSessionManager2
        let mut best_peak: f32 = 0.0005;
        let mut audio_app: Option<String> = None;
        let mut mgr2: *mut c_void = std::ptr::null_mut();
        if playing
            && activate(
                device,
                &IID_IAUDIO_SESSION_MANAGER2,
                CLSCTX_ALL,
                std::ptr::null_mut(),
                &mut mgr2,
            ) >= 0
            && !mgr2.is_null()
        {
            let mut sess_enum: *mut c_void = std::ptr::null_mut();
            let vtbl_mgr2 = (*(mgr2 as *const RawComObj)).vtable;
            // IAudioSessionManager2::GetSessionEnumerator is slot 5 (IUnknown 0..2, AudioSessionMgr 3..4, Mgr2 5)
            let get_enum: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(*vtbl_mgr2.add(5));
            if get_enum(mgr2, &mut sess_enum) >= 0 && !sess_enum.is_null() {
                let mut count: i32 = 0;
                let vtbl_se = (*(sess_enum as *const RawComObj)).vtable;
                let get_count: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT =
                    std::mem::transmute(*vtbl_se.add(3));
                let get_session: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> HRESULT =
                    std::mem::transmute(*vtbl_se.add(4));
                if get_count(sess_enum, &mut count) >= 0 {
                    for idx in 0..count.min(64) {
                        let mut ctrl: *mut c_void = std::ptr::null_mut();
                        if get_session(sess_enum, idx, &mut ctrl) < 0 || ctrl.is_null() {
                            continue;
                        }
                        let sess_meter = query_interface(ctrl, &IID_IAUDIO_METER_INFORMATION);
                        let mut sess_peak: f32 = 0.0;
                        if !sess_meter.is_null() {
                            let vtbl_sm = (*(sess_meter as *const RawComObj)).vtable;
                            let get_sp: unsafe extern "system" fn(*mut c_void, *mut f32) -> HRESULT =
                                std::mem::transmute(*vtbl_sm.add(3));
                            let _ = get_sp(sess_meter, &mut sess_peak);
                            release_com(sess_meter);
                        }
                        if sess_peak > best_peak {
                            let ctrl2 = query_interface(ctrl, &IID_IAUDIO_SESSION_CONTROL2);
                            if !ctrl2.is_null() {
                                let mut pid: u32 = 0;
                                let vtbl_c2 = (*(ctrl2 as *const RawComObj)).vtable;
                                // IAudioSessionControl2::GetProcessId is slot 14
                                let get_pid: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT =
                                    std::mem::transmute(*vtbl_c2.add(14));
                                if get_pid(ctrl2, &mut pid) >= 0 && pid > 0 {
                                    if let Some(exe) = pid_to_exe.get(&pid) {
                                        best_peak = sess_peak;
                                        audio_app = Some(exe.clone());
                                    }
                                }
                                release_com(ctrl2);
                            }
                        }
                        release_com(ctrl);
                    }
                }
                release_com(sess_enum);
            }
            release_com(mgr2);
        }

        release_com(device);
        if should_uninit {
            CoUninitialize();
        }
        (playing, audio_app)
    }
}

#[cfg(not(windows))]
fn probe_audio_session(_pid_to_exe: &HashMap<u32, String>) -> (bool, Option<String>) {
    (false, None)
}

fn sanitize_exe_name(raw: &str) -> String {
    Path::new(raw)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(raw)
        .trim()
        .to_owned()
}

fn is_lock_screen_exe(name: &str) -> bool {
    name.eq_ignore_ascii_case("LockApp.exe") || name.eq_ignore_ascii_case("LogonUI.exe")
}

/// Returns the foreground executable filename only (never window titles or paths),
/// elapsed idle milliseconds since last input (never keystrokes), and lock-screen state.
#[cfg(windows)]
pub fn sample_windows_activity() -> (Option<String>, u64, bool) {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::{
            StationsAndDesktops::{CloseDesktop, OpenInputDesktop},
            SystemInformation::GetTickCount,
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
        },
        UI::{
            Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
            WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
        },
    };

    const DESKTOP_SWITCHDESKTOP: u32 = 0x0100;

    let desktop_locked = unsafe {
        let hdesk = OpenInputDesktop(0, 0, DESKTOP_SWITCHDESKTOP);
        if hdesk.is_null() {
            true
        } else {
            CloseDesktop(hdesk);
            false
        }
    };

    let idle_ms = unsafe {
        let mut lii = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if GetLastInputInfo(&mut lii) != 0 {
            GetTickCount().wrapping_sub(lii.dwTime) as u64
        } else {
            0
        }
    };

    let raw_app = if desktop_locked {
        None
    } else {
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                None
            } else {
                let mut pid: u32 = 0;
                GetWindowThreadProcessId(hwnd, &mut pid);
                if pid == 0 {
                    None
                } else {
                    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                    if handle.is_null() {
                        None
                    } else {
                        let mut buf = [0u16; 512];
                        let mut len = buf.len() as u32;
                        let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len);
                        CloseHandle(handle);
                        if ok != 0 && len > 0 {
                            let full = String::from_utf16_lossy(&buf[..len as usize]);
                            let name = sanitize_exe_name(&full);
                            if name.is_empty() { None } else { Some(name) }
                        } else {
                            None
                        }
                    }
                }
            }
        }
    };

    // On Windows 11, Win+L often renders LockApp.exe on the user desktop instead of
    // switching away from the input desktop; treat LockApp.exe / LogonUI.exe as locked.
    let is_locked = desktop_locked || raw_app.as_deref().is_some_and(is_lock_screen_exe);
    let active_app = if is_locked { None } else { raw_app };

    (active_app, idle_ms, is_locked)
}

#[cfg(not(windows))]
pub fn sample_windows_activity() -> (Option<String>, u64, bool) {
    (None, 0, false)
}

/// Spawns an invisible Win32 message loop thread listening for `WM_POWERBROADCAST`
/// (`PBT_APMSUSPEND`, `PBT_APMRESUMEAUTOMATIC`, `PBT_APMRESUMESUSPEND`, `GUID_CONSOLE_DISPLAY_STATE`).
/// Returns `(rx, shutdown_handle)`.
#[cfg(windows)]
pub fn spawn_power_listener() -> (mpsc::UnboundedReceiver<PowerEvent>, PowerListenerGuard) {
    use std::sync::OnceLock;
    use windows_sys::{
        core::GUID,
        Win32::{
            Foundation::{HWND, LPARAM, LRESULT, WPARAM},
            System::{
                LibraryLoader::GetModuleHandleW,
                Power::{
                    POWERBROADCAST_SETTING, RegisterPowerSettingNotification,
                    UnregisterPowerSettingNotification,
                },
            },
            UI::WindowsAndMessaging::{
                CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DestroyWindow,
                DispatchMessageW, ENDSESSION_LOGOFF, GetMessageW, MSG, PBT_APMRESUMEAUTOMATIC,
                PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, PBT_POWERSETTINGCHANGE, PostQuitMessage,
                RegisterClassW, TranslateMessage, WM_CLOSE, WM_DESTROY, WM_ENDSESSION,
                WM_POWERBROADCAST, WM_QUERYENDSESSION, WNDCLASSW, WS_OVERLAPPED,
            },
        },
    };

    // GUID_CONSOLE_DISPLAY_STATE = {6FE69556-704A-47A0-8F24-C28D936FDA47}
    const GUID_CONSOLE_DISPLAY_STATE: GUID = GUID {
        data1: 0x6FE6_9556,
        data2: 0x704A,
        data3: 0x47A0,
        data4: [0x8F, 0x24, 0xC2, 0x8D, 0x93, 0x6F, 0xDA, 0x47],
    };

    fn same_guid(a: &GUID, b: &GUID) -> bool {
        a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
    }

    static POWER_TX: OnceLock<mpsc::UnboundedSender<PowerEvent>> = OnceLock::new();

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_POWERBROADCAST => {
                if let Some(tx) = POWER_TX.get() {
                    let (wall_ms, tz_offset_secs) = local_now();
                    let wp = wparam as u32;
                    match wp {
                        PBT_APMSUSPEND => {
                            let _ = tx.send(PowerEvent::Suspend {
                                wall_ms,
                                tz_offset_secs,
                            });
                        }
                        PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => {
                            let _ = tx.send(PowerEvent::Resume {
                                wall_ms,
                                tz_offset_secs,
                            });
                        }
                        PBT_POWERSETTINGCHANGE if lparam != 0 => {
                            let setting = unsafe { &*(lparam as *const POWERBROADCAST_SETTING) };
                            if same_guid(&setting.PowerSetting, &GUID_CONSOLE_DISPLAY_STATE)
                                && setting.DataLength >= 4
                            {
                                let data = unsafe {
                                    std::slice::from_raw_parts(
                                        setting.Data.as_ptr(),
                                        setting.DataLength as usize,
                                    )
                                };
                                let state = u32::from_ne_bytes([data[0], data[1], data[2], data[3]]);
                                if state == 0 {
                                    let _ = tx.send(PowerEvent::DisplayOff { wall_ms });
                                } else {
                                    let _ = tx.send(PowerEvent::DisplayOn);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                1
            }
            WM_QUERYENDSESSION => {
                // Approve shutdown query without modifying state (shutdown can still be cancelled).
                1
            }
            WM_ENDSESSION => {
                if let Some(tx) = POWER_TX.get() {
                    if wparam == 0 {
                        let _ = tx.send(PowerEvent::EndSessionCancelled);
                    } else {
                        let (wall_ms, tz_offset_secs) = local_now();
                        let is_logoff = (lparam as u32 & ENDSESSION_LOGOFF) != 0;
                        let ack = SessionEndAck::new();
                        if tx
                            .send(PowerEvent::SessionEnding {
                                wall_ms,
                                tz_offset_secs,
                                is_logoff,
                                ack: Some(ack.clone()),
                            })
                            .is_ok()
                        {
                            // Wait briefly (< 2s, no ShutdownBlockReasonCreate) for SQLite write + quick flush.
                            ack.wait_timeout(std::time::Duration::from_millis(1500));
                        }
                    }
                }
                0
            }
            WM_CLOSE => {
                unsafe { DestroyWindow(hwnd) };
                0
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    let (tx, rx) = mpsc::unbounded_channel();
    let _ = POWER_TX.set(tx);

    let (hwnd_tx, hwnd_rx) = std::sync::mpsc::channel::<isize>();
    let join = std::thread::spawn(move || unsafe {
        let class_name: Vec<u16> = "PersonalTelemetryPowerMsg\0".encode_utf16().collect();
        let hinstance = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&wc);

        // Invisible top-level window (null parent, no WS_VISIBLE) receives WM_POWERBROADCAST.
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            let _ = hwnd_tx.send(0);
            return;
        }

        let power_reg = RegisterPowerSettingNotification(
            hwnd as _,
            &GUID_CONSOLE_DISPLAY_STATE,
            DEVICE_NOTIFY_WINDOW_HANDLE,
        );
        let _ = hwnd_tx.send(hwnd as isize);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if power_reg != 0 {
            UnregisterPowerSettingNotification(power_reg);
        }
    });

    let hwnd_raw = hwnd_rx.recv().unwrap_or(0);
    (
        rx,
        PowerListenerGuard {
            hwnd_raw,
            join: Some(join),
        },
    )
}

#[cfg(not(windows))]
pub fn spawn_power_listener() -> (mpsc::UnboundedReceiver<PowerEvent>, PowerListenerGuard) {
    let (_tx, rx) = mpsc::unbounded_channel();
    (rx, PowerListenerGuard {})
}

pub struct PowerListenerGuard {
    #[cfg(windows)]
    hwnd_raw: isize,
    #[cfg(windows)]
    join: Option<std::thread::JoinHandle<()>>,
}

impl Drop for PowerListenerGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::{
                Foundation::HWND,
                UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE},
            };
            if self.hwnd_raw != 0 {
                unsafe {
                    PostMessageW(self.hwnd_raw as HWND, WM_CLOSE, 0, 0);
                }
            }
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_windows_lock_screen_executables() {
        assert!(is_lock_screen_exe("LockApp.exe"));
        assert!(is_lock_screen_exe("lockapp.exe"));
        assert!(is_lock_screen_exe("LogonUI.exe"));
        assert!(!is_lock_screen_exe("brave.exe"));
    }

    #[test]
    fn guards_against_stuck_consent_store_mic_flags() {
        let mut running = HashSet::new();
        running.insert("zoom.exe".to_owned());
        let boot_ft = 1_000_000u64;

        // Pre-boot crashed app with stop == 0 is ignored as stale.
        assert!(!is_consent_entry_active(
            "C:#Program Files#Zoom#bin#Zoom.exe",
            true,
            900_000,
            0,
            boot_ft,
            &running
        ));
        // Exe no longer running (crashed without clearing stop_val) is ignored.
        assert!(!is_consent_entry_active(
            "C:#Program Files#Teams#Teams.exe",
            true,
            1_000_500,
            0,
            boot_ft,
            &running
        ));
        // Cleanly stopped entry is inactive.
        assert!(!is_consent_entry_active(
            "C:#Program Files#Zoom#bin#Zoom.exe",
            true,
            1_000_500,
            1_000_600,
            boot_ft,
            &running
        ));
        // Post-boot running process with stop == 0 is active.
        assert!(is_consent_entry_active(
            "C:#Program Files#Zoom#bin#Zoom.exe",
            true,
            1_000_500,
            0,
            boot_ft,
            &running
        ));
    }
}
