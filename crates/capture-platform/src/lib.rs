use supernova_capture::{CaptureBackend, CaptureBackendError, CapturedFrame, PrivacyContext};
use xcap::Window;

pub struct ObservedWindow {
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

#[derive(Default)]
pub struct XcapWindowBackend;

impl XcapWindowBackend {
    pub fn new() -> Self {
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
    PrivacyInspection {
        verified: lock_screen.is_some() && window_sharing.is_some(),
        secure_input_active,
        lock_screen_active: lock_screen.unwrap_or(false),
        system_authorization_active: false,
        protected_content_active: window_sharing.is_some_and(|state| state < 2),
    }
}

#[cfg(target_os = "macos")]
fn platform_lock_screen_state() -> Option<bool> {
    use std::ffi::c_void;

    use objc2_core_foundation::{CFBoolean, CFString};
    use objc2_core_graphics::CGSessionCopyCurrentDictionary;

    let dictionary = CGSessionCopyCurrentDictionary()?;
    let key = CFString::from_str("CGSSessionScreenIsLocked");
    let value = unsafe { dictionary.value(key.as_ref() as *const CFString as *const c_void) };
    if value.is_null() {
        return Some(false);
    }
    // CoreGraphics stores this key as CFBoolean.
    Some(unsafe { (*value.cast::<CFBoolean>()).value() })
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
        let dictionary = unsafe { windows.value_at_index(index) } as *const CFDictionary;
        if dictionary.is_null() {
            continue;
        }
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

    use objc2_core_foundation::{CFNumber, CFNumberType, CFString};

    let key = CFString::from_str(key);
    let value = unsafe { dictionary.value(key.as_ref() as *const CFString as *const c_void) };
    if value.is_null() {
        return None;
    }
    let mut output = 0i32;
    let converted = unsafe {
        (*value.cast::<CFNumber>()).value(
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
    // Carbon's Boolean is an unsigned char.
    unsafe { IsSecureEventInputEnabled() != 0 }
}

#[cfg(not(target_os = "macos"))]
fn platform_privacy_inspection(_window_id: u32) -> PrivacyInspection {
    PrivacyInspection {
        verified: false,
        secure_input_active: false,
        lock_screen_active: false,
        system_authorization_active: false,
        protected_content_active: false,
    }
}
