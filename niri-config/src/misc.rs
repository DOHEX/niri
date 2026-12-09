use crate::appearance::{Color, WorkspaceShadow, WorkspaceShadowPart, DEFAULT_BACKDROP_COLOR};
use crate::utils::{Flag, MergeWith};
use crate::FloatOrInt;

#[derive(knuffel::Decode, Debug, Clone, PartialEq, Eq)]
pub struct SpawnAtStartup {
    #[knuffel(arguments)]
    pub command: Vec<String>,
}

#[derive(knuffel::Decode, Debug, Clone, PartialEq, Eq)]
pub struct SpawnShAtStartup {
    #[knuffel(argument)]
    pub command: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShakeConfig {
    pub off: bool,
    pub max_multiplier: f64,
    pub post_expand_delay_ms: u64,
    pub expand_duration_ms: u64,
    pub decay_duration_ms: u64,
    pub shake_interval_ms: u64,
    pub min_diagonal: f64,
    pub sensitivity: f64,
    pub cooldown_ms: Option<u64>,
    pub behavior: Option<String>,
    pub stopped_threshold_ms: Option<u64>,
    pub shake_relax_ms: Option<u64>,
}

impl Default for ShakeConfig {
    fn default() -> Self {
        Self {
            off: true,
            max_multiplier: 4.5,
            post_expand_delay_ms: 250,
            expand_duration_ms: 200,
            decay_duration_ms: 300,
            shake_interval_ms: 400,
            min_diagonal: 100.0,
            sensitivity: 2.0,
            cooldown_ms: Some(400),
            behavior: Some(String::from("hold")),
            stopped_threshold_ms: Some(50),
            shake_relax_ms: Some(150),
        }
    }
}

#[derive(knuffel::Decode, Debug, PartialEq)]
pub struct ShakeConfigPart {
    #[knuffel(child)]
    pub off: bool,
    #[knuffel(child)]
    pub on: bool,
    #[knuffel(child, unwrap(argument))]
    pub max_multiplier: Option<f64>,
    #[knuffel(child, unwrap(argument))]
    pub post_expand_delay_ms: Option<u64>,
    #[knuffel(child, unwrap(argument))]
    pub expand_duration_ms: Option<u64>,
    #[knuffel(child, unwrap(argument))]
    pub decay_duration_ms: Option<u64>,
    #[knuffel(child, unwrap(argument))]
    pub shake_interval_ms: Option<u64>,
    #[knuffel(child, unwrap(argument))]
    pub min_diagonal: Option<f64>,
    #[knuffel(child, unwrap(argument))]
    pub sensitivity: Option<f64>,
    #[knuffel(child, unwrap(argument))]
    pub cooldown_ms: Option<u64>,
    #[knuffel(child, unwrap(argument, str))]
    pub behavior: Option<String>,
    #[knuffel(child, unwrap(argument))]
    pub stopped_threshold_ms: Option<u64>,
    #[knuffel(child, unwrap(argument))]
    pub shake_relax_ms: Option<u64>,
}

impl MergeWith<ShakeConfigPart> for ShakeConfig {
    fn merge_with(&mut self, part: &ShakeConfigPart) {
        self.off |= part.off;
        if part.on {
            self.off = false;
        }
        merge_clone!((self, part), sensitivity);
        merge_clone!((self, part), max_multiplier);
        merge_clone!((self, part), post_expand_delay_ms);
        merge_clone!((self, part), expand_duration_ms);
        merge_clone!((self, part), decay_duration_ms);
        merge_clone!((self, part), shake_interval_ms);
        merge_clone!((self, part), min_diagonal);
        merge_clone_opt!((self, part), cooldown_ms);
        merge_clone_opt!((self, part), behavior);
        merge_clone_opt!((self, part), stopped_threshold_ms);
        merge_clone_opt!((self, part), shake_relax_ms);
    }
}

#[derive(Debug, PartialEq)]
pub struct Cursor {
    pub xcursor_theme: String,
    pub xcursor_size: u8,
    pub hide_when_typing: bool,
    pub hide_after_inactive_ms: Option<u32>,
    pub shake: ShakeConfig,
}

impl Default for Cursor {
    fn default() -> Self {
        Self {
            xcursor_theme: String::from("default"),
            xcursor_size: 24,
            hide_when_typing: false,
            hide_after_inactive_ms: None,
            shake: Default::default(),
        }
    }
}

#[derive(knuffel::Decode, Debug, PartialEq)]
pub struct CursorPart {
    #[knuffel(child, unwrap(argument))]
    pub xcursor_theme: Option<String>,
    #[knuffel(child, unwrap(argument))]
    pub xcursor_size: Option<u8>,
    #[knuffel(child)]
    pub hide_when_typing: Option<Flag>,
    #[knuffel(child, unwrap(argument))]
    pub hide_after_inactive_ms: Option<u32>,
    #[knuffel(child)]
    pub shake: Option<ShakeConfigPart>,
}

impl MergeWith<CursorPart> for Cursor {
    fn merge_with(&mut self, part: &CursorPart) {
        merge_clone!((self, part), xcursor_theme, xcursor_size);
        merge!((self, part), hide_when_typing);
        merge_clone_opt!((self, part), hide_after_inactive_ms);
        merge!((self, part), shake);
    }
}

#[derive(knuffel::Decode, Debug, Clone, PartialEq)]
pub struct ScreenshotPath(#[knuffel(argument)] pub Option<String>);

impl Default for ScreenshotPath {
    fn default() -> Self {
        Self(Some(String::from(
            "~/Pictures/Screenshots/Screenshot from %Y-%m-%d %H-%M-%S.png",
        )))
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyOverlay {
    pub skip_at_startup: bool,
    pub hide_not_bound: bool,
}

#[derive(knuffel::Decode, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyOverlayPart {
    #[knuffel(child)]
    pub skip_at_startup: Option<Flag>,
    #[knuffel(child)]
    pub hide_not_bound: Option<Flag>,
}

impl MergeWith<HotkeyOverlayPart> for HotkeyOverlay {
    fn merge_with(&mut self, part: &HotkeyOverlayPart) {
        merge!((self, part), skip_at_startup, hide_not_bound);
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ConfigNotification {
    pub disable_failed: bool,
}

#[derive(knuffel::Decode, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ConfigNotificationPart {
    #[knuffel(child)]
    pub disable_failed: Option<Flag>,
}

impl MergeWith<ConfigNotificationPart> for ConfigNotification {
    fn merge_with(&mut self, part: &ConfigNotificationPart) {
        merge!((self, part), disable_failed);
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Clipboard {
    pub disable_primary: bool,
}

#[derive(knuffel::Decode, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardPart {
    #[knuffel(child)]
    pub disable_primary: Option<Flag>,
}

impl MergeWith<ClipboardPart> for Clipboard {
    fn merge_with(&mut self, part: &ClipboardPart) {
        merge!((self, part), disable_primary);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Overview {
    pub zoom: f64,
    pub backdrop_color: Color,
    pub workspace_shadow: WorkspaceShadow,
    /// Optional zoom presets for cycling. If None/empty, zoom cycling is disabled.
    pub zoom_presets: Option<Vec<f64>>,
}

impl Default for Overview {
    fn default() -> Self {
        Self {
            zoom: 0.5,
            backdrop_color: DEFAULT_BACKDROP_COLOR,
            workspace_shadow: WorkspaceShadow::default(),
            zoom_presets: None,
        }
    }
}

/// Wrapper for parsing zoom presets from KDL arguments.
/// Usage: `zoom-presets 0.5 0.25 0.1`
#[derive(knuffel::Decode, Debug, Clone, PartialEq)]
pub struct ZoomPresets(#[knuffel(arguments)] pub Vec<f64>);

#[derive(knuffel::Decode, Debug, Clone, PartialEq)]
pub struct OverviewPart {
    #[knuffel(child, unwrap(argument))]
    pub zoom: Option<FloatOrInt<0, 1>>,
    #[knuffel(child)]
    pub backdrop_color: Option<Color>,
    #[knuffel(child)]
    pub workspace_shadow: Option<WorkspaceShadowPart>,
    #[knuffel(child)]
    pub zoom_presets: Option<ZoomPresets>,
}

impl MergeWith<OverviewPart> for Overview {
    fn merge_with(&mut self, part: &OverviewPart) {
        merge!((self, part), zoom, workspace_shadow);
        merge_clone!((self, part), backdrop_color);
        if let Some(presets) = &part.zoom_presets {
            self.zoom_presets = Some(presets.0.clone());
        }
    }
}

#[derive(knuffel::Decode, Debug, Default, Clone, PartialEq, Eq)]
pub struct Environment(#[knuffel(children)] pub Vec<EnvironmentVariable>);

#[derive(knuffel::Decode, Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentVariable {
    #[knuffel(node_name)]
    pub name: String,
    #[knuffel(argument)]
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XwaylandSatellite {
    pub off: bool,
    pub path: String,
}

impl Default for XwaylandSatellite {
    fn default() -> Self {
        Self {
            off: false,
            path: String::from("xwayland-satellite"),
        }
    }
}

#[derive(knuffel::Decode, Debug, Clone, PartialEq, Eq)]
pub struct XwaylandSatellitePart {
    #[knuffel(child)]
    pub off: bool,
    #[knuffel(child)]
    pub on: bool,
    #[knuffel(child, unwrap(argument))]
    pub path: Option<String>,
}

impl MergeWith<XwaylandSatellitePart> for XwaylandSatellite {
    fn merge_with(&mut self, part: &XwaylandSatellitePart) {
        self.off |= part.off;
        if part.on {
            self.off = false;
        }

        merge_clone!((self, part), path);
    }
}

/// Corner of the output to put the minimized-window strip in.
#[derive(knuffel::DecodeScalar, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MinimizedPosition {
    TopLeft,
    TopRight,
    #[default]
    BottomLeft,
    BottomRight,
}

impl MinimizedPosition {
    pub fn is_top(self) -> bool {
        matches!(self, Self::TopLeft | Self::TopRight)
    }

    pub fn is_left(self) -> bool {
        matches!(self, Self::TopLeft | Self::BottomLeft)
    }
}

/// On-screen strip of minimized windows.
#[derive(Debug, Clone, PartialEq)]
pub struct MinimizedWindows {
    pub off: bool,
    pub position: MinimizedPosition,
    /// Length of the longer side of a thumbnail, in logical pixels.
    pub size: f64,
    /// Gap between thumbnails, and between the strip and the output edges.
    pub gaps: f64,
}

impl Default for MinimizedWindows {
    fn default() -> Self {
        Self {
            off: false,
            position: MinimizedPosition::BottomLeft,
            size: 96.,
            gaps: 8.,
        }
    }
}

#[derive(knuffel::Decode, Debug, Clone, PartialEq)]
pub struct MinimizedWindowsPart {
    #[knuffel(child)]
    pub off: bool,
    #[knuffel(child)]
    pub on: bool,
    #[knuffel(child, unwrap(argument))]
    pub position: Option<MinimizedPosition>,
    #[knuffel(child, unwrap(argument))]
    pub size: Option<FloatOrInt<16, 1024>>,
    #[knuffel(child, unwrap(argument))]
    pub gaps: Option<FloatOrInt<0, 256>>,
}

impl MergeWith<MinimizedWindowsPart> for MinimizedWindows {
    fn merge_with(&mut self, part: &MinimizedWindowsPart) {
        self.off |= part.off;
        if part.on {
            self.off = false;
        }

        merge_clone!((self, part), position);
        merge!((self, part), size, gaps);
    }
}
