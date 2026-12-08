// SPDX-License-Identifier: GPL-3.0-or-later
//! Peak level of a process's sound on the default output (Windows audio session meter): what
//! the player would hear, measured without speakers.

use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator,
    eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::Interface;

/// The highest peak among `pid`'s audio sessions (0..1), or `None` if it has none.
#[must_use]
pub fn peak(pid: u32) -> Option<f32> {
    // SAFETY: COM calls on this thread, interfaces released on drop.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None).ok()?;
        let sessions = manager.GetSessionEnumerator().ok()?;
        let mut best: Option<f32> = None;
        for i in 0..sessions.GetCount().ok()? {
            let Ok(control) = sessions.GetSession(i) else {
                continue;
            };
            let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
                continue;
            };
            if control2.GetProcessId().ok() != Some(pid) {
                continue;
            }
            if let Ok(meter) = control.cast::<IAudioMeterInformation>()
                && let Ok(p) = meter.GetPeakValue()
            {
                best = Some(best.map_or(p, |b: f32| b.max(p)));
            }
        }
        best
    }
}
