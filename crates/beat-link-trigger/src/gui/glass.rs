//! Liquid Glass behind the window chrome, through AppKit's own API.
//!
//! From macOS 26 the toolbar, the source list and the footer sit on a real
//! `NSGlassEffectView`, the system material, rather than a look-alike painted by
//! egui. It refracts what is behind the window and follows the accessibility
//! settings (Reduce Transparency, Increase Contrast) the way Finder's sidebar does.
//!
//! egui draws the whole window into one Metal layer (wgpu) inside winit's view, and
//! winit needs that view to stay the window's content view. So the glass view is
//! added as the bottom subview of winit's view and the Metal layer is lifted above
//! it. The glass shows wherever egui leaves the window transparent, which is the
//! chrome; the decks and the library cover it everywhere else. The glass never
//! takes mouse events, so they all still reach egui.
//!
//! Anywhere else (other systems, macOS before 26, or a renderer without a Metal
//! layer of its own) nothing is installed and the chrome stays opaque.

pub use imp::{configure, install, set_tint};

#[cfg(target_os = "macos")]
mod imp {
    use crate::gui::appkit::{ns_color, window_view};
    use eframe::egui::Color32;
    use eframe::CreationContext;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSAutoresizingMaskOptions, NSGlassEffectView, NSGlassEffectViewStyle, NSResponder, NSView,
        NSWindowOrderingMode,
    };
    use objc2_foundation::{NSArray, NSObject, NSPoint, NSRect};
    use std::cell::RefCell;

    thread_local! {
        /// The installed glass, so its tint can follow the appearance.
        static GLASS: RefCell<Option<Retained<GlassBackdrop>>> = const { RefCell::new(None) };
    }

    /// Tint the glass toward `tint`, when it is installed. Main thread only.
    pub fn set_tint(tint: Color32) {
        GLASS.with_borrow(|glass| {
            if let Some(glass) = glass {
                glass.setTintColor(Some(&ns_color(tint)));
            }
        });
    }

    define_class!(
        // SAFETY: NSGlassEffectView has no subclassing requirements, and this
        // subclass adds no state and does not implement Drop.
        #[unsafe(super(NSGlassEffectView, NSView, NSResponder, NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "BLTGlassBackdrop"]
        struct GlassBackdrop;

        impl GlassBackdrop {
            /// Never the target of a click, scroll or drag: AppKit then hands
            /// them to winit's view, the glass's superview, and so to egui.
            #[unsafe(method(hitTest:))]
            fn hit_test(&self, _point: NSPoint) -> *mut NSView {
                std::ptr::null_mut()
            }
        }
    );

    impl GlassBackdrop {
        fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(());
            // SAFETY: initWithFrame: is NSView's designated initializer.
            unsafe { msg_send![super(this), initWithFrame: frame] }
        }
    }

    /// Whether the system offers Liquid Glass (macOS 26 and later).
    fn supported() -> bool {
        AnyClass::get(c"NSGlassEffectView").is_some()
    }

    /// Create the window so the glass can show through it: transparent, and drawn
    /// with Metal (wgpu) rather than OpenGL, whose surface covers native subviews.
    pub fn configure(options: eframe::NativeOptions) -> eframe::NativeOptions {
        if !supported() {
            return options;
        }
        eframe::NativeOptions {
            viewport: options.viewport.with_transparent(true),
            renderer: eframe::Renderer::Wgpu,
            // One frame in flight rather than wgpu's usual two: every frame
            // queued ahead is one more refresh that the decks' waveforms
            // trail the players by (see `playhead`).
            wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
                desired_maximum_frame_latency: Some(1),
                ..options.wgpu_options
            },
            ..options
        }
    }

    /// Put the glass, tinted toward `tint`, behind the window's content. Returns
    /// whether it is showing, which is when the chrome should leave the window
    /// transparent.
    pub fn install(cc: &CreationContext<'_>, tint: Color32) -> bool {
        if !supported() {
            return false;
        }
        let Some(mtm) = MainThreadMarker::new() else {
            log::warn!("Not on the main thread, so leaving the window chrome opaque");
            return false;
        };
        let Some(view) = window_view(cc) else {
            log::warn!("Leaving the window chrome opaque");
            return false;
        };
        let Some(metal) = metal_layer(&view) else {
            log::warn!("The window is not drawn into a Metal layer of its own, so leaving the window chrome opaque");
            return false;
        };

        let glass = GlassBackdrop::new(mtm, view.bounds());
        glass.setStyle(NSGlassEffectViewStyle::Regular);
        glass.setTintColor(Some(&ns_color(tint)));
        glass.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        // The glass takes the window's appearance, which follows the one
        // chosen in Settings (see `appkit::set_appearance`).
        view.addSubview_positioned_relativeTo(&glass, NSWindowOrderingMode::Below, None);
        // The glass's layer and egui's Metal layer are both sublayers of the
        // view's layer; Core Animation draws the higher zPosition in front.
        // SAFETY: zPosition is a CGFloat property of every CALayer.
        let () = unsafe { msg_send![&*metal, setZPosition: 1.0_f64] };
        GLASS.with_borrow_mut(|slot| *slot = Some(glass));
        log::debug!("Liquid Glass installed behind the window chrome");
        true
    }

    /// The Metal layer wgpu renders into: a sublayer of the view's own layer, as
    /// wgpu adds it to views (like winit's) whose layer is not a `CAMetalLayer`.
    fn metal_layer(view: &NSView) -> Option<Retained<AnyObject>> {
        let metal_class = AnyClass::get(c"CAMetalLayer")?;
        // SAFETY: -[NSView layer] returns the view's CALayer, or nil.
        let root: Option<Retained<AnyObject>> = unsafe { msg_send![view, layer] };
        // SAFETY: -[CALayer sublayers] returns an array of CALayers, or nil.
        let sublayers: Option<Retained<NSArray<AnyObject>>> =
            unsafe { msg_send![&*root?, sublayers] };
        let sublayers = sublayers?;
        (0..sublayers.count())
            .map(|i| sublayers.objectAtIndex(i))
            .find(|layer| {
                // SAFETY: every CALayer is an NSObject.
                unsafe { msg_send![&**layer, isKindOfClass: metal_class] }
            })
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    //! Liquid Glass is a macOS feature: the window stays as it was.

    pub fn configure(options: eframe::NativeOptions) -> eframe::NativeOptions {
        options
    }

    pub fn install(_cc: &eframe::CreationContext<'_>, _tint: eframe::egui::Color32) -> bool {
        false
    }

    pub fn set_tint(_tint: eframe::egui::Color32) {}
}
