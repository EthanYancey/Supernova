use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr;

use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFNumberType, CFString, CFType,
};
use objc2_core_graphics::{CGWindowListCopyWindowInfo, CGWindowListOption};

use crate::{
    AccessibilityNode, AccessibilitySnapshotSource, AccessibilityTarget,
    CapturedAccessibilitySnapshot, InferenceError, MAX_ACCESSIBILITY_NODES, PixelRect,
    Z_INDEX_UNKNOWN,
};

const MAX_DEPTH: usize = 12;
const AX_VALUE_CGPOINT: u32 = 1;
const AX_VALUE_CGSIZE: u32 = 2;
const AX_ERROR_ATTRIBUTE_UNSUPPORTED: i32 = -25205;
const AX_ERROR_API_DISABLED: i32 = -25211;
const AX_ERROR_NO_VALUE: i32 = -25212;

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WindowBounds {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

pub struct MacOsAccessibilitySource;

impl AccessibilitySnapshotSource for MacOsAccessibilitySource {
    fn capture(
        &self,
        target: &AccessibilityTarget,
        captured_at_ms: i64,
    ) -> Result<CapturedAccessibilitySnapshot, InferenceError> {
        let window_id = target
            .window_id
            .parse::<u32>()
            .map_err(|_| InferenceError::MissingNativeWindowId)?;
        let metadata = window_metadata(window_id)?;
        let application = unsafe { AXUIElementCreateApplication(metadata.pid) };
        if application.is_null() {
            return Err(InferenceError::AccessibilityUnavailable("application"));
        }
        let application = OwnedCf(application);
        let focused_window = copy_attribute(application.0, "AXFocusedWindow")?
            .ok_or(InferenceError::AccessibilityUnavailable("focused window"))?;

        let Some((position, size)) = element_frame(focused_window.0)? else {
            return Err(InferenceError::AccessibilityUnavailable("window frame"));
        };
        if !frame_matches_window(position, size, metadata.bounds) {
            return Err(InferenceError::AccessibilityWindowChanged);
        }
        if window_scale(metadata.bounds, target.width, target.height).is_none() {
            return Err(InferenceError::AccessibilityWindowChanged);
        }

        let stable_root = format!("window:{window_id}");
        let mut collector =
            NodeCollector::new(&stable_root, metadata.bounds, target.width, target.height);
        collector.collect(focused_window.0, "0".into(), 0, None)?;
        let nodes = collector.nodes;

        Ok(CapturedAccessibilitySnapshot {
            target: target.clone(),
            captured_at_ms,
            provider_version: "macos-ax/v1".into(),
            nodes,
            inaccessible_regions: Vec::new(),
        })
    }
}

struct NodeCollector<'a> {
    window_id: &'a str,
    window: WindowBounds,
    target_width: u32,
    target_height: u32,
    visited: HashSet<usize>,
    used_ids: HashSet<String>,
    nodes: Vec<AccessibilityNode>,
}

impl<'a> NodeCollector<'a> {
    fn new(
        window_id: &'a str,
        window: WindowBounds,
        target_width: u32,
        target_height: u32,
    ) -> Self {
        Self {
            window_id,
            window,
            target_width,
            target_height,
            visited: HashSet::new(),
            used_ids: HashSet::new(),
            nodes: Vec::new(),
        }
    }

    fn collect(
        &mut self,
        element: *const c_void,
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
        if !self.visited.insert(element as usize) {
            return Ok(());
        }
        let role = normalize_role(&attribute_string(element, "AXRole")?.unwrap_or_default());
        let label = first_attribute_string(
            element,
            &["AXTitle", "AXDescription", "AXValue", "AXIdentifier"],
        )?;
        let state = accessibility_state(element)?;
        let hidden = attribute_bool(element, "AXHidden")?.unwrap_or(false);
        let identifier =
            attribute_string(element, "AXIdentifier")?.filter(|value| !value.trim().is_empty());

        let base_id = if depth == 0 {
            self.window_id.into()
        } else if let Some(identifier) = identifier {
            format!("{}:id:{identifier}", self.window_id)
        } else {
            format!("{}:{path}", self.window_id)
        };
        let mut stable_id = base_id.clone();
        let mut suffix = 1;
        while !self.used_ids.insert(stable_id.clone()) {
            stable_id = format!("{base_id}:{suffix}");
            suffix += 1;
        }
        let bbox = element_frame(element)?.and_then(|(position, size)| {
            window_relative_bbox(
                position,
                size,
                self.window,
                self.target_width,
                self.target_height,
            )
        });
        if let Some(pixel_bbox) = bbox {
            self.nodes.push(AccessibilityNode {
                stable_id: stable_id.clone(),
                parent_id: parent_id.map(str::to_owned),
                role,
                label,
                state,
                pixel_bbox,
                z_index: Z_INDEX_UNKNOWN,
                visible: !hidden,
            });
        }
        let Some(children) = copy_attribute(element, "AXChildren")? else {
            return Ok(());
        };
        // SAFETY: AXChildren is documented as a CFArray of AXUIElement values.
        let cf_type = unsafe { &*children.0.cast::<CFType>() };
        let Some(children) = cf_type.downcast_ref::<CFArray>() else {
            return Ok(());
        };
        for index in 0..children.count() {
            // SAFETY: index is within count and the borrowed value stays alive
            // while `children` is owned by this call.
            let child = unsafe { children.value_at_index(index) };
            if child.is_null() {
                continue;
            }
            self.collect(
                child,
                format!("{path}.{index}"),
                depth + 1,
                Some(&stable_id),
            )?;
        }
        Ok(())
    }
}

fn accessibility_state(element: *const c_void) -> Result<Option<String>, InferenceError> {
    let mut states = Vec::new();
    if let Some(enabled) = attribute_bool(element, "AXEnabled")? {
        states.push(if enabled { "enabled" } else { "disabled" });
    }
    if attribute_bool(element, "AXFocused")?.unwrap_or(false) {
        states.push("focused");
    }
    if attribute_bool(element, "AXSelected")?.unwrap_or(false) {
        states.push("selected");
    }
    if let Some(expanded) = attribute_bool(element, "AXExpanded")? {
        states.push(if expanded { "expanded" } else { "collapsed" });
    }
    Ok((!states.is_empty()).then(|| states.join(",")))
}

fn normalize_role(role: &str) -> String {
    let mapped = match role.trim() {
        "AXWindow" => "window",
        "AXButton" => "button",
        "AXCheckBox" => "checkbox",
        "AXRadioButton" => "radio_button",
        "AXTextField" | "AXTextArea" | "AXStaticText" => "text",
        "AXImage" => "image",
        "AXGroup" => "group",
        "AXScrollArea" => "scroll_area",
        "AXList" => "list",
        "AXRow" => "list_item",
        "AXMenuItem" => "menu_item",
        "AXTabGroup" => "tab_group",
        "AXRadioGroup" => "radio_group",
        "AXSlider" => "slider",
        "AXProgressIndicator" => "progress_bar",
        "AXLink" => "hyperlink",
        "AXTable" => "table",
        "AXOutline" => "tree",
        "" => "unknown",
        other => other.strip_prefix("AX").unwrap_or(other),
    };
    mapped.to_ascii_lowercase()
}

fn first_attribute_string(
    element: *const c_void,
    attributes: &[&str],
) -> Result<Option<String>, InferenceError> {
    for attribute in attributes {
        if let Some(value) = attribute_string(element, attribute)?
            && !value.trim().is_empty()
        {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

fn attribute_string(
    element: *const c_void,
    attribute: &str,
) -> Result<Option<String>, InferenceError> {
    let Some(value) = copy_attribute(element, attribute)? else {
        return Ok(None);
    };
    let value = cf_ref(value.0)?;
    Ok(value
        .downcast_ref::<CFString>()
        .map(|value| value.to_string()))
}

fn attribute_bool(element: *const c_void, attribute: &str) -> Result<Option<bool>, InferenceError> {
    let Some(value) = copy_attribute(element, attribute)? else {
        return Ok(None);
    };
    let value = cf_ref(value.0)?;
    Ok(value.downcast_ref::<CFBoolean>().map(|value| value.value()))
}

fn element_frame(element: *const c_void) -> Result<Option<(CGPoint, CGSize)>, InferenceError> {
    let Some(position) = copy_attribute(element, "AXPosition")? else {
        return Ok(None);
    };
    let Some(size) = copy_attribute(element, "AXSize")? else {
        return Ok(None);
    };
    let mut point = CGPoint { x: 0.0, y: 0.0 };
    let mut dimensions = CGSize {
        width: 0.0,
        height: 0.0,
    };
    // SAFETY: AXValueGetValue writes one CGPoint for AX_VALUE_CGPOINT.
    let point_ok = unsafe {
        AXValueGetValue(
            position.0,
            AX_VALUE_CGPOINT,
            (&mut point as *mut CGPoint).cast::<c_void>(),
        )
    } != 0;
    // SAFETY: AXValueGetValue writes one CGSize for AX_VALUE_CGSIZE.
    let size_ok = unsafe {
        AXValueGetValue(
            size.0,
            AX_VALUE_CGSIZE,
            (&mut dimensions as *mut CGSize).cast::<c_void>(),
        )
    } != 0;
    if point_ok && size_ok {
        Ok(Some((point, dimensions)))
    } else {
        Ok(None)
    }
}

fn window_relative_bbox(
    position: CGPoint,
    size: CGSize,
    window: WindowBounds,
    target_width: u32,
    target_height: u32,
) -> Option<PixelRect> {
    let (scale_x, scale_y) = window_scale(window, target_width, target_height)?;
    let x = (position.x - window.x).max(0.0) * scale_x;
    let y = (position.y - window.y).max(0.0) * scale_y;
    let right = (position.x + size.width - window.x).min(window.width) * scale_x;
    let bottom = (position.y + size.height - window.y).min(window.height) * scale_y;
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

fn window_scale(window: WindowBounds, target_width: u32, target_height: u32) -> Option<(f64, f64)> {
    if target_width == 0 || target_height == 0 || window.width <= 0.0 || window.height <= 0.0 {
        return None;
    }
    let scale_x = target_width as f64 / window.width;
    let scale_y = target_height as f64 / window.height;
    let relative_delta = (scale_x - scale_y).abs() / scale_x.max(scale_y);
    let supported_scale = [1.0, 2.0]
        .iter()
        .any(|supported| (scale_x - supported).abs() / supported <= 0.02);
    (scale_x.is_finite() && scale_y.is_finite() && relative_delta <= 0.02 && supported_scale)
        .then_some((scale_x, scale_y))
}

fn frame_matches_window(position: CGPoint, size: CGSize, window: WindowBounds) -> bool {
    (position.x - window.x).abs() <= 2.0
        && (position.y - window.y).abs() <= 2.0
        && (size.width - window.width).abs() <= 2.0
        && (size.height - window.height).abs() <= 2.0
}

fn copy_attribute(
    element: *const c_void,
    attribute: &str,
) -> Result<Option<OwnedCf>, InferenceError> {
    let attribute = CFString::from_str(attribute);
    let mut value: *const c_void = ptr::null();
    // SAFETY: element is a live AXUIElement and attribute is a CFString. Copy
    // follows CoreFoundation's create rule, so a non-null result is owned.
    let error = unsafe {
        AXUIElementCopyAttributeValue(
            element,
            attribute.as_ref() as *const CFString as *const c_void,
            &mut value,
        )
    };
    if error == 0 {
        Ok((!value.is_null()).then_some(OwnedCf(value)))
    } else if error == AX_ERROR_ATTRIBUTE_UNSUPPORTED || error == AX_ERROR_NO_VALUE {
        Ok(None)
    } else if error == AX_ERROR_API_DISABLED {
        Err(InferenceError::AccessibilityPermissionDenied)
    } else {
        Err(InferenceError::AccessibilityUnavailable(
            "AX attribute read",
        ))
    }
}

fn cf_ref<'a>(value: *const c_void) -> Result<&'a CFType, InferenceError> {
    if value.is_null() {
        Err(InferenceError::AccessibilityUnavailable("null CF value"))
    } else {
        // SAFETY: Non-null AX attribute values are live CoreFoundation objects
        // for the lifetime of the owning `OwnedCf`.
        Ok(unsafe { &*value.cast::<CFType>() })
    }
}

struct OwnedCf(*const c_void);

impl Drop for OwnedCf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: This wrapper owns objects returned under the create/copy
            // rules exactly once.
            unsafe { CFRelease(self.0) };
        }
    }
}

fn window_metadata(window_id: u32) -> Result<WindowMetadata, InferenceError> {
    let windows = CGWindowListCopyWindowInfo(CGWindowListOption::empty(), 0)
        .ok_or(InferenceError::AccessibilityUnavailable("window list"))?;
    for index in 0..windows.count() {
        // SAFETY: index is within count; returned dictionary is borrowed.
        let dictionary = unsafe { windows.value_at_index(index) } as *const CFDictionary;
        if dictionary.is_null() {
            continue;
        }
        // SAFETY: Non-null CFArray values here are CFDictionary objects.
        let dictionary = unsafe { &*dictionary };
        if dictionary_i32(dictionary, "kCGWindowNumber") != Some(window_id as i32) {
            continue;
        }
        let pid = dictionary_i32(dictionary, "kCGWindowOwnerPID")
            .ok_or(InferenceError::AccessibilityUnavailable("window pid"))?;
        let bounds = dictionary_bounds(dictionary)?;
        return Ok(WindowMetadata {
            pid: pid as i32,
            bounds,
        });
    }
    Err(InferenceError::MissingNativeWindow)
}

fn dictionary_bounds(dictionary: &CFDictionary) -> Result<WindowBounds, InferenceError> {
    let key = CFString::from_str("kCGWindowBounds");
    // SAFETY: dictionary and key are live CoreFoundation objects.
    let value = unsafe { dictionary.value(key.as_ref() as *const CFString as *const c_void) };
    if value.is_null() {
        return Err(InferenceError::AccessibilityUnavailable("window bounds"));
    }
    // SAFETY: non-null dictionary value is a CF object.
    let value = unsafe { &*value.cast::<CFType>() };
    let bounds = value
        .downcast_ref::<CFDictionary>()
        .ok_or(InferenceError::AccessibilityUnavailable("window bounds"))?;
    let x = dictionary_number(bounds, "X")?;
    let y = dictionary_number(bounds, "Y")?;
    let width = dictionary_number(bounds, "Width")?;
    let height = dictionary_number(bounds, "Height")?;
    if width <= 0.0 || height <= 0.0 {
        return Err(InferenceError::AccessibilityUnavailable("window bounds"));
    }
    Ok(WindowBounds {
        x,
        y,
        width,
        height,
    })
}

fn dictionary_i32(dictionary: &CFDictionary, key: &str) -> Option<i32> {
    let key = CFString::from_str(key);
    // SAFETY: dictionary and key are live CoreFoundation objects.
    let value = unsafe { dictionary.value(key.as_ref() as *const CFString as *const c_void) };
    if value.is_null() {
        return None;
    }
    // SAFETY: non-null dictionary value is a CF object.
    let value = unsafe { &*value.cast::<CFType>() };
    let number = value.downcast_ref::<CFNumber>()?;
    let mut output = 0i32;
    // SAFETY: number is CFNumber and output is valid for kCFNumberIntType.
    let ok = unsafe {
        number.value(
            CFNumberType::IntType,
            (&mut output as *mut i32).cast::<c_void>(),
        )
    };
    ok.then_some(output)
}

fn dictionary_number(dictionary: &CFDictionary, key: &str) -> Result<f64, InferenceError> {
    let key = CFString::from_str(key);
    // SAFETY: dictionary and key are live CoreFoundation objects.
    let value = unsafe { dictionary.value(key.as_ref() as *const CFString as *const c_void) };
    if value.is_null() {
        return Err(InferenceError::AccessibilityUnavailable("window bounds"));
    }
    // SAFETY: non-null dictionary value is a CF object.
    let value = unsafe { &*value.cast::<CFType>() };
    let number = value
        .downcast_ref::<CFNumber>()
        .ok_or(InferenceError::AccessibilityUnavailable("window bounds"))?;
    let mut output = 0.0f64;
    // SAFETY: number is CFNumber and output is valid for kCFNumberFloat64Type.
    let ok = unsafe {
        number.value(
            CFNumberType::Float64Type,
            (&mut output as *mut f64).cast::<c_void>(),
        )
    };
    if ok {
        Ok(output)
    } else {
        Err(InferenceError::AccessibilityUnavailable("window bounds"))
    }
}

struct WindowMetadata {
    pid: i32,
    bounds: WindowBounds,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> *const c_void;
    fn AXUIElementCopyAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *mut *const c_void,
    ) -> i32;
    fn AXValueGetValue(value: *const c_void, value_type: u32, output: *mut c_void) -> u8;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(value: *const c_void);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_global_ax_bounds_to_window_local_pixels() {
        let bbox = window_relative_bbox(
            CGPoint { x: 120.0, y: 70.0 },
            CGSize {
                width: 200.0,
                height: 100.0,
            },
            WindowBounds {
                x: 100.0,
                y: 50.0,
                width: 500.0,
                height: 400.0,
            },
            500,
            400,
        )
        .unwrap();
        assert_eq!(
            bbox,
            PixelRect {
                x: 20.0,
                y: 20.0,
                width: 200.0,
                height: 100.0
            }
        );
    }

    #[test]
    fn rejects_window_geometry_mismatch_and_outside_nodes() {
        assert!(!frame_matches_window(
            CGPoint { x: 0.0, y: 0.0 },
            CGSize {
                width: 10.0,
                height: 10.0
            },
            WindowBounds {
                x: 10.0,
                y: 0.0,
                width: 10.0,
                height: 10.0
            }
        ));
        assert!(
            window_relative_bbox(
                CGPoint { x: 0.0, y: 0.0 },
                CGSize {
                    width: 5.0,
                    height: 5.0
                },
                WindowBounds {
                    x: 10.0,
                    y: 10.0,
                    width: 50.0,
                    height: 50.0
                },
                50,
                50
            )
            .is_none()
        );
        assert!(
            window_scale(
                WindowBounds {
                    x: 0.0,
                    y: 0.0,
                    width: 500.0,
                    height: 400.0,
                },
                250,
                200,
            )
            .is_none()
        );
    }

    #[test]
    fn converts_retina_point_bounds_to_frame_pixel_bounds() {
        let bbox = window_relative_bbox(
            CGPoint { x: 110.0, y: 60.0 },
            CGSize {
                width: 100.0,
                height: 50.0,
            },
            WindowBounds {
                x: 100.0,
                y: 50.0,
                width: 500.0,
                height: 400.0,
            },
            1000,
            800,
        )
        .unwrap();
        assert_eq!(
            bbox,
            PixelRect {
                x: 20.0,
                y: 20.0,
                width: 200.0,
                height: 100.0
            }
        );
    }

    #[test]
    fn normalizes_accessibility_roles_across_platforms() {
        assert_eq!(normalize_role("AXWindow"), "window");
        assert_eq!(normalize_role("AXButton"), "button");
        assert_eq!(normalize_role("AXTextField"), "text");
    }
}
