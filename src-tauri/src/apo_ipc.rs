//! Lock-free cross-session shared-memory bridge between the Voice Studio UI
//! (Session 1 user process) and `voice_studio_vst.dll` running inside Windows
//! `audiodg.exe` / Equalizer APO (Session 0 `NT AUTHORITY\LOCAL SERVICE`).
//!
//! Supports up to 31 full parametric Peace-style EQ bands (`Fc`, `Gain ±30 dB`, `Q`)
//! plus all live AI & 10K Studio vocal controls with nanosecond updates.

use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const IPC_MAGIC: u32 = 0x5653_4150; // "VSAP"
pub const IPC_VERSION: u32 = 2;
pub const IPC_MAX_EQ_BANDS: usize = 31;

#[repr(C)]
pub struct ApoSharedState {
    pub magic: AtomicU32,
    pub version: AtomicU32,

    // --- Live parameters written by Voice Studio UI ---
    pub param_seq: AtomicU32,
    pub mode_enhanced: AtomicU32,                         // 0 = RAW, 1 = ENHANCED
    pub blend_permille: AtomicU32,                        // 0..1000
    pub smart_gate: AtomicU32,                            // 0 or 1
    pub studio_on: AtomicU32,                             // 0 or 1
    pub preset_id: AtomicU32,                             // index into dsp::PRESET_NAMES
    pub warmth_permille: AtomicU32,                       // 0..1000
    pub air_permille: AtomicU32,                          // 0..1000
    pub auto_gain: AtomicU32,                             // 0 or 1
    pub mic_eq_enabled: AtomicU32,                        // 0 or 1
    pub mic_eq_auto_headroom: AtomicU32,                  // 0 or 1
    pub mic_eq_band_count: AtomicU32,                     // 1..=31
    pub mic_eq_preamp_milli_db: AtomicI32,                // dB * 1000 (-30000..+30000)
    pub mic_eq_freqs_deci_hz: [AtomicU32; IPC_MAX_EQ_BANDS],  // Hz * 10 (e.g. 21.0 Hz -> 210)
    pub mic_eq_gains_milli_db: [AtomicI32; IPC_MAX_EQ_BANDS], // dB * 1000
    pub mic_eq_qs_milli: [AtomicU32; IPC_MAX_EQ_BANDS],       // Q * 1000 (e.g. 0.5 -> 500)

    // --- Live real-time telemetry written by VST inside audiodg.exe ---
    pub heartbeat_seq: AtomicU32,
    pub last_tick_ms: AtomicU64,
    pub sample_rate: AtomicU32,
    pub in_rms_bits: AtomicU32,
    pub in_peak_bits: AtomicU32,
    pub out_rms_bits: AtomicU32,
    pub out_peak_bits: AtomicU32,
    pub noise_removed_bits: AtomicU32,
    pub gr_db_bits: AtomicU32,
    pub agc_db_bits: AtomicU32,
    pub vad_bits: AtomicU32,
    pub gate_open: AtomicU32,
    pub proc_ms_bits: AtomicU32,
}

impl ApoSharedState {
    pub fn init_defaults(&self) {
        if self.magic.load(Ordering::Acquire) == IPC_MAGIC
            && self.version.load(Ordering::Acquire) == IPC_VERSION
        {
            return;
        }
        self.mode_enhanced.store(1, Ordering::Relaxed);
        self.blend_permille.store(1000, Ordering::Relaxed);
        self.smart_gate.store(1, Ordering::Relaxed);
        self.studio_on.store(1, Ordering::Relaxed);
        self.preset_id.store(0, Ordering::Relaxed);
        self.warmth_permille.store(550, Ordering::Relaxed);
        self.air_permille.store(550, Ordering::Relaxed);
        self.auto_gain.store(1, Ordering::Relaxed);
        self.mic_eq_enabled.store(0, Ordering::Relaxed);
        self.mic_eq_auto_headroom.store(0, Ordering::Relaxed);
        self.mic_eq_band_count.store(13, Ordering::Relaxed);
        self.mic_eq_preamp_milli_db.store(0, Ordering::Relaxed);

        const DEF_F: [u32; 13] = [
            100, 210, 420, 830, 1660, 3330, 5770, 10000, 20000, 40000, 80000, 160000, 200000,
        ];
        for i in 0..IPC_MAX_EQ_BANDS {
            let f = DEF_F.get(i).copied().unwrap_or(10000);
            self.mic_eq_freqs_deci_hz[i].store(f, Ordering::Relaxed);
            self.mic_eq_gains_milli_db[i].store(0, Ordering::Relaxed);
            self.mic_eq_qs_milli[i].store(1000, Ordering::Relaxed);
        }
        self.in_rms_bits
            .store((-100.0f32).to_bits(), Ordering::Relaxed);
        self.in_peak_bits
            .store((-100.0f32).to_bits(), Ordering::Relaxed);
        self.out_rms_bits
            .store((-100.0f32).to_bits(), Ordering::Relaxed);
        self.out_peak_bits
            .store((-100.0f32).to_bits(), Ordering::Relaxed);
        self.version.store(IPC_VERSION, Ordering::Relaxed);
        self.magic.store(IPC_MAGIC, Ordering::Release);
    }

    pub fn is_vst_streaming(&self, max_age_ms: u64) -> bool {
        if self.magic.load(Ordering::Acquire) != IPC_MAGIC {
            return false;
        }
        let last = self.last_tick_ms.load(Ordering::Relaxed);
        if last == 0 {
            return false;
        }
        let now = now_epoch_ms();
        now.saturating_sub(last) <= max_age_ms
    }
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn ipc_file_path() -> PathBuf {
    let public_dir = std::env::var("PUBLIC").unwrap_or_else(|_| "C:\\Users\\Public".to_string());
    PathBuf::from(public_dir)
        .join("VoiceStudio")
        .join("live_ipc_v2.bin")
}

#[cfg(windows)]
mod win_mmap {
    use super::*;
    use core::ffi::c_void;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    const OPEN_ALWAYS: u32 = 4;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const PAGE_READWRITE: u32 = 0x04;
    const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *const c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: *const c_void,
        ) -> *mut c_void;
        fn SetFilePointerEx(
            h_file: *mut c_void,
            li_distance_to_move: i64,
            lp_new_file_pointer: *mut i64,
            dw_move_method: u32,
        ) -> i32;
        fn SetEndOfFile(h_file: *mut c_void) -> i32;
        fn GetFileSizeEx(h_file: *mut c_void, lp_file_size: *mut i64) -> i32;
        fn CreateFileMappingW(
            h_file: *mut c_void,
            lp_file_mapping_attributes: *const c_void,
            fl_protect: u32,
            dw_maximum_size_high: u32,
            dw_maximum_size_low: u32,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn MapViewOfFile(
            h_file_mapping_object: *mut c_void,
            dw_desired_access: u32,
            dw_file_offset_high: u32,
            dw_file_offset_low: u32,
            dw_number_of_bytes_to_map: usize,
        ) -> *mut c_void;
        fn UnmapViewOfFile(lp_base_address: *const c_void) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    pub struct SharedMmap {
        file: *mut c_void,
        mapping: *mut c_void,
        view: *mut ApoSharedState,
    }

    unsafe impl Send for SharedMmap {}
    unsafe impl Sync for SharedMmap {}

    impl SharedMmap {
        pub fn open_or_create() -> Option<Self> {
            let path = ipc_file_path();
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let wide: Vec<u16> = path
                .as_os_str()
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();

            let needed = std::mem::size_of::<ApoSharedState>().max(1024) as i64;
            unsafe {
                let file = CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null(),
                    OPEN_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    std::ptr::null(),
                );
                if file as isize == INVALID_HANDLE_VALUE || file.is_null() {
                    return None;
                }
                let mut cur_size = 0i64;
                if GetFileSizeEx(file, &mut cur_size) != 0 && cur_size < needed {
                    let _ = SetFilePointerEx(file, needed, std::ptr::null_mut(), 0);
                    let _ = SetEndOfFile(file);
                }

                let mapping = CreateFileMappingW(
                    file,
                    std::ptr::null(),
                    PAGE_READWRITE,
                    0,
                    needed as u32,
                    std::ptr::null(),
                );
                if mapping.is_null() {
                    CloseHandle(file);
                    return None;
                }
                let view = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, needed as usize)
                    as *mut ApoSharedState;
                if view.is_null() {
                    CloseHandle(mapping);
                    CloseHandle(file);
                    return None;
                }
                (*view).init_defaults();
                Some(Self {
                    file,
                    mapping,
                    view,
                })
            }
        }

        #[inline(always)]
        pub fn state(&self) -> &ApoSharedState {
            unsafe { &*self.view }
        }
    }

    impl Drop for SharedMmap {
        fn drop(&mut self) {
            unsafe {
                if !self.view.is_null() {
                    UnmapViewOfFile(self.view as *const c_void);
                }
                if !self.mapping.is_null() {
                    CloseHandle(self.mapping);
                }
                if !self.file.is_null() && self.file as isize != INVALID_HANDLE_VALUE {
                    CloseHandle(self.file);
                }
            }
        }
    }
}

#[cfg(windows)]
pub use win_mmap::SharedMmap;
