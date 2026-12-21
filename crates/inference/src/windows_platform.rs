use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, RECT, RPC_E_CHANGED_MODE};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomationElement, IUIAutomationTreeWalker, UIA_ButtonControlTypeId,
    UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId, UIA_CustomControlTypeId,
    UIA_DocumentControlTypeId, UIA_E_ELEMENTNOTAVAILABLE, UIA_EditControlTypeId,
    UIA_HyperlinkControlTypeId, UIA_ImageControlTypeId, UIA_ListControlTypeId,
    UIA_ListItemControlTypeId, UIA_MenuItemControlTypeId, UIA_PaneControlTypeId,
    UIA_ProgressBarControlTypeId, UIA_RadioButtonControlTypeId, UIA_ScrollBarControlTypeId,
    UIA_SliderControlTypeId, UIA_SpinnerControlTypeId, UIA_TabItemControlTypeId,
    UIA_TextControlTypeId, UIA_ToolTipControlTypeId, UIA_TreeItemControlTypeId,
    UIA_WindowControlTypeId,
};
use windows::Win32::UI::WindowsAndMessaging::IsWindow;

use crate::{
    AccessibilityNode, AccessibilitySnapshotSource, AccessibilityTarget,
    CapturedAccessibilitySnapshot, InferenceError, MAX_ACCESSIBILITY_NODES, PixelRect,
    Z_INDEX_UNKNOWN,
};

const MAX_DEPTH: usize = 12;

pub struct WindowsAccessibilitySource;

impl AccessibilitySnapshotSource for WindowsAccessibilitySource {
    fn capture(
        &self,
        target: &AccessibilityTarget,
        captured_at_ms: i64,
    ) -> Result<CapturedAccessibilitySnapshot, InferenceError> {
        let window_id = target
            .window_id
            .parse::<u32>()
            .map_err(|_| InferenceError::MissingNativeWindowId)?;
        let hwnd = HWND(window_id as usize as *mut c_void);
        // SAFETY: HWND is checked before any UIA call.
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            return Err(InferenceError::MissingNativeWindow);
        }
        // SAFETY: pvReserved is null and COINIT_MULTITHREADED is a valid mode.
        let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if initialized.is_err() && initialized != RPC_E_CHANGED_MODE {
            return Err(accessibility_error());
        }
        let _com = initialized.ok().map(|_| ComInitialization);
        // SAFETY: COM is initialized above and CUIAutomation is registered.
        let automation: windows::Win32::UI::Accessibility::IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
                .map_err(|_| accessibility_error())?;
        // SAFETY: hwnd is a valid top-level window handle.
        let root =
            unsafe { automation.ElementFromHandle(hwnd) }.map_err(|_| accessibility_error())?;
        let root_rect =
            unsafe { root.CurrentBoundingRectangle() }.map_err(|_| accessibility_error())?;
        let window = WindowRect::from(root_rect)?;
        let Some((scale_x, scale_y)) = window.scale(target.width, target.height) else {
            return Err(InferenceError::AccessibilityWindowChanged);
        };
        // SAFETY: automation is a live IUIAutomation instance.
        let walker = unsafe { automation.RawViewWalker() }.map_err(|_| accessibility_error())?;

        let mut collector = NodeCollector {
            walker: &walker,
            window,
            scale_x,
            scale_y,
            used_ids: std::collections::HashSet::new(),
            nodes: Vec::new(),
        };
        let root_id = format!("window:{window_id}");
        collector.collect(&root, &root_id, "0".into(), 0, None)?;
        Ok(CapturedAccessibilitySnapshot {
            target: target.clone(),
            captured_at_ms,
            provider_version: "windows-uia/v1".into(),
            nodes: collector.nodes,
            inaccessible_regions: Vec::new(),
        })
    }
}

struct NodeCollector<'a> {
    walker: &'a IUIAutomationTreeWalker,
    window: WindowRect,
    scale_x: f64,
    scale_y: f64,
    used_ids: std::collections::HashSet<String>,
    nodes: Vec<AccessibilityNode>,
}

impl NodeCollector<'_> {
    fn collect(
        &mut self,
        element: &IUIAutomationElement,
        window_id: &str,
        path: String,
        depth: usize,
        parent_id: Option<&str>,
    ) -> Result<(), InferenceError> {
        if depth > MAX_DEPTH {
            return Err(InferenceError::AccessibilityDepthExceeded { limit: MAX_DEPTH });
        }
        if self.nodes.len() >= MAX_ACCESSIBILITY_NODES {
            return Err(InferenceError::NodeBudgetExceeded {
                limit: MAX_ACCESSIBILITY_NODES,
            });
        }
        let control_type =
            unsafe { element.CurrentControlType() }.map_err(|_| accessibility_error())?;
        let name = unsafe { element.CurrentName() }
            .map_err(|_| accessibility_error())?
            .to_string();
        let automation_id = unsafe { element.CurrentAutomationId() }
            .map_err(|_| accessibility_error())?
            .to_string();
        let enabled = unsafe { element.CurrentIsEnabled() }
            .map_err(|_| accessibility_error())?
            .as_bool();
        let focused = unsafe { element.CurrentHasKeyboardFocus() }
            .map_err(|_| accessibility_error())?
            .as_bool();
        let offscreen = unsafe { element.CurrentIsOffscreen() }
            .map_err(|_| accessibility_error())?
            .as_bool();
        let base_id = if depth == 0 {
            window_id.into()
        } else if !automation_id.trim().is_empty() {
            format!("{window_id}:id:{automation_id}")
        } else {
            format!("{window_id}:{path}")
        };
        let mut stable_id = base_id.clone();
        let mut suffix = 1;
        while !self.used_ids.insert(stable_id.clone()) {
            stable_id = format!("{base_id}:{suffix}");
            suffix += 1;
        }
        let mut states = Vec::new();
        states.push(if enabled { "enabled" } else { "disabled" });
        if focused {
            states.push("focused");
        }
        if offscreen {
            states.push("offscreen");
        }
        let rect =
            unsafe { element.CurrentBoundingRectangle() }.map_err(|_| accessibility_error())?;
        let bbox = self.window.local_rect(rect, self.scale_x, self.scale_y);
        if let Some(pixel_bbox) = bbox {
            self.nodes.push(AccessibilityNode {
                stable_id: stable_id.clone(),
                parent_id: parent_id.map(str::to_owned),
                role: control_type_name(control_type.0).into(),
                label: (!name.trim().is_empty())
                    .then_some(name)
                    .or_else(|| (!automation_id.trim().is_empty()).then_some(automation_id)),
                state: Some(states.join(",")),
                pixel_bbox,
                z_index: Z_INDEX_UNKNOWN,
                visible: !offscreen,
            });
        }

        let mut child_index = 0;
        let mut child = optional_walker(unsafe { self.walker.GetFirstChildElement(element) })?;
        while let Some(element) = child {
            self.collect(
                &element,
                window_id,
                format!("{path}.{child_index}"),
                depth + 1,
                Some(&stable_id),
            )?;
            child_index += 1;
            child = optional_walker(unsafe { self.walker.GetNextSiblingElement(&element) })?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct WindowRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl WindowRect {
    fn from(rect: RECT) -> Result<Self, InferenceError> {
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return Err(InferenceError::AccessibilityWindowChanged);
        }
        Ok(Self {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        })
    }

    fn scale(self, target_width: u32, target_height: u32) -> Option<(f64, f64)> {
        if target_width == 0 || target_height == 0 {
            return None;
        }
        let scale_x = target_width as f64 / (self.right - self.left) as f64;
        let scale_y = target_height as f64 / (self.bottom - self.top) as f64;
        let relative_delta = (scale_x - scale_y).abs() / scale_x.max(scale_y);
        let supported_scale = [1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 3.0]
            .iter()
            .any(|supported| (scale_x - supported).abs() / supported <= 0.03);
        (relative_delta <= 0.03 && supported_scale).then_some((scale_x, scale_y))
    }

    fn local_rect(self, rect: RECT, scale_x: f64, scale_y: f64) -> Option<PixelRect> {
        let x = (rect.left - self.left).max(0) as f64 * scale_x;
        let y = (rect.top - self.top).max(0) as f64 * scale_y;
        let right = (rect.right - self.left).min(self.right - self.left) as f64 * scale_x;
        let bottom = (rect.bottom - self.top).min(self.bottom - self.top) as f64 * scale_y;
        if right <= x || bottom <= y {
            None
        } else {
            Some(PixelRect {
                x,
                y,
                width: right - x,
                height: bottom - y,
            })
        }
    }
}

fn control_type_name(control_type: i32) -> &'static str {
    if control_type == UIA_ButtonControlTypeId.0 {
        "button"
    } else if control_type == UIA_CheckBoxControlTypeId.0 {
        "checkbox"
    } else if control_type == UIA_ComboBoxControlTypeId.0 {
        "combobox"
    } else if control_type == UIA_EditControlTypeId.0 {
        "edit"
    } else if control_type == UIA_HyperlinkControlTypeId.0 {
        "hyperlink"
    } else if control_type == UIA_ImageControlTypeId.0 {
        "image"
    } else if control_type == UIA_ListItemControlTypeId.0 {
        "list_item"
    } else if control_type == UIA_ListControlTypeId.0 {
        "list"
    } else if control_type == UIA_MenuItemControlTypeId.0 {
        "menu_item"
    } else if control_type == UIA_PaneControlTypeId.0 {
        "pane"
    } else if control_type == UIA_ProgressBarControlTypeId.0 {
        "progress_bar"
    } else if control_type == UIA_RadioButtonControlTypeId.0 {
        "radio_button"
    } else if control_type == UIA_ScrollBarControlTypeId.0 {
        "scrollbar"
    } else if control_type == UIA_SliderControlTypeId.0 {
        "slider"
    } else if control_type == UIA_SpinnerControlTypeId.0 {
        "spinner"
    } else if control_type == UIA_TabItemControlTypeId.0 {
        "tab_item"
    } else if control_type == UIA_TextControlTypeId.0 {
        "text"
    } else if control_type == UIA_ToolTipControlTypeId.0 {
        "tooltip"
    } else if control_type == UIA_TreeItemControlTypeId.0 {
        "tree_item"
    } else if control_type == UIA_WindowControlTypeId.0 {
        "window"
    } else if control_type == UIA_DocumentControlTypeId.0 {
        "document"
    } else if control_type == UIA_CustomControlTypeId.0 {
        "custom"
    } else {
        "unknown_uia_control"
    }
}

fn optional_walker(
    result: windows::core::Result<IUIAutomationElement>,
) -> Result<Option<IUIAutomationElement>, InferenceError> {
    match result {
        Ok(element) => Ok(Some(element)),
        Err(error) if error.code().0 == 0 || error.code().0 as u32 == UIA_E_ELEMENTNOTAVAILABLE => {
            Ok(None)
        }
        Err(_) => Err(accessibility_error()),
    }
}

fn accessibility_error() -> InferenceError {
    InferenceError::AccessibilityUnavailable("Windows UI Automation")
}

struct ComInitialization;

impl Drop for ComInitialization {
    fn drop(&mut self) {
        // SAFETY: This guard is created only after a successful
        // CoInitializeEx on the same thread and drops exactly once.
        unsafe { CoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_uia_rectangles_to_window_local_pixels() {
        let window = WindowRect {
            left: 100,
            top: 50,
            right: 600,
            bottom: 450,
        };
        let local = window
            .local_rect(
                RECT {
                    left: 80,
                    top: 70,
                    right: 320,
                    bottom: 250,
                },
                1.0,
                1.0,
            )
            .unwrap();
        assert_eq!(
            local,
            PixelRect {
                x: 0.0,
                y: 20.0,
                width: 220.0,
                height: 180.0
            }
        );
        assert!(window.scale(1000, 800).is_some());
        assert!(window.scale(750, 600).is_some());
        assert!(window.scale(800, 640).is_none());
        assert!(window.scale(1000, 1000).is_none());
    }

    #[test]
    fn maps_common_uia_control_types() {
        assert_eq!(control_type_name(UIA_ButtonControlTypeId.0), "button");
        assert_eq!(control_type_name(UIA_EditControlTypeId.0), "edit");
        assert_eq!(control_type_name(UIA_WindowControlTypeId.0), "window");
    }
}
