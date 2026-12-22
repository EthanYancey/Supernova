use xcap::Window;

use crate::{CaptureBackend, CaptureBackendError, CapturedFrame, PrivacyContext};

pub(crate) struct ObservedWindow {
    window: Window,
    context: PrivacyContext,
}

#[derive(Debug, Clone, Copy)]
struct PrivacyInspection {
    verified: bool,
    secure_input_active: bool,
    lock_screen_active: bool,
    system_authorization_active: bool,
    protected_content_active: bool,
}

pub(crate) struct XcapWindowBackend;

impl Default for XcapWindowBackend {
    fn default() -> Self {
        Self
    }
}

impl XcapWindowBackend {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl CaptureBackend for XcapWindowBackend {
    type Observation = ObservedWindow;

    fn observe(&mut self) -> Result<Option<Self::Observation>, CaptureBackendError> {
        let windows = Window::all().map_err(|error| CaptureBackendError::new(error.to_string()))?;
        let Some(window) = windows.into_iter().find(|window| {
            window.is_focused().unwrap_or(false) && !window.is_minimized().unwrap_or(true)
        }) else {
            return Ok(None);
        };

        let window_id = window
            .id()
            .map_err(|error| CaptureBackendError::new(error.to_string()))?;
        let application_id = window
            .app_name()
            .map_err(|error| CaptureBackendError::new(error.to_string()))?;
        let title = window
            .title()
            .map_err(|error| CaptureBackendError::new(error.to_string()))?;
        let inspection = platform_privacy_inspection(window_id);
        let context = if inspection.verified {
            PrivacyContext::observed(&application_id, window_id.to_string())
        } else {
            PrivacyContext::unknown(&application_id, window_id.to_string())
        }
        .with_title(title)
        .with_secure_input_active(inspection.secure_input_active)
        .with_lock_screen_active(inspection.lock_screen_active)
        .with_system_authorization_active(inspection.system_authorization_active)
        .with_protected_content_active(inspection.protected_content_active);

        Ok(Some(ObservedWindow { window, context }))
    }

    fn privacy_context<'a>(&self, observation: &'a Self::Observation) -> &'a PrivacyContext {
        &observation.context
    }

    fn capture(
        &mut self,
        observation: Self::Observation,
        now_ms: u64,
    ) -> Result<CapturedFrame, CaptureBackendError> {
        let image = observation
            .window
            .capture_image()
            .map_err(|error| CaptureBackendError::new(error.to_string()))?;
        let width = image.width();
        let height = image.height();
        let pixels = image.into_raw();
        CapturedFrame::from_rgba(now_ms, width, height, pixels, Some(observation.context))
            .map_err(|error| CaptureBackendError::new(error.to_string()))
    }
}

#[cfg(target_os = "macos")]
fn platform_privacy_inspection(window_id: u32) -> PrivacyInspection {
    let secure_input_active = platform_secure_input_active();
    let lock_screen = platform_lock_screen_state();
    let window_sharing = platform_window_sharing_state(window_id);
    let protected_content = macos_window_sharing_blocks_capture(window_sharing);
    PrivacyInspection {
        verified: lock_screen.is_some() && protected_content.is_some(),
        secure_input_active,
        lock_screen_active: lock_screen.unwrap_or(false),
        system_authorization_active: false,
        protected_content_active: protected_content.unwrap_or(false),
    }
}

#[cfg(any(target_os = "macos", test))]
fn macos_window_sharing_blocks_capture(window_sharing: Option<i32>) -> Option<bool> {
    // kCGWindowSharingNone (0) denies reads. ReadOnly (1) is normal for
    // capturable application windows, and ReadWrite (2) also permits reads.
    match window_sharing {
        Some(0) => Some(true),
        Some(1 | 2) => Some(false),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn platform_lock_screen_state() -> Option<bool> {
    use std::ffi::c_void;

    use objc2_core_foundation::{CFBoolean, CFString, CFType};
    use objc2_core_graphics::CGSessionCopyCurrentDictionary;

    let dictionary = CGSessionCopyCurrentDictionary()?;
    let key = CFString::from_str("CGSSessionScreenIsLocked");
    // SAFETY: The dictionary and key are live CoreFoundation objects, and the
    // returned value is borrowed for the dictionary's lifetime.
    let value = unsafe { dictionary.value(key.as_ref() as *const CFString as *const c_void) };
    if value.is_null() {
        return Some(false);
    }
    // SAFETY: A non-null dictionary value is a valid CoreFoundation object.
    let value = unsafe { &*value.cast::<CFType>() };
    Some(value.downcast_ref::<CFBoolean>()?.value())
}

#[cfg(target_os = "macos")]
fn platform_window_sharing_state(target_window_id: u32) -> Option<i32> {
    use objc2_core_foundation::CFDictionary;
    use objc2_core_graphics::{CGWindowListCopyWindowInfo, CGWindowListOption};

    let windows = CGWindowListCopyWindowInfo(
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
        0,
    )?;
    for index in 0..windows.count() {
        // SAFETY: `index` is within the CFArray count and the returned element
        // is borrowed for the lifetime of `windows`.
        let dictionary = unsafe { windows.value_at_index(index) } as *const CFDictionary;
        if dictionary.is_null() {
            continue;
        }
        // SAFETY: Non-null array elements are valid CFDictionary objects.
        let dictionary = unsafe { &*dictionary };
        let Some(window_id) = dictionary_i32(dictionary, "kCGWindowNumber") else {
            continue;
        };
        if window_id == target_window_id as i32 {
            return dictionary_i32(dictionary, "kCGWindowSharingState");
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn dictionary_i32(dictionary: &objc2_core_foundation::CFDictionary, key: &str) -> Option<i32> {
    use std::ffi::c_void;

    use objc2_core_foundation::{CFNumber, CFNumberType, CFString, CFType};

    let key = CFString::from_str(key);
    // SAFETY: The dictionary and key are live CoreFoundation objects, and the
    // returned value is borrowed for the dictionary's lifetime.
    let value = unsafe { dictionary.value(key.as_ref() as *const CFString as *const c_void) };
    if value.is_null() {
        return None;
    }
    // SAFETY: A non-null dictionary value is a valid CoreFoundation object.
    let value = unsafe { &*value.cast::<CFType>() };
    let number = value.downcast_ref::<CFNumber>()?;
    let mut output = 0i32;
    // SAFETY: `number` was type-checked as CFNumber and `output` is a valid
    // i32 destination for kCFNumberIntType.
    let converted = unsafe {
        number.value(
            CFNumberType::IntType,
            (&mut output as *mut i32).cast::<c_void>(),
        )
    };
    converted.then_some(output)
}

#[cfg(target_os = "macos")]
fn platform_secure_input_active() -> bool {
    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn IsSecureEventInputEnabled() -> u8;
    }
    // SAFETY: The Carbon function takes no arguments and has no preconditions.
    unsafe { IsSecureEventInputEnabled() != 0 }
}

#[cfg(target_os = "windows")]
fn platform_privacy_inspection(window_id: u32) -> PrivacyInspection {
    classify_windows_privacy(
        platform_input_desktop_name().as_deref(),
        platform_window_display_affinity(window_id),
        windows_password_field_focused(),
    )
}

#[cfg(any(target_os = "windows", test))]
fn classify_windows_privacy(
    input_desktop_name: Option<&str>,
    display_affinity: Option<u32>,
    password_field_focused: Option<bool>,
) -> PrivacyInspection {
    match input_desktop_name {
        Some(name) if name.eq_ignore_ascii_case("Default") => {
            match (display_affinity, password_field_focused) {
                (Some(affinity), Some(secure_input_active)) => PrivacyInspection {
                    verified: true,
                    secure_input_active,
                    lock_screen_active: false,
                    system_authorization_active: false,
                    protected_content_active: affinity != 0,
                },
                _ => unverified_privacy_inspection(),
            }
        }
        Some(name) if name.eq_ignore_ascii_case("Winlogon") => PrivacyInspection {
            verified: true,
            secure_input_active: false,
            lock_screen_active: true,
            system_authorization_active: true,
            protected_content_active: display_affinity.is_some_and(|affinity| affinity != 0),
        },
        _ => unverified_privacy_inspection(),
    }
}

#[cfg(any(target_os = "windows", test))]
fn unverified_privacy_inspection() -> PrivacyInspection {
    PrivacyInspection {
        verified: false,
        secure_input_active: false,
        lock_screen_active: false,
        system_authorization_active: false,
        protected_content_active: false,
    }
}

#[cfg(target_os = "windows")]
fn platform_input_desktop_name() -> Option<String> {
    use std::ffi::c_void;

    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, GetUserObjectInformationW,
        OpenInputDesktop, UOI_NAME,
    };

    // SAFETY: No inherited handle is requested and the returned desktop is
    // closed below on every path after a successful call.
    let desktop =
        unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) }.ok()?;
    let mut buffer = [0u16; 256];
    // SAFETY: The desktop handle is live, the buffer is writable for its full
    // byte length, and no length pointer is requested.
    let read = unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(buffer.as_mut_ptr().cast::<c_void>()),
            (buffer.len() * std::mem::size_of::<u16>()) as u32,
            None,
        )
    };
    // SAFETY: The handle came from OpenInputDesktop and is closed once here.
    let _ = unsafe { CloseDesktop(desktop) };
    read.ok()?;
    let length = buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16(&buffer[..length]).ok()
}

#[cfg(target_os = "windows")]
fn platform_window_display_affinity(window_id: u32) -> Option<u32> {
    use std::ffi::c_void;

    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowDisplayAffinity;

    let hwnd = HWND(window_id as usize as *mut c_void);
    let mut affinity = 0u32;
    // SAFETY: The HWND came from xcap's live window observation; a stale or
    // invalid handle makes the API fail and the caller treats privacy as unknown.
    unsafe { GetWindowDisplayAffinity(hwnd, &mut affinity) }.ok()?;
    Some(affinity)
}

#[cfg(target_os = "windows")]
fn windows_password_field_focused() -> Option<bool> {
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};

    struct ComInitialization;
    impl Drop for ComInitialization {
        fn drop(&mut self) {
            // SAFETY: This guard exists only for a successful CoInitializeEx call.
            unsafe { CoUninitialize() };
        }
    }

    // SAFETY: pvReserved is null and COINIT_MULTITHREADED is a valid mode.
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if initialized.is_err() && initialized != RPC_E_CHANGED_MODE {
        return None;
    }
    let _com = initialized.ok().map(|_| ComInitialization);
    // SAFETY: COM is initialized above and CUIAutomation is registered.
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok()?;
    // SAFETY: automation is live; a missing focus target or unavailable property
    // returns an error and the caller fails closed.
    let focused = unsafe { automation.GetFocusedElement() }.ok()?;
    // SAFETY: focused is a live UI Automation element. Only the boolean password
    // classification is read; no value, selection, or text is accessed.
    let is_password = unsafe { focused.CurrentIsPassword() }.ok()?;
    Some(is_password.as_bool())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn platform_privacy_inspection(_window_id: u32) -> PrivacyInspection {
    PrivacyInspection {
        verified: false,
        secure_input_active: false,
        lock_screen_active: false,
        system_authorization_active: false,
        protected_content_active: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_only_none_window_sharing_blocks_capture() {
        assert_eq!(macos_window_sharing_blocks_capture(Some(0)), Some(true));
        assert_eq!(macos_window_sharing_blocks_capture(Some(1)), Some(false));
        assert_eq!(macos_window_sharing_blocks_capture(Some(2)), Some(false));
        for unknown in [None, Some(-1), Some(3)] {
            assert_eq!(macos_window_sharing_blocks_capture(unknown), None);
        }
    }

    #[test]
    fn windows_default_desktop_requires_affinity_and_marks_nonzero_protected() {
        let unknown = classify_windows_privacy(Some("Default"), None, Some(false));
        assert!(!unknown.verified);
        assert!(!unknown.protected_content_active);

        let ordinary = classify_windows_privacy(Some("default"), Some(0), Some(false));
        assert!(ordinary.verified);
        assert!(!ordinary.protected_content_active);
        assert!(!ordinary.secure_input_active);

        for affinity in [1, 17, 18] {
            let protected = classify_windows_privacy(Some("Default"), Some(affinity), Some(false));
            assert!(protected.verified);
            assert!(protected.protected_content_active);
        }

        let missing_probe = classify_windows_privacy(Some("Default"), Some(0), None);
        assert!(!missing_probe.verified);

        let password = classify_windows_privacy(Some("Default"), Some(0), Some(true));
        assert!(password.verified);
        assert!(password.secure_input_active);
    }

    #[test]
    fn windows_secure_desktop_or_missing_name_fails_closed() {
        let secure = classify_windows_privacy(Some("Winlogon"), None, None);
        assert!(secure.verified);
        assert!(secure.lock_screen_active);
        assert!(secure.system_authorization_active);

        for name in [None, Some(""), Some("UnexpectedDesktop")] {
            let unknown = classify_windows_privacy(name, Some(0), Some(false));
            assert!(!unknown.verified);
            assert!(!unknown.lock_screen_active);
            assert!(!unknown.system_authorization_active);
            assert!(!unknown.protected_content_active);
        }
    }
}
