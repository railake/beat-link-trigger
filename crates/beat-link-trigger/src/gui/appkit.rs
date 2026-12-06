//! Small AppKit helpers shared by the Liquid Glass backdrop ([`super::glass`]) and
//! the native toolbar and menus ([`super::native_chrome`]). macOS only.

use crate::config::Appearance;
use eframe::egui::Color32;
use eframe::CreationContext;
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSColor, NSView,
};
use objc2_foundation::NSString;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// winit's view: the content view of the main window, which egui draws into.
pub fn window_view(cc: &CreationContext<'_>) -> Option<Retained<NSView>> {
    match cc.window_handle().map(|handle| handle.as_raw()) {
        // SAFETY: an AppKit handle's `ns_view` is a valid NSView for as long as
        // the window exists; retaining it keeps it valid while we hold it.
        Ok(RawWindowHandle::AppKit(handle)) => unsafe {
            Retained::retain(handle.ns_view.cast::<NSView>().as_ptr())
        },
        other => {
            log::warn!("No AppKit view for the window: {other:?}");
            None
        }
    }
}

/// An egui color as an sRGB `NSColor`.
pub fn ns_color(color: Color32) -> Retained<NSColor> {
    let [r, g, b, a] = color.to_srgba_unmultiplied().map(|c| f64::from(c) / 255.0);
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a)
}

pub fn ns_string(text: &str) -> Retained<NSString> {
    NSString::from_str(text)
}

/// Give the whole application (menus, toolbar, glass, title bar) the chosen
/// appearance, or the system's for [`Appearance::System`]. Main thread only.
pub fn set_appearance(appearance: Appearance) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    // SAFETY: AppKit string constants, valid for the life of the process.
    let named = match appearance {
        Appearance::System => None,
        Appearance::Light => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua }),
        Appearance::Dark => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }),
    };
    NSApplication::sharedApplication(mtm).setAppearance(named.as_deref());
}
