//! The browser view, as the panel loop sees it: a second sink over the same frames
//! and a second source of the same key events.

/// The browser view and what it takes to bind it again.
pub(crate) struct Web {
    /// None until the port could be bound: one taken at startup is retried.
    pub(crate) view: Option<flipper_ui::remote::RemoteView>,
    pub(crate) remote: Option<String>,
    pub(crate) assets_dir: std::path::PathBuf,
    pub(crate) peer: Option<String>,
    pub(crate) rebind: std::time::Instant,
    /// The last frame a hosted app put on the glass, kept only while one owns the
    /// panel.
    ///
    /// A browser that connects is primed with the frame flipctl last drew for
    /// itself, which is right on any of our own screens and wrong under an app: our
    /// buffer still holds whatever was up before the app took over, so a viewer
    /// arriving after an app had gone quiet was shown the starting spinner and
    /// nothing after it. The app's own frames are not in that buffer, so they are
    /// kept here.
    pub(crate) app_frame_seen: Vec<flipper_ui::pixel::Gray8>,
}
