//! Virtual microphone backend abstraction.
//!
//! Preferred backend: our own kernel driver (VoiceStudioMic — see driver/).
//! Temporary development fallback: VB-CABLE, fully automated (detect, install,
//! route, remember) and removed without ceremony once the signed driver ships.

use crate::engine::Engine;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Backend {
    OwnDriver, // VoiceStudioMic loaded; app pushes via vsmic transport
    VbCable,   // temporary fallback: WASAPI render into "CABLE Input"
    None,      // nothing installed yet -> "Setup Required"
}

pub struct BackendInfo {
    pub backend: Backend,
    pub ready: bool,
    /// Playback endpoint the app streams into (VB-CABLE path only).
    pub playback_device: Option<String>,
    /// Endpoint the user selects as a microphone in other apps.
    pub capture_name: Option<String>,
}

static INSTALL_STATE: AtomicU8 = AtomicU8::new(0); // 0 idle, 1 running, 2 done, 3 error

pub fn install_state() -> u8 {
    INSTALL_STATE.load(Ordering::SeqCst)
}

pub fn set_install_state(v: u8) {
    INSTALL_STATE.store(v, Ordering::SeqCst);
}

/// Detects which backend is available right now.
pub fn detect() -> BackendInfo {
    let lists = Engine::list_devices();

    // Preferred: our own kernel driver (matches INF FriendlyName or PnP Output label).
    let own_capture = lists
        .inputs
        .iter()
        .find(|d| {
            d.name.contains("Voice Studio Microphone") || d.name.contains("Voice Studio (Output)")
        })
        .map(|d| d.name.clone());
    if let Some(cap_name) = own_capture {
        if crate::vsmic::is_driver_present() {
            return BackendInfo {
                backend: Backend::OwnDriver,
                ready: true,
                playback_device: None,
                capture_name: Some(cap_name),
            };
        }
    }

    // Fallback: VB-CABLE.
    let cable_in = lists
        .outputs
        .iter()
        .find(|d| d.name.contains("CABLE Input"))
        .map(|d| d.name.clone());
    if let Some(cin) = cable_in {
        let capture_dev = lists
            .inputs
            .iter()
            .find(|d| d.name.contains("CABLE Output"))
            .map(|d| d.name.clone());
        return BackendInfo {
            backend: Backend::VbCable,
            ready: capture_dev.is_some(),
            playback_device: Some(cin),
            capture_name: Some(
                capture_dev.unwrap_or_else(|| "CABLE Output (VB-Audio Virtual Cable)".into()),
            ),
        };
    }

    BackendInfo {
        backend: Backend::None,
        ready: false,
        playback_device: None,
        capture_name: None,
    }
}

/// Returns the virtual-output device the processed stream should use right
/// now, or None when no WASAPI sink is needed (own driver) / available.
/// An empty-string result is the sentinel for "clear the manual override".
pub fn auto_route_target(current: &Option<String>) -> Option<String> {
    let info = detect();
    match info.backend {
        Backend::OwnDriver => {
            // own driver path bypasses WASAPI sinks entirely
            if current.is_some() {
                Some(String::new())
            } else {
                None
            }
        }
        Backend::VbCable => {
            let target = info.playback_device.clone()?;
            match current {
                Some(c) if c.contains("CABLE Input") => None, // already correct
                _ => Some(target),
            }
        }
        Backend::None => match current {
            // Clear stale VB-CABLE routing if VB-CABLE was uninstalled
            Some(c) if c.contains("CABLE Input") => Some(String::new()),
            _ => None,
        },
    }
}
