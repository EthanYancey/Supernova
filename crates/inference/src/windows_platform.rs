use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, RECT, RPC_E_CHANGED_MODE};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomationElement, IUIAutomationTreeWalker, UIA_ButtonControlTypeId,
    UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId, UIA_CustomControlTypeId,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_HyperlinkControlTypeId,
    UIA_ImageControlTypeId, UIA_ListControlTypeId, UIA_ListItemControlTypeId,
    UIA_MenuItemControlTypeId, UIA_PaneControlTypeId, UIA_ProgressBarControlTypeId,
    UIA_RadioButtonControlTypeId, UIA_ScrollBarControlTypeId, UIA_SliderControlTypeId,
    UIA_SpinnerControlTypeId, UIA_TabItemControlTypeId, UIA_TextControlTypeId,
    UIA_ToolTipControlTypeId, UIA_TreeItemControlTypeId, UIA_WindowControlTypeId,
};
use windows::Win32::UI::WindowsAndMessaging::IsWindow;

use crate::{
    AccessibilityNode, AccessibilitySnapshot, AccessibilitySnapshotSource, InferenceError,
    MAX_ACCESSIBILITY_NODES, PixelRect,
};

const MAX_DEPTH: usize = 12;

pub struct WindowsAccessibilitySource;

impl AccessibilitySnapshotSource for WindowsAccessibilitySource {
    fn capture_for_frame(
        &self,
        evidence: &supernova_evidence::EvidenceSnapshot,
        frame: &supernova_evidence::EvidenceFrame,
        captured_at_ms: i64,
    ) -> Result<AccessibilitySnapshot, InferenceError> {
        let window_id = frame
            .source_window
            .as_ref()
            .and_then(|window| window.window_id.parse::<u32>().ok())
            .ok_or(InferenceError::MissingNativeWindowId)?;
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
        // SAFETY: automation is a live IUIAutomation instance.
        let walker = unsafe { automation.RawViewWalker() }.map_err(|_| accessibility_error())?;

        let mut collector = NodeCollector {
            walker: &walker,
            window,
            nodes: Vec::new(),
            order: 0,
        };
        let root_id = format!("window:{window_id}");
        collector.collect(&root, &root_id, "0".into(), 0, None)?;
        Ok(AccessibilitySnapshot {
            evidence_id: evidence.evidence_id().clone(),
            frame_id: frame.frame_id.clone(),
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
    nodes: Vec<AccessibilityNode>,
    order: i64,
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
        if depth > MAX_DEPTH || self.nodes.len() >= MAX_ACCESSIBILITY_NODES {
            return Ok(());
        }
        let rect =
            unsafe { element.CurrentBoundingRectangle() }.map_err(|_| accessibility_error())?;
        let Some(bbox) = self.window.local_rect(rect) else {
            return Ok(());
        };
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
        let stable_id = if depth == 0 {
            window_id.into()
        } else {
            format!("{window_id}:{path}")
        };
        let mut states = Vec::new();
        states.push(if enabled { "enabled" } else { "disabled" });
        if focused {
            states.push("focused");
        }
        if offscreen {
            states.push("offscreen");
        }
        self.nodes.push(AccessibilityNode {
            stable_id: stable_id.clone(),
            parent_id: parent_id.map(str::to_owned),
            role: control_type_name(control_type.0).into(),
            label: (!name.trim().is_empty())
                .then_some(name)
                .or_else(|| (!automation_id.trim().is_empty()).then_some(automation_id)),
            state: Some(states.join(",")),
            pixel_bbox: bbox,
            z_index: self.order,
            visible: !offscreen,
        });
        self.order += 1;

        let mut child = unsafe { self.walker.GetFirstChildElement(element) }.ok();
        while let Some(element) = child {
            self.collect(
                &element,
                window_id,
                format!("{path}.{}", self.order),
                depth + 1,
                Some(&stable_id),
            )?;
            child = unsafe { self.walker.GetNextSiblingElement(&element) }.ok();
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

    fn local_rect(self, rect: RECT) -> Option<PixelRect> {
        let x = (rect.left - self.left).max(0) as f64;
        let y = (rect.top - self.top).max(0) as f64;
        let right = (rect.right - self.left).min(self.right - self.left) as f64;
        let bottom = (rect.bottom - self.top).min(self.bottom - self.top) as f64;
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

fn accessibility_error() -> InferenceError {
    InferenceError::AccessibilityUnavailable("Windows UI Automation")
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
            .local_rect(RECT {
                left: 80,
                top: 70,
                right: 320,
                bottom: 250,
            })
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
    }

    #[test]
    fn maps_common_uia_control_types() {
        assert_eq!(control_type_name(UIA_ButtonControlTypeId.0), "button");
        assert_eq!(control_type_name(UIA_EditControlTypeId.0), "edit");
        assert_eq!(control_type_name(UIA_WindowControlTypeId.0), "window");
    }
}
