// vsdevnode — creates the ROOT\VoiceStudioMic software device node so PnP binds
// our VoiceStudioMic.inf driver (equivalent of `devcon install VoiceStudioMic.inf ROOT\VoiceStudioMic`).
// Build: rustc -C opt-level=3 driver/tools/vsdevnode.rs -o driver/packaging/vsdevnode.exe
// Run elevated after `pnputil /add-driver VoiceStudioMic.inf /install`.

use std::ffi::c_void;
use std::ptr;

type HswDevice = *mut c_void;
type Handle = *mut c_void;

#[repr(C)]
struct SwDeviceCreateInfo {
    cb_size: u32,
    psz_instance_id: *const u16,
    pszz_hardware_ids: *const u16,
    pszz_compatible_ids: *const u16,
    p_container_id: *const c_void,
    capability_flags: u32,
    psz_device_description: *const u16,
    psz_device_location: *const u16,
    p_security_descriptor: *const c_void,
}

type SwDeviceCreateCallback = extern "system" fn(
    h_sw_device: HswDevice,
    create_result: i32,
    p_context: *mut c_void,
    psz_device_instance_id: *const u16,
);

#[link(name = "Swdevice")]
extern "system" {
    fn SwDeviceCreate(
        psz_enumerator_name: *const u16,
        psz_parent_device_instance: *const u16,
        p_create_info: *const SwDeviceCreateInfo,
        c_property_count: u32,
        p_properties: *const c_void,
        p_callback: SwDeviceCreateCallback,
        p_context: *mut c_void,
        ph_sw_device: *mut HswDevice,
    ) -> i32;
    fn SwDeviceSetLifetime(h_sw_device: HswDevice, lifetime: i32) -> i32;
    fn SwDeviceClose(h_sw_device: HswDevice);
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateEventW(
        lp_event_attributes: *const c_void,
        b_manual_reset: i32,
        b_initial_state: i32,
        lp_name: *const u16,
    ) -> Handle;
    fn SetEvent(h_event: Handle) -> i32;
    fn WaitForSingleObject(h_handle: Handle, dw_milliseconds: u32) -> u32;
    fn CloseHandle(h_object: Handle) -> i32;
}

const SW_DEVICE_CAPABILITIES_REMOVABLE: u32 = 0x1;
const SW_DEVICE_CAPABILITIES_SILENT_INSTALL: u32 = 0x2;
const SW_DEVICE_CAPABILITIES_DRIVER_REQUIRED: u32 = 0x8;
// SWDeviceLifetimeParentPresent = 1 keeps the device node alive independently of this helper process!
const SW_DEVICE_LIFETIME_PARENT_PRESENT: i32 = 1;

struct CallbackCtx {
    event: Handle,
    hr: i32,
}

extern "system" fn on_device_created(
    _h_sw_device: HswDevice,
    create_result: i32,
    p_context: *mut c_void,
    _psz_device_instance_id: *const u16,
) {
    unsafe {
        let ctx = &mut *(p_context as *mut CallbackCtx);
        ctx.hr = create_result;
        SetEvent(ctx.event);
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Multi-string (REG_MULTI_SZ) UTF-16 buffer terminated by double NUL.
fn wide_multi(s: &str) -> Vec<u16> {
    s.encode_utf16()
        .chain(std::iter::once(0))
        .chain(std::iter::once(0))
        .collect()
}

fn main() {
    let enumerator = wide("VoiceStudio");
    let parent = wide("HTREE\\ROOT\\0");
    let instance_id = wide("VoiceStudioMic");
    let hw_ids = wide_multi("ROOT\\VoiceStudioMic");
    let desc = wide("Voice Studio Microphone");

    let info = SwDeviceCreateInfo {
        cb_size: std::mem::size_of::<SwDeviceCreateInfo>() as u32,
        psz_instance_id: instance_id.as_ptr(),
        pszz_hardware_ids: hw_ids.as_ptr(),
        pszz_compatible_ids: ptr::null(),
        p_container_id: ptr::null(),
        capability_flags: SW_DEVICE_CAPABILITIES_REMOVABLE
            | SW_DEVICE_CAPABILITIES_SILENT_INSTALL
            | SW_DEVICE_CAPABILITIES_DRIVER_REQUIRED,
        psz_device_description: desc.as_ptr(),
        psz_device_location: ptr::null(),
        p_security_descriptor: ptr::null(),
    };

    unsafe {
        let event = CreateEventW(ptr::null(), 1, 0, ptr::null());
        if event.is_null() {
            eprintln!("CreateEventW failed");
            std::process::exit(1);
        }
        let mut ctx = CallbackCtx { event, hr: -1 };
        let mut h_dev: HswDevice = ptr::null_mut();

        let hr = SwDeviceCreate(
            enumerator.as_ptr(),
            parent.as_ptr(),
            &info,
            0,
            ptr::null(),
            on_device_created,
            &mut ctx as *mut CallbackCtx as *mut c_void,
            &mut h_dev,
        );
        if hr < 0 {
            eprintln!("SwDeviceCreate failed: HRESULT 0x{:08X}", hr as u32);
            CloseHandle(event);
            std::process::exit(1);
        }

        WaitForSingleObject(event, 15_000);
        if ctx.hr < 0 {
            eprintln!(
                "SwDeviceCreate callback failed: HRESULT 0x{:08X}",
                ctx.hr as u32
            );
            SwDeviceClose(h_dev);
            CloseHandle(event);
            std::process::exit(1);
        }

        // Persist node lifetime to parent (ROOT) so closing vsdevnode.exe doesn't tear down the mic!
        let hr_life = SwDeviceSetLifetime(h_dev, SW_DEVICE_LIFETIME_PARENT_PRESENT);
        if hr_life < 0 {
            eprintln!(
                "SwDeviceSetLifetime failed: HRESULT 0x{:08X}",
                hr_life as u32
            );
            SwDeviceClose(h_dev);
            CloseHandle(event);
            std::process::exit(1);
        }

        SwDeviceClose(h_dev);
        CloseHandle(event);
        println!("Voice Studio virtual microphone device node created and persisted.");
    }
}
