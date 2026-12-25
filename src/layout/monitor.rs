use std::cmp::min;
use std::iter::zip;
use std::rc::Rc;
use std::time::Duration;

use niri_config::{CornerRadius, LayoutPart, MainAxis};
use smithay::backend::renderer::element::utils::{
    CropRenderElement, Relocate, RelocateRenderElement, RescaleRenderElement,
};
use smithay::backend::renderer::element::RenderElement;
use smithay::output::Output;
use smithay::utils::{Logical, Point, Rectangle, Size};

use super::axis::AxisMap;
use super::floating::{FloatingSpace, FloatingSpaceRenderElement};
use super::insert_hint_element::{InsertHintElement, InsertHintRenderElement};
use super::scrolling::{Column, ColumnWidth};
use super::tile::Tile;
use super::workspace::{
    compute_working_area, OutputId, Workspace, WorkspaceAddWindowTarget, WorkspaceId,
    WorkspaceRenderElement,
};
use super::{compute_overview_zoom, ActivateWindow, HitType, LayoutElement, Options, RemovedTile};
use crate::animation::{Animation, Clock};
use crate::input::swipe_tracker::SwipeTracker;
use crate::layout::tile::TileRenderElement;
use crate::layout::{LayoutElementRenderElement, RenderLayer};
use crate::niri_render_elements;
use crate::render_helpers::renderer::NiriRenderer;
use crate::render_helpers::shadow::ShadowRenderElement;
use crate::render_helpers::solid_color::SolidColorRenderElement;
use crate::render_helpers::texture::UniversalTextureRenderElement;
use crate::render_helpers::xray::XrayPos;
use crate::render_helpers::RenderCtx;
use crate::rubber_band::RubberBand;
use crate::utils::transaction::Transaction;
use crate::utils::{
    output_size, round_logical_in_physical, round_logical_in_physical_max1, ResizeEdge,
};

/// Amount of touchpad movement to scroll the cross-axis span of one workspace.
const WORKSPACE_GESTURE_MOVEMENT: f64 = 300.;

const WORKSPACE_GESTURE_RUBBER_BAND: RubberBand = RubberBand {
    stiffness: 0.5,
    limit: 0.05,
};

/// Amount of DnD edge scrolling to scroll the cross-axis span of one workspace.
///
/// This constant is tied to the default dnd-edge-workspace-switch max-speed setting.
const WORKSPACE_DND_EDGE_SCROLL_MOVEMENT: f64 = 1500.;

#[derive(Debug)]
pub struct Monitor<W: LayoutElement> {
    /// Output for this monitor.
    pub(super) output: Output,
    /// Cached name of the output.
    output_name: String,
    /// Latest known scale for this output.
    scale: smithay::output::Scale,
    /// Latest known size for this output.
    view_size: Size<f64, Logical>,
    /// Latest known working area for this output.
    ///
    /// Not rounded to physical pixels.
    // FIXME: since this is used for things like DnD scrolling edges in the overview, ideally this
    // should only consider overlay and top layer-shell surfaces. However, Smithay doesn't easily
    // let you do this at the moment.
    working_area: Rectangle<f64, Logical>,
    /// Sticky floating windows shown on all workspaces of this monitor.
    pub(super) sticky: FloatingSpace<W>,
    // Must always contain at least one.
    pub(super) workspaces: Vec<Workspace<W>>,
    /// Index of the currently active workspace.
    pub(super) active_workspace_idx: usize,
    /// ID of the previously active workspace.
    pub(super) previous_workspace_id: Option<WorkspaceId>,
    /// In-progress switch between workspaces.
    pub(super) workspace_switch: Option<WorkspaceSwitch>,
    /// Indication where an interactively-moved window is about to be placed.
    pub(super) insert_hint: Option<InsertHint>,
    /// Insert hint element for rendering.
    insert_hint_element: InsertHintElement,
    /// Location to render the insert hint element.
    insert_hint_render_loc: Option<InsertHintRenderLoc>,
    /// Whether this output is marked `isolated` in config.
    ///
    /// Isolated outputs are kept out of the overview and compositor UI chrome (for
    /// projection/signage/capture use). Refreshed from config on output add and config reload.
    pub(super) isolated: bool,
    /// Whether the overview is open.
    pub(super) overview_open: bool,
    /// Progress of the overview zoom animation, 1 is fully in overview.
    overview_progress: Option<OverviewProgress>,
    /// Target overview zoom level (runtime, may differ from config default).
    overview_zoom_target: f64,
    /// Animation for smooth zoom transitions.
    overview_zoom_anim: Option<Animation>,
    /// Current index in zoom presets for cycling.
    overview_zoom_preset_idx: usize,
    /// Clock for driving animations.
    pub(super) clock: Clock,
    /// Configurable properties of the layout as received from the parent layout.
    pub(super) base_options: Rc<Options>,
    /// Configurable properties of the layout.
    pub(super) options: Rc<Options>,
    /// Whether focus is on sticky windows or the active workspace.
    active_space: ActiveSpace,
    /// Layout config overrides for this monitor.
    layout_config: Option<niri_config::LayoutPart>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveSpace {
    Workspace,
    Sticky,
}

#[derive(Debug)]
pub enum WorkspaceSwitch {
    Animation(Animation),
    Gesture(WorkspaceSwitchGesture),
}

#[derive(Debug)]
pub struct WorkspaceSwitchGesture {
    /// Index of the workspace where the gesture was started.
    center_idx: usize,
    /// Fractional workspace index where the gesture was started.
    ///
    /// Can differ from center_idx when starting a gesture in the middle between workspaces, for
    /// example by "catching" an animation.
    start_idx: f64,
    /// Current, fractional workspace index.
    pub(super) current_idx: f64,
    /// Animation for the extra offset to the current position.
    ///
    /// For example, if there's a workspace switch during a DnD scroll.
    animation: Option<Animation>,
    tracker: SwipeTracker,
    /// Whether the gesture is controlled by the touchpad.
    is_touchpad: bool,
    /// Whether the gesture is clamped to +-1 workspace around the center.
    is_clamped: bool,

    // If this gesture is for drag-and-drop scrolling, this is the last event's unadjusted
    // timestamp.
    dnd_last_event_time: Option<Duration>,
    // Time when the drag-and-drop scroll delta became non-zero, used for debouncing.
    //
    // If `None` then the scroll delta is currently zero.
    dnd_nonzero_start_time: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InsertPosition {
    NewColumn(usize),
    InColumn(usize, usize),
    Floating,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InsertWorkspace {
    Existing(WorkspaceId),
    NewAt(usize),
}

#[derive(Debug)]
pub(super) struct InsertHint {
    pub workspace: InsertWorkspace,
    pub position: InsertPosition,
    pub corner_radius: CornerRadius,
}

#[derive(Debug, Clone, Copy)]
struct InsertHintRenderLoc {
    workspace: InsertWorkspace,
    location: Point<f64, Logical>,
}

#[derive(Debug)]
pub(super) enum OverviewProgress {
    Animation(Animation),
    Value(f64),
}

/// Where to put a newly added window.
#[derive(Debug, Default, PartialEq, Eq)]
pub enum MonitorAddWindowTarget<'a, W: LayoutElement> {
    /// No particular preference.
    #[default]
    Auto,
    /// On this workspace.
    Workspace {
        /// Id of the target workspace.
        id: WorkspaceId,
        /// Override where the window will open as a new column.
        column_idx: Option<usize>,
    },
    /// Next to this existing window.
    NextTo(&'a W::Id),
}

impl<'a, W: LayoutElement> Copy for MonitorAddWindowTarget<'a, W> {}

impl<'a, W: LayoutElement> Clone for MonitorAddWindowTarget<'a, W> {
    fn clone(&self) -> Self {
        *self
    }
}

niri_render_elements! {
    MonitorInnerRenderElement<R> => {
        Floating = CropRenderElement<FloatingSpaceRenderElement<R>>,
        Workspace = CropRenderElement<WorkspaceRenderElement<R>>,
        InsertHint = CropRenderElement<InsertHintRenderElement>,
        UncroppedInsertHint = InsertHintRenderElement,
        Shadow = ShadowRenderElement,
        SolidColor = SolidColorRenderElement,
    }
}

pub type MonitorRenderElement<R> =
    RelocateRenderElement<RescaleRenderElement<MonitorInnerRenderElement<R>>>;

impl WorkspaceSwitch {
    pub fn current_idx(&self) -> f64 {
        match self {
            WorkspaceSwitch::Animation(anim) => anim.value(),
            WorkspaceSwitch::Gesture(gesture) => {
                gesture.current_idx + gesture.animation.as_ref().map_or(0., |anim| anim.value())
            }
        }
    }

    pub fn target_idx(&self) -> f64 {
        match self {
            WorkspaceSwitch::Animation(anim) => anim.to(),
            WorkspaceSwitch::Gesture(gesture) => gesture.current_idx,
        }
    }

    pub fn offset(&mut self, delta: isize) {
        match self {
            WorkspaceSwitch::Animation(anim) => anim.offset(delta as f64),
            WorkspaceSwitch::Gesture(gesture) => {
                if delta >= 0 {
                    gesture.center_idx += delta as usize;
                } else {
                    gesture.center_idx -= (-delta) as usize;
                }
                gesture.start_idx += delta as f64;
                gesture.current_idx += delta as f64;
            }
        }
    }

    fn is_animation_ongoing(&self) -> bool {
        match self {
            WorkspaceSwitch::Animation(_) => true,
            WorkspaceSwitch::Gesture(gesture) => gesture.animation.is_some(),
        }
    }
}

impl WorkspaceSwitchGesture {
    fn min_max(&self, workspace_count: usize) -> (f64, f64) {
        if self.is_clamped {
            let min = self.center_idx.saturating_sub(1) as f64;
            let max = (self.center_idx + 1).min(workspace_count - 1) as f64;
            (min, max)
        } else {
            (0., (workspace_count - 1) as f64)
        }
    }

    fn animate_from(&mut self, from: f64, clock: Clock, config: niri_config::Animation) {
        let current = self.animation.as_ref().map_or(0., Animation::value);
        self.animation = Some(Animation::new(clock, from + current, 0., 0., config));
    }
}

impl InsertWorkspace {
    fn existing_id(self) -> Option<WorkspaceId> {
        match self {
            InsertWorkspace::Existing(id) => Some(id),
            InsertWorkspace::NewAt(_) => None,
        }
    }
}

impl OverviewProgress {
    pub fn value(&self) -> f64 {
        match self {
            OverviewProgress::Animation(anim) => anim.value(),
            OverviewProgress::Value(v) => *v,
        }
    }

    pub fn clamped_value(&self) -> f64 {
        match self {
            OverviewProgress::Animation(anim) => anim.clamped_value(),
            OverviewProgress::Value(v) => *v,
        }
    }
}

impl From<&super::OverviewProgress> for OverviewProgress {
    fn from(value: &super::OverviewProgress) -> Self {
        match value {
            super::OverviewProgress::Animation(anim) => Self::Animation(anim.clone()),
            super::OverviewProgress::Gesture(gesture) => Self::Value(gesture.value),
            super::OverviewProgress::Open => Self::Value(1.),
        }
    }
}

impl<W: LayoutElement> Monitor<W> {
    pub fn new(
        output: Output,
        mut workspaces: Vec<Workspace<W>>,
        ws_id_to_activate: Option<WorkspaceId>,
        clock: Clock,
        base_options: Rc<Options>,
        layout_config: Option<LayoutPart>,
        isolated: bool,
    ) -> Self {
        let options =
            Rc::new(Options::clone(&base_options).with_merged_layout(layout_config.as_ref()));

        let scale = output.current_scale();
        let view_size = output_size(&output);
        let working_area = compute_working_area(&output);
        let sticky = FloatingSpace::new(
            view_size,
            working_area,
            scale.fractional_scale(),
            clock.clone(),
            options.clone(),
        );

        // Prepare the workspaces: set output, empty first, empty last.
        let mut active_workspace_idx = 0;

        for (idx, ws) in workspaces.iter_mut().enumerate() {
            assert!(ws.has_windows_or_name());

            ws.set_output(Some(output.clone()));
            ws.update_config(options.clone());

            if ws_id_to_activate.is_some_and(|id| ws.id() == id) {
                active_workspace_idx = idx;
            }
        }

        // Hidden workspaces should always be at the end.
        let mut hidden_workspaces = Vec::new();
        let mut i = 0;
        while i < workspaces.len() {
            if workspaces[i].hidden {
                let ws = workspaces.remove(i);
                hidden_workspaces.push(ws);
                if i < active_workspace_idx {
                    active_workspace_idx = active_workspace_idx.saturating_sub(1);
                }
            } else {
                i += 1;
            }
        }

        if options.layout.empty_workspace_above_first && !workspaces.is_empty() {
            let ws = Workspace::new(output.clone(), clock.clone(), options.clone());
            workspaces.insert(0, ws);
            active_workspace_idx += 1;
        }

        let ws = Workspace::new(output.clone(), clock.clone(), options.clone());
        workspaces.push(ws);

        // Add hidden workspaces at the end
        workspaces.extend(hidden_workspaces);

        Self {
            output_name: output.name(),
            output,
            scale,
            view_size,
            working_area,
            workspaces,
            active_workspace_idx,
            previous_workspace_id: None,
            insert_hint: None,
            insert_hint_element: InsertHintElement::new(options.layout.insert_hint),
            insert_hint_render_loc: None,
            isolated,
            overview_open: false,
            overview_progress: None,
            overview_zoom_target: options.overview.zoom,
            overview_zoom_anim: None,
            overview_zoom_preset_idx: 0,
            workspace_switch: None,
            clock,
            base_options,
            options,
            sticky,
            active_space: ActiveSpace::Workspace,
            layout_config,
        }
    }

    pub fn into_workspaces(mut self) -> Vec<Workspace<W>> {
        self.workspaces.retain(|ws| ws.has_windows_or_name());

        for ws in &mut self.workspaces {
            ws.set_output(None);
        }

        self.workspaces
    }

    pub fn into_workspaces_and_sticky(mut self) -> (Vec<Workspace<W>>, Vec<Tile<W>>) {
        self.workspaces.retain(|ws| ws.has_windows_or_name());

        for ws in &mut self.workspaces {
            ws.set_output(None);
        }

        (self.workspaces, self.sticky.into_tiles())
    }

    pub fn output(&self) -> &Output {
        &self.output
    }

    pub fn output_name(&self) -> &String {
        &self.output_name
    }

    pub fn active_workspace_idx(&self) -> usize {
        self.active_workspace_idx
    }

    pub fn active_workspace_ref(&self) -> &Workspace<W> {
        &self.workspaces[self.active_workspace_idx]
    }

    fn overview_axis(&self) -> AxisMap {
        self.active_workspace_ref().axis()
    }

    fn map_point_out(&self, point: Point<f64, Logical>) -> Point<f64, Logical> {
        self.overview_axis().point_out(point)
    }

    fn map_size_out(&self, size: Size<f64, Logical>) -> Size<f64, Logical> {
        self.overview_axis().size_out(size)
    }

    fn map_rect_in(&self, rect: Rectangle<f64, Logical>) -> Rectangle<f64, Logical> {
        self.overview_axis().rect_in(rect)
    }

    fn map_rect_out(&self, rect: Rectangle<f64, Logical>) -> Rectangle<f64, Logical> {
        self.overview_axis().rect_out(rect)
    }

    pub fn find_named_workspace(&self, workspace_name: &str) -> Option<&Workspace<W>> {
        self.workspaces.iter().find(|ws| {
            ws.name
                .as_ref()
                .is_some_and(|name| name.eq_ignore_ascii_case(workspace_name))
        })
    }

    pub fn find_named_workspace_index(&self, workspace_name: &str) -> Option<usize> {
        self.workspaces.iter().position(|ws| {
            ws.name
                .as_ref()
                .is_some_and(|name| name.eq_ignore_ascii_case(workspace_name))
        })
    }

    pub fn active_workspace(&mut self) -> &mut Workspace<W> {
        &mut self.workspaces[self.active_workspace_idx]
    }

    pub fn idx_of_ws(&self, id: WorkspaceId) -> Option<usize> {
        self.workspaces.iter().position(|ws| ws.id() == id)
    }

    pub fn has_ws(&self, id: WorkspaceId) -> bool {
        self.idx_of_ws(id).is_some()
    }

    pub fn windows(&self) -> impl Iterator<Item = &W> {
        let sticky = self.sticky.tiles().map(Tile::window);
        let workspace = self.workspaces.iter().flat_map(|ws| ws.windows());
        sticky.chain(workspace)
    }

    fn make_tile(&self, window: W) -> Tile<W> {
        Tile::new(
            window,
            self.view_size,
            self.scale.fractional_scale(),
            self.clock.clone(),
            self.options.clone(),
        )
    }

    pub fn sticky_has_window(&self, window: &W::Id) -> bool {
        self.sticky.has_window(window)
    }

    pub fn activate_sticky_window(&mut self, window: &W::Id) -> bool {
        if self.sticky.activate_window(window) {
            self.active_space = ActiveSpace::Sticky;
            return true;
        }

        false
    }

    pub fn activate_sticky_window_without_raising(&mut self, window: &W::Id) -> bool {
        if self.sticky.activate_window_without_raising(window) {
            self.active_space = ActiveSpace::Sticky;
            return true;
        }

        false
    }

    pub fn focus_workspace(&mut self) {
        self.active_space = ActiveSpace::Workspace;
    }

    pub fn sticky_is_active(&self) -> bool {
        self.active_space == ActiveSpace::Sticky
    }

    pub fn focus_floating(&mut self) {
        if self.sticky_is_active() {
            return;
        }
        if !self.active_workspace_ref().floating().is_empty() {
            self.active_workspace().focus_floating();
        } else if !self.sticky.is_empty() {
            self.active_space = ActiveSpace::Sticky;
        }
    }

    pub fn focus_tiling(&mut self) {
        if self.active_workspace_ref().scrolling().is_empty() {
            return;
        }
        self.focus_workspace();
        self.active_workspace().focus_tiling();
    }

    pub fn switch_focus_floating_tiling(&mut self) {
        if self.sticky_is_active() || self.active_workspace_ref().floating_is_active() {
            self.focus_tiling();
        } else {
            self.focus_floating();
        }
    }

    pub fn has_window(&self, window: &W::Id) -> bool {
        self.windows().any(|win| win.id() == window)
    }

    pub fn add_workspace_at(&mut self, idx: usize) {
        let ws = Workspace::new(
            self.output.clone(),
            self.clock.clone(),
            self.options.clone(),
        );

        self.workspaces.insert(idx, ws);
        if idx <= self.active_workspace_idx {
            self.active_workspace_idx += 1;
        }

        if let Some(switch) = &mut self.workspace_switch {
            if idx as f64 <= switch.target_idx() {
                switch.offset(1);
            }
        }
    }

    /// Returns the index of an empty workspace at `idx` that a window can be put into.
    ///
    /// Adds a new workspace at `idx`, unless `idx` points at the top (with
    /// `empty_workspace_above_first`) or the bottom empty workspace, which are reused instead.
    pub fn add_or_reuse_empty_workspace_at(&mut self, idx: usize) -> usize {
        if self.options.layout.empty_workspace_above_first && idx == 0 {
            0
        } else if self.workspaces.len() - 1 <= idx {
            self.workspaces.len() - 1
        } else {
            self.add_workspace_at(idx);
            idx
        }
    }

    pub fn add_workspace_top(&mut self) {
        self.add_workspace_at(0);
    }

    pub fn add_workspace_bottom(&mut self) {
        // The bottom of the visible region; hidden workspaces stay past it.
        let visible_end = self
            .workspaces
            .iter()
            .position(|ws| ws.hidden)
            .unwrap_or(self.workspaces.len());
        self.add_workspace_at(visible_end);
    }

    pub fn activate_workspace(&mut self, idx: usize) {
        self.activate_workspace_with_anim_config(idx, None);
    }

    pub fn activate_workspace_with_anim_config(
        &mut self,
        idx: usize,
        config: Option<niri_config::Animation>,
    ) {
        // FIXME: also compute and use current velocity.
        let current_idx = self.workspace_render_idx();

        if self.active_workspace_idx != idx {
            self.previous_workspace_id = Some(self.workspaces[self.active_workspace_idx].id());
        }

        let prev_active_idx = self.active_workspace_idx;

        self.active_workspace_idx = idx;

        let config = config.unwrap_or(self.options.animations.workspace_switch.0);

        match &mut self.workspace_switch {
            // During a DnD scroll, we want to visually animate even if idx matches the active idx.
            Some(WorkspaceSwitch::Gesture(gesture)) if gesture.dnd_last_event_time.is_some() => {
                gesture.center_idx = idx;

                // Adjust start_idx to make current_idx point at idx.
                let current_pos = gesture.current_idx - gesture.start_idx;
                gesture.start_idx = idx as f64 - current_pos;
                let prev_current_idx = gesture.current_idx;
                gesture.current_idx = idx as f64;

                let current_idx_delta = gesture.current_idx - prev_current_idx;
                gesture.animate_from(-current_idx_delta, self.clock.clone(), config);
            }
            _ => {
                // Don't animate if nothing changed.
                if prev_active_idx == idx {
                    return;
                }

                // Remove hidden if the previous active workspace was forced
                // unhidden. This moves that workspace to the hidden block and
                // can clean up empty workspaces, so the target index has to be
                // resolved again afterwards.
                let target_id = self.workspaces[idx].id();
                self.hide_needs_hidden(prev_active_idx);
                let idx = self
                    .workspaces
                    .iter()
                    .position(|ws| ws.id() == target_id)
                    .unwrap_or_else(|| self.active_workspace_idx.min(self.workspaces.len() - 1));
                self.active_workspace_idx = idx;

                // Hiding the previous workspace shrinks the visible region, so the old render
                // index may now point into the hidden block or past the end.
                let visible_end = self
                    .workspaces
                    .iter()
                    .position(|ws| ws.hidden)
                    .unwrap_or(self.workspaces.len());
                let current_idx = current_idx.min(visible_end.saturating_sub(1) as f64);

                self.workspace_switch = Some(WorkspaceSwitch::Animation(Animation::new(
                    self.clock.clone(),
                    current_idx,
                    idx as f64,
                    0.,
                    config,
                )));
            }
        }
    }

    pub(super) fn resolve_add_window_target<'a>(
        &mut self,
        target: MonitorAddWindowTarget<'a, W>,
    ) -> (usize, WorkspaceAddWindowTarget<'a, W>) {
        match target {
            MonitorAddWindowTarget::Auto => {
                (self.active_workspace_idx, WorkspaceAddWindowTarget::Auto)
            }
            MonitorAddWindowTarget::Workspace { id, column_idx } => {
                let idx = self.idx_of_ws(id).unwrap();
                let target = if let Some(column_idx) = column_idx {
                    WorkspaceAddWindowTarget::NewColumnAt(column_idx)
                } else {
                    WorkspaceAddWindowTarget::Auto
                };
                (idx, target)
            }
            MonitorAddWindowTarget::NextTo(win_id) => {
                let idx = self
                    .workspaces
                    .iter_mut()
                    .position(|ws| ws.has_window(win_id))
                    .unwrap();
                (idx, WorkspaceAddWindowTarget::NextTo(win_id))
            }
        }
    }

    pub fn add_window(
        &mut self,
        window: W,
        target: MonitorAddWindowTarget<W>,
        activate: ActivateWindow,
        width: ColumnWidth,
        is_full_width: bool,
        is_floating: bool,
        is_sticky: bool,
        force_unhide_workspace: bool,
    ) {
        if is_sticky {
            let mut tile = self.make_tile(window);
            tile.restore_to_floating = true;

            let activate =
                activate.map_smart(|| !self.active_workspace_ref().is_active_pending_fullscreen());
            self.sticky.add_tile(tile, activate);
            if activate {
                self.active_space = ActiveSpace::Sticky;
            }
            return;
        }

        // Currently, everything a workspace sets on a Tile is the same across all workspaces of a
        // monitor. So we can use any workspace, not necessarily the exact target workspace.
        let tile = self.workspaces[0].make_tile(window);

        self.add_tile(
            tile,
            target,
            activate,
            true,
            width,
            is_full_width,
            is_floating,
            None,
            force_unhide_workspace,
        );
    }

    pub fn add_sticky_tile(&mut self, mut tile: Tile<W>, activate: bool) {
        tile.restore_to_floating = true;
        self.sticky.add_tile(tile, activate);
        if activate {
            self.active_space = ActiveSpace::Sticky;
        }
    }

    pub fn remove_sticky_tile(&mut self, window: &W::Id) -> Option<RemovedTile<W>> {
        if !self.sticky.has_window(window) {
            return None;
        }

        let mut removed = self.sticky.remove_tile(window);
        removed.is_sticky = true;
        if self.active_space == ActiveSpace::Sticky && self.sticky.active_window().is_none() {
            self.active_space = ActiveSpace::Workspace;
        }

        Some(removed)
    }

    pub fn add_column(
        &mut self,
        mut workspace_idx: usize,
        column: Column<W>,
        activate: bool,
        anim: Option<niri_config::Animation>,
    ) {
        // A hidden workspace must never become the active one, since it isn't
        // rendered. Unhide it first, marking it to hide again on switching away
        // (the same force-unhide path add_tile uses).
        if activate && self.workspaces[workspace_idx].hidden {
            let ws_id = self.workspaces[workspace_idx].id();
            if let Some(idx) = self.unhide_workspace_by_id(ws_id, true) {
                workspace_idx = idx;
            }
        }

        let first_hidden_idx = self.workspaces.iter().position(|ws| ws.hidden);
        let is_last_visible = first_hidden_idx
            .map(|hidden_idx| workspace_idx + 1 == hidden_idx)
            .unwrap_or(workspace_idx == self.workspaces.len() - 1);

        let workspace = &mut self.workspaces[workspace_idx];

        workspace.add_column(column, activate, anim);

        // After adding a new window, workspace becomes this output's own.
        if workspace.name().is_none() {
            workspace.original_outputs = vec![OutputId::new(&self.output)];
        }

        // Insert a new empty workspace.
        if is_last_visible {
            if first_hidden_idx.is_some() {
                self.ensure_empty_before_hidden();
            } else {
                self.add_workspace_bottom();
            }
        }

        if self.options.layout.empty_workspace_above_first && workspace_idx == 0 {
            self.add_workspace_top();
            workspace_idx += 1;
        }

        if activate {
            self.activate_workspace(workspace_idx);
        }
    }

    pub fn add_tile(
        &mut self,
        tile: Tile<W>,
        target: MonitorAddWindowTarget<W>,
        activate: ActivateWindow,
        // FIXME: Refactor ActivateWindow enum to make this better.
        allow_to_activate_workspace: bool,
        width: ColumnWidth,
        is_full_width: bool,
        is_floating: bool,
        anim: Option<niri_config::Animation>,
        force_unhide_workspace: bool,
    ) {
        let (mut workspace_idx, target) = self.resolve_add_window_target(target);

        // Force-unhide the workspace if requested and it's hidden. Also unhide
        // whenever this tile is going to activate its workspace: a hidden
        // workspace must never become the active one, since it isn't rendered.
        // This is the same condition used to activate below, evaluated before
        // anything moves.
        let will_activate = allow_to_activate_workspace && activate.map_smart(|| false);
        if (force_unhide_workspace || will_activate) && self.workspaces[workspace_idx].hidden {
            let ws_id = self.workspaces[workspace_idx].id();
            if let Some(idx) = self.unhide_workspace_by_id(ws_id, true) {
                workspace_idx = idx;
            }
        }

        let first_hidden_idx = self.workspaces.iter().position(|ws| ws.hidden);
        let is_last_visible = first_hidden_idx
            .map(|hidden_idx| workspace_idx + 1 == hidden_idx)
            .unwrap_or(workspace_idx == self.workspaces.len() - 1);

        let workspace = &mut self.workspaces[workspace_idx];

        workspace.add_tile(
            tile,
            target,
            activate,
            width,
            is_full_width,
            is_floating,
            anim,
        );

        // After adding a new window, workspace becomes this output's own.
        if workspace.name().is_none() {
            workspace.original_outputs = vec![OutputId::new(&self.output)];
        }

        if is_last_visible {
            if first_hidden_idx.is_some() {
                self.ensure_empty_before_hidden();
            } else {
                self.add_workspace_bottom();
            }
        }

        if self.options.layout.empty_workspace_above_first && workspace_idx == 0 {
            self.add_workspace_top();
            workspace_idx += 1;
        }

        if allow_to_activate_workspace && activate.map_smart(|| false) {
            self.activate_workspace(workspace_idx);
        }
    }

    pub fn ensure_empty_before_hidden(&mut self) {
        let first_hidden_idx = self.workspaces.iter().position(|ws| ws.hidden);

        if let Some(hidden_idx) = first_hidden_idx {
            if hidden_idx == 0 || self.workspaces[hidden_idx - 1].has_windows_or_name() {
                self.add_workspace_at(hidden_idx);
            }
        }
    }

    pub fn add_tile_to_column(
        &mut self,
        mut workspace_idx: usize,
        column_idx: usize,
        tile_idx: Option<usize>,
        tile: Tile<W>,
        activate: bool,
        // FIXME: Refactor ActivateWindow enum to make this better.
        allow_to_activate_workspace: bool,
    ) {
        // A hidden workspace must never become the active one; unhide it first
        // if this tile is going to activate it.
        if allow_to_activate_workspace && activate && self.workspaces[workspace_idx].hidden {
            let ws_id = self.workspaces[workspace_idx].id();
            if let Some(idx) = self.unhide_workspace_by_id(ws_id, true) {
                workspace_idx = idx;
            }
        }

        let workspace = &mut self.workspaces[workspace_idx];

        workspace.add_tile_to_column(column_idx, tile_idx, tile, activate);

        // After adding a new window, workspace becomes this output's own.
        if workspace.name().is_none() {
            workspace.original_outputs = vec![OutputId::new(&self.output)];
        }

        // Since we're adding window to an existing column, the workspace isn't empty, and
        // therefore cannot be the last one, so we never need to insert a new empty workspace.

        if allow_to_activate_workspace && activate {
            self.activate_workspace(workspace_idx);
        }
    }

    pub fn clean_up_workspaces(&mut self) {
        assert!(self.workspace_switch.is_none());
        let last_hidden_idx = self.workspaces.iter().position(|ws| ws.hidden);

        let range_start = if self.options.layout.empty_workspace_above_first {
            1
        } else {
            0
        };
        let last_index_to_clean = if let Some(last_hidden_idx) = last_hidden_idx {
            last_hidden_idx.saturating_sub(1)
        } else {
            self.workspaces.len() - 1
        };
        for idx in (range_start..last_index_to_clean).rev() {
            if self.active_workspace_idx == idx {
                continue;
            }

            if self.workspaces[idx].hidden {
                continue;
            }

            if !self.workspaces[idx].has_windows_or_name() {
                self.workspaces.remove(idx);
                if self.active_workspace_idx > idx {
                    self.active_workspace_idx -= 1;
                }
            }
        }

        // Special case handling when empty_workspace_above_first is set and all workspaces
        // are empty. With a hidden workspace present ([empty, hidden-named]) there is
        // nothing to collapse.
        if self.options.layout.empty_workspace_above_first
            && self.workspaces.len() == 2
            && !self.workspaces.iter().any(|ws| ws.hidden)
        {
            assert!(!self.workspaces[0].has_windows_or_name());
            assert!(!self.workspaces[1].has_windows_or_name());
            self.workspaces.remove(1);
            self.active_workspace_idx = 0;
        }
    }

    pub fn unname_workspace(&mut self, id: WorkspaceId) -> bool {
        self.unhide_workspace_by_id(id, false);
        let Some(idx) = self.idx_of_ws(id) else {
            return false;
        };
        let ws = &mut self.workspaces[idx];
        // Unnaming removes the only way to unhide this workspace later, so it
        // must not be left pending a hide-on-switch-away (the unhide call above
        // only clears this when the workspace was actually hidden).
        ws.needs_hidden = false;
        ws.unname();

        if self.workspace_switch.is_none() {
            self.clean_up_workspaces();
        }

        true
    }

    pub fn unhide_workspace_by_id(&mut self, id: WorkspaceId, needs_hidden: bool) -> Option<usize> {
        let idx = self.workspaces.iter().position(|ws| ws.id() == id)?;

        // Nothing to do if the workspace isn't actually hidden. Avoid the
        // remove/reinsert work below, which resets workspace_switch and
        // reorders the workspace vec even though nothing needs to move.
        if !self.workspaces[idx].hidden {
            return None;
        }

        let mut ws = self.remove_workspace_by_idx(idx);
        ws.hidden = false;
        ws.needs_hidden = needs_hidden;

        // Unhidden workspaces go to the end of the visible region, right
        // before the trailing empty workspace.
        let visible_end = self
            .workspaces
            .iter()
            .position(|ws| ws.hidden)
            .unwrap_or(self.workspaces.len());
        self.insert_workspace(ws, visible_end.saturating_sub(1), false);
        self.workspaces.iter().position(|ws| ws.id() == id)
    }

    pub fn hide_workspace_by_name(&mut self, name: &str) {
        let Some(idx) = self.find_named_workspace_index(name) else {
            return;
        };
        self.hide_workspace_by_idx(idx);
    }

    // Currently only named workspaces can be hidden
    pub fn hide_workspace_by_id(&mut self, id: WorkspaceId) -> bool {
        let name = self
            .workspaces
            .iter()
            .find(|ws| ws.id() == id)
            .and_then(|ws| ws.name.clone());

        let Some(name) = name else {
            return false;
        };

        self.hide_workspace_by_name(&name);
        true
    }

    pub fn hide_workspace_by_idx(&mut self, mut idx: usize) {
        // Never hide the last visible workspace: the visible region must keep
        // its trailing empty workspace, which also guards the hidden block.
        let visible_end = self
            .workspaces
            .iter()
            .position(|ws| ws.hidden)
            .unwrap_or(self.workspaces.len());
        if idx + 1 >= visible_end {
            return;
        }
        if self.options.layout.empty_workspace_above_first && idx == 0 {
            // The new empty workspace on top shifts the target down by one.
            self.add_workspace_top();
            idx += 1;
        }

        self.workspaces[idx].hidden = true;
        self.workspaces[idx].needs_hidden = false;
        let ws = self.remove_workspace_by_idx(idx);
        self.workspaces.push(ws);
        self.ensure_empty_before_hidden();
    }

    pub fn remove_workspace_by_idx(&mut self, mut idx: usize) -> Workspace<W> {
        // When removing the last visible workspace, add a new empty one first to
        // keep the visible region non-empty. Removing a hidden workspace doesn't
        // need a replacement.
        let visible_end = self
            .workspaces
            .iter()
            .position(|ws| ws.hidden)
            .unwrap_or(self.workspaces.len());
        if !self.workspaces[idx].hidden && idx + 1 == visible_end {
            self.add_workspace_bottom();
        }
        if self.options.layout.empty_workspace_above_first && idx == 0 {
            self.add_workspace_top();
            idx += 1;
        }

        let mut ws = self.workspaces.remove(idx);

        // hidden workspaces are always named, when we remove one
        // we're always going to be readding it to the same monitor
        // so we preserve its output.
        if !ws.hidden {
            ws.set_output(None);
        }

        // For monitor current workspace removal, we focus previous rather than next (<= rather
        // than <). This is different from columns and tiles, but it lets move-workspace-to-monitor
        // back and forth to preserve position.
        if idx <= self.active_workspace_idx && self.active_workspace_idx > 0 {
            self.active_workspace_idx -= 1;
        }

        self.workspace_switch = None;
        self.clean_up_workspaces();

        ws
    }

    // Hidden workspaces always live at the end of the vec, even when newly
    // added. On unhide they go to the end of the visible region.
    pub fn insert_hidden_workspace(&mut self, mut ws: Workspace<W>) {
        ws.set_output(Some(self.output.clone()));
        ws.update_config(self.options.clone());

        self.workspaces.push(ws);
        self.workspace_switch = None;
        self.clean_up_workspaces();
        // The monitor may not have had a hidden block before this insert; make
        // sure the block ends up guarded by an empty workspace.
        self.ensure_empty_before_hidden();
    }

    pub fn insert_workspace(&mut self, mut ws: Workspace<W>, mut idx: usize, activate: bool) {
        // A hidden workspace never belongs in the visible region (this happens
        // when moving a hidden workspace to another output). Route it to the
        // hidden block; it stays named, so it remains reachable.
        if ws.hidden {
            self.insert_hidden_workspace(ws);
            return;
        }

        ws.set_output(Some(self.output.clone()));
        ws.update_config(self.options.clone());

        // Hidden workspaces must stay contiguous at the end of the vec: never
        // insert a visible workspace into or past that block. The visible
        // region ends at the first hidden workspace, or at the vec end if
        // there is none.
        let visible_end = self
            .workspaces
            .iter()
            .position(|ws| ws.hidden)
            .unwrap_or(self.workspaces.len());
        idx = idx.min(visible_end);

        // Don't insert past the last empty workspace: the trailing empty when
        // there is no hidden block, or the empty workspace guarding the hidden
        // block.
        if idx == visible_end && idx > 0 {
            idx -= 1;
        }
        if idx == 0 && self.options.layout.empty_workspace_above_first {
            // Insert a new empty workspace on top to prepare for insertion of new workspace.
            self.add_workspace_top();
            idx += 1;
        }

        self.workspaces.insert(idx, ws);

        if idx <= self.active_workspace_idx {
            self.active_workspace_idx += 1;
        }

        if activate {
            self.workspace_switch = None;
            self.activate_workspace(idx);
        }

        self.workspace_switch = None;
        self.clean_up_workspaces();
    }

    pub fn append_workspaces(&mut self, mut workspaces: Vec<Workspace<W>>) {
        if workspaces.is_empty() {
            return;
        }

        for ws in &mut workspaces {
            ws.set_output(Some(self.output.clone()));
            ws.update_config(self.options.clone());
        }

        // Incoming hidden workspaces go to the hidden block at the end.
        let (incoming_visible, incoming_hidden): (Vec<_>, Vec<_>) =
            workspaces.into_iter().partition(|ws| !ws.hidden);

        // The visible region ends with the empty trailing workspace (which also
        // guards the hidden block when one exists). Splice the incoming visible
        // workspaces right before it, and append incoming hidden ones at the end.
        let visible_end = self
            .workspaces
            .iter()
            .position(|ws| ws.hidden)
            .unwrap_or(self.workspaces.len());
        let empty_idx = visible_end - 1;
        let empty_id = self.workspaces[empty_idx].id();
        let empty_was_focused = self.active_workspace_idx == empty_idx;

        self.workspaces
            .splice(empty_idx..empty_idx, incoming_visible);
        self.workspaces.extend(incoming_hidden);

        // If empty_workspace_above_first is set and the first workspace is now no longer empty,
        // add a new empty workspace on top.
        if self.options.layout.empty_workspace_above_first
            && self.workspaces[0].has_windows_or_name()
        {
            self.add_workspace_top();
        }

        // If the empty workspace was focused on the primary monitor, keep it focused.
        if empty_was_focused {
            self.active_workspace_idx = self
                .workspaces
                .iter()
                .position(|ws| ws.id() == empty_id)
                .unwrap();
        }

        // FIXME: if we're adding workspaces to currently invisible positions
        // (outside the workspace switch), we don't need to cancel it.
        self.workspace_switch = None;
        self.clean_up_workspaces();
    }

    pub fn move_down_or_to_workspace_down(&mut self) {
        if !self.active_workspace().move_down(true) {
            self.move_to_workspace_down(ActivateWindow::Smart);
        }
    }

    pub fn move_up_or_to_workspace_up(&mut self) {
        if !self.active_workspace().move_up(true) {
            self.move_to_workspace_up(ActivateWindow::Smart);
        }
    }

    pub fn focus_window_or_workspace_down(&mut self) {
        if !self.active_workspace().focus_down() {
            self.switch_workspace_down(true);
        }
    }

    pub fn focus_window_or_workspace_up(&mut self) {
        if !self.active_workspace().focus_up() {
            self.switch_workspace_up(true);
        }
    }

    pub fn move_to_workspace_up(&mut self, activate: ActivateWindow) {
        let new_idx = self.active_workspace_idx.saturating_sub(1);
        self.move_to_workspace(None, new_idx, activate);
    }

    pub fn move_to_workspace_down(&mut self, activate: ActivateWindow) {
        // The workspace below is the next visible one; hidden workspaces sit
        // past the end of the visible region.
        let visible_end = self
            .workspaces
            .iter()
            .position(|ws| ws.hidden)
            .unwrap_or(self.workspaces.len());
        let new_idx = min(self.active_workspace_idx + 1, visible_end.saturating_sub(1));
        self.move_to_workspace(None, new_idx, activate);
    }

    pub fn move_to_workspace(
        &mut self,
        window: Option<&W::Id>,
        idx: usize,
        activate: ActivateWindow,
    ) {
        let source_workspace_idx = if let Some(window) = window {
            self.workspaces
                .iter()
                .position(|ws| ws.has_window(window))
                .unwrap()
        } else {
            self.active_workspace_idx
        };
        let source_id = self.workspaces[source_workspace_idx].id();

        let new_idx = min(idx, self.workspaces.len() - 1);
        if new_idx == source_workspace_idx {
            return;
        }
        let new_id = self.workspaces[new_idx].id();

        let activate = activate.map_smart(|| {
            window.is_none_or(|win| self.active_window().map(|win| win.id()) == Some(win))
        });

        let workspace = &mut self.workspaces[source_workspace_idx];
        let Some(window) = window.or_else(|| workspace.active_window().map(|win| win.id())) else {
            return;
        };
        let window = window.clone();

        let mut old_render_pos = workspace
            .tiles_with_render_positions()
            .find_map(|(tile, offset, _visible)| (tile.window().id() == &window).then_some(offset))
            .unwrap();

        let transaction = Transaction::new();
        let removed = workspace.remove_tile(&window, transaction);

        // If the view is following the tile, match the animation.
        let config = if activate {
            self.options.animations.workspace_switch.0
        } else {
            self.options.animations.window_movement.0
        };

        self.add_tile(
            removed.tile,
            MonitorAddWindowTarget::Workspace {
                id: new_id,
                column_idx: None,
            },
            if activate {
                ActivateWindow::Yes
            } else {
                ActivateWindow::No
            },
            true,
            removed.width,
            removed.is_full_width,
            removed.is_floating,
            Some(config),
            false,
        );

        if self.workspace_switch.is_none() {
            self.clean_up_workspaces();
        }

        let new_idx = self.idx_of_ws(new_id).unwrap();

        // Animate vertical movement between workspaces.
        //
        // Recompute the source idx in case some workspace was removed during clean-up. If the
        // source workspace itself was removed, don't bother animating this since the removal is
        // instant anyway.
        if let Some(source_workspace_idx) = self.idx_of_ws(source_id) {
            old_render_pos += self.overview_axis().cross_vec(
                self.workspace_switch_span_with_gap(1.)
                    * (source_workspace_idx as f64 - new_idx as f64),
            );
        }

        let ws = &mut self.workspaces[new_idx];
        let axis = if ws.is_floating(&window) {
            AxisMap::default()
        } else {
            ws.axis()
        };
        let (tile, new_render_pos) = ws
            .tiles_with_render_positions_mut(false)
            .find(|(tile, _)| tile.window().id() == &window)
            .unwrap();
        tile.animate_move_from_with_config(axis.point_in(old_render_pos - new_render_pos), config);
        tile.set_anim_y_between_workspaces();
    }

    pub fn move_column_to_workspace_up(&mut self, activate: bool) {
        let new_idx = self.active_workspace_idx.saturating_sub(1);
        self.move_column_to_workspace(new_idx, activate);
    }

    pub fn move_column_to_workspace_down(&mut self, activate: bool) {
        // The workspace below is the next visible one; hidden workspaces sit
        // past the end of the visible region.
        let visible_end = self
            .workspaces
            .iter()
            .position(|ws| ws.hidden)
            .unwrap_or(self.workspaces.len());
        let new_idx = min(self.active_workspace_idx + 1, visible_end.saturating_sub(1));
        self.move_column_to_workspace(new_idx, activate);
    }

    pub fn move_column_to_workspace(&mut self, idx: usize, activate: bool) {
        let source_workspace_idx = self.active_workspace_idx;

        let new_idx = min(idx, self.workspaces.len() - 1);
        if new_idx == source_workspace_idx {
            return;
        }

        let workspace = &mut self.workspaces[source_workspace_idx];
        if workspace.floating_is_active() {
            let activate = if activate {
                ActivateWindow::Smart
            } else {
                ActivateWindow::No
            };
            self.move_to_workspace(None, idx, activate);
            return;
        }

        let Some(id) = workspace.scrolling().active_column().map(Column::id) else {
            return;
        };
        let mut old_render_pos = workspace
            .scrolling()
            .columns_with_render_positions()
            .find_map(|(col, pos)| (col.id() == id).then_some(pos))
            .unwrap();

        old_render_pos = workspace.axis().point_out(old_render_pos);
        let column = workspace.remove_active_column().unwrap();

        // Animate movement along the workspace-switch axis.
        old_render_pos += self.overview_axis().cross_vec(
            self.workspace_switch_span_with_gap(1.)
                * (source_workspace_idx as f64 - new_idx as f64),
        );

        // If the view is following the column, match the animation.
        let config = if activate {
            self.options.animations.workspace_switch.0
        } else {
            self.options.animations.window_movement.0
        };

        let new_id = self.workspaces[new_idx].id();
        self.add_column(new_idx, column, activate, Some(config));

        let new_idx = self.idx_of_ws(new_id).unwrap();
        let axis = self.workspaces[new_idx].axis();
        let old_render_pos = axis.point_in(old_render_pos);
        let (column, new_render_pos) = self.workspaces[new_idx]
            .scrolling_mut()
            .columns_with_render_positions_mut()
            .find(|(col, _pos)| col.id() == id)
            .unwrap();
        column.animate_move_from_with_config(old_render_pos - new_render_pos, config);
        column.set_anim_y_between_workspaces();
    }

    /// Activates a workspace, skipping the workspace switch animation if `animate` is `false`.
    fn activate_workspace_maybe_animated(&mut self, idx: usize, animate: bool) {
        let config = (!animate).then(|| niri_config::Animation {
            off: true,
            ..self.options.animations.workspace_switch.0
        });
        self.activate_workspace_with_anim_config(idx, config);
    }

    pub fn switch_workspace_up(&mut self, animate: bool) {
        let new_idx = match &self.workspace_switch {
            // During a DnD scroll, select the prev apparent workspace.
            Some(WorkspaceSwitch::Gesture(gesture)) if gesture.dnd_last_event_time.is_some() => {
                let current = gesture.current_idx;
                let new = current.ceil() - 1.;
                // Hidden workspaces sit past the end of the visible region and must not
                // become active.
                let visible_end = self
                    .workspaces
                    .iter()
                    .position(|ws| ws.hidden)
                    .unwrap_or(self.workspaces.len());
                new.clamp(0., visible_end.saturating_sub(1) as f64) as usize
            }
            // If the workspace is hidden, we shouldn't switch to it.
            _ => {
                let mut new_idx = self.active_workspace_idx.saturating_sub(1);
                while new_idx > 0 && self.workspaces[new_idx].hidden {
                    new_idx = new_idx.saturating_sub(1);
                }
                // Don't move if there is only hidden above
                if self.workspaces[new_idx].hidden {
                    self.active_workspace_idx
                } else {
                    new_idx
                }
            }
        };

        self.activate_workspace_maybe_animated(new_idx, animate);
    }

    pub fn hide_needs_hidden(&mut self, idx: usize) -> bool {
        let needs_hidden = self.workspaces[idx].needs_hidden;
        if needs_hidden {
            self.hide_workspace_by_idx(idx);
            return true;
        }
        return false;
    }

    pub fn switch_workspace_down(&mut self, animate: bool) {
        let new_idx = match &self.workspace_switch {
            // During a DnD scroll, select the next apparent workspace.
            Some(WorkspaceSwitch::Gesture(gesture)) if gesture.dnd_last_event_time.is_some() => {
                let current = gesture.current_idx;
                let new = current.floor() + 1.;
                // Hidden workspaces sit past the end of the visible region and must not
                // become active.
                let visible_end = self
                    .workspaces
                    .iter()
                    .position(|ws| ws.hidden)
                    .unwrap_or(self.workspaces.len());
                new.clamp(0., visible_end.saturating_sub(1) as f64) as usize
            }
            // If the workspace is hidden, we shouldn't switch to it.
            // Instead we need to bump the workspace down
            _ => {
                let max = self.workspaces.len() - 1;
                let mut new_idx = min(self.active_workspace_idx + 1, max);
                while new_idx < max && self.workspaces[new_idx].hidden {
                    new_idx += 1;
                }
                if new_idx > max || self.workspaces[new_idx].hidden {
                    return;
                }

                new_idx
            }
        };

        self.activate_workspace_maybe_animated(new_idx, animate);
    }

    fn previous_workspace_idx(&self) -> Option<usize> {
        let id = self.previous_workspace_id?;
        self.idx_of_ws(id)
    }

    pub fn switch_workspace(&mut self, idx: usize, force_unhide: bool, animate: bool) {
        let mut actual_idx = min(idx, self.workspaces.len() - 1);

        if force_unhide {
            let id = &self.workspaces[actual_idx].id().clone();
            // If this workspace was forcefully unhidden by needing focus
            // also make sure it needs to be hidden later.
            if let Some(idx) = self.unhide_workspace_by_id(*id, force_unhide) {
                actual_idx = idx;
            }
        }
        if self.workspaces[actual_idx].hidden && !force_unhide {
            if let Some(visible_idx) = (0..actual_idx).rev().find(|&i| !self.workspaces[i].hidden) {
                actual_idx = visible_idx;
            } else {
                return;
            }
        }

        self.activate_workspace_maybe_animated(actual_idx, animate);
    }

    pub fn switch_workspace_auto_back_and_forth(&mut self, idx: usize, animate: bool) {
        let idx = min(idx, self.workspaces.len() - 1);

        if idx == self.active_workspace_idx {
            if let Some(prev_idx) = self.previous_workspace_idx() {
                self.switch_workspace(prev_idx, false, animate);
            }
        } else {
            self.switch_workspace(idx, false, animate);
        }
    }

    pub fn switch_workspace_previous(&mut self, animate: bool) {
        if let Some(idx) = self.previous_workspace_idx() {
            self.switch_workspace(idx, false, animate);
        }
    }

    pub fn active_window(&self) -> Option<&W> {
        if self.active_space == ActiveSpace::Sticky {
            if let Some(win) = self.sticky.active_window() {
                return Some(win);
            }
        }

        self.active_workspace_ref().active_window()
    }

    pub fn advance_animations(&mut self) {
        match &mut self.workspace_switch {
            Some(WorkspaceSwitch::Animation(anim)) => {
                if anim.is_done() {
                    self.workspace_switch = None;
                    self.clean_up_workspaces();
                }
            }
            Some(WorkspaceSwitch::Gesture(gesture)) => {
                // Make sure the last event time doesn't go too much out of date (for
                // monitors not under cursor), causing sudden jumps.
                //
                // This happens after any dnd_scroll_gesture_scroll() calls (in
                // Layout::advance_animations()), so it doesn't mess up the time delta there.
                if let Some(last_time) = &mut gesture.dnd_last_event_time {
                    let now = self.clock.now_unadjusted();
                    if *last_time != now {
                        *last_time = now;

                        // If last_time was already == now, then dnd_scroll_gesture_scroll() must've
                        // updated the gesture already. Therefore, when this code runs, the pointer
                        // must be outside the DnD scrolling zone.
                        gesture.dnd_nonzero_start_time = None;
                    }
                }

                if let Some(anim) = &mut gesture.animation {
                    if anim.is_done() {
                        gesture.animation = None;
                    }
                }
            }
            None => (),
        }

        // Check if zoom animation is done.
        if let Some(anim) = &self.overview_zoom_anim {
            if anim.is_done() {
                self.overview_zoom_anim = None;
            }
        }

        for ws in &mut self.workspaces {
            ws.advance_animations();
        }

        self.sticky.advance_animations();
    }

    pub(super) fn are_animations_ongoing(&self) -> bool {
        self.workspace_switch
            .as_ref()
            .is_some_and(|s| s.is_animation_ongoing())
            || self.overview_zoom_anim.is_some()
            || self.workspaces.iter().any(|ws| ws.are_animations_ongoing())
            || self.sticky.are_animations_ongoing()
    }

    pub fn are_transitions_ongoing(&self) -> bool {
        self.workspace_switch.is_some()
            || self
                .workspaces
                .iter()
                .any(|ws| ws.are_transitions_ongoing())
            || self.sticky.are_transitions_ongoing()
    }

    pub fn update_render_elements(&mut self, is_active: bool) {
        let mut insert_hint_ws_geo = None;
        let insert_hint_ws_id = self
            .insert_hint
            .as_ref()
            .and_then(|hint| hint.workspace.existing_id());

        let workspace_is_active = is_active && !self.sticky_is_active();
        for ws in &mut self.workspaces {
            ws.update_render_elements(workspace_is_active, RenderLayer::MovingBetweenWorkspaces);
        }

        let sticky_active = is_active && self.active_space == ActiveSpace::Sticky;
        let view_rect = Rectangle::from_size(self.view_size);
        self.sticky
            .update_render_elements(sticky_active, view_rect, RenderLayer::Normal);

        for (ws, geo) in self.workspaces_with_render_geo_mut(true) {
            ws.update_render_elements(workspace_is_active, RenderLayer::Normal);

            if Some(ws.id()) == insert_hint_ws_id {
                insert_hint_ws_geo = Some(geo);
            }
        }

        self.insert_hint_render_loc = None;
        if let Some(hint) = &self.insert_hint {
            match hint.workspace {
                InsertWorkspace::Existing(ws_id) => {
                    if let Some(idx) = self.idx_of_ws(ws_id) {
                        let ws = &self.workspaces[idx];
                        if let Some(mut area) = ws.insert_hint_area(hint.position) {
                            let scale = ws.scale().fractional_scale();
                            let view_size = ws.view_size();

                            // Make sure the hint is at least partially visible.
                            if matches!(hint.position, InsertPosition::NewColumn(_)) {
                                let zoom = self.overview_zoom();
                                let geo = insert_hint_ws_geo.unwrap();
                                let geo = geo.downscale(zoom);

                                area.loc.x = area.loc.x.max(-geo.loc.x - area.size.w / 2.);
                                area.loc.x =
                                    area.loc.x.min(geo.loc.x + geo.size.w - area.size.w / 2.);
                            }

                            // Round to physical pixels.
                            area = area.to_physical_precise_round(scale).to_logical(scale);

                            let view_rect = Rectangle::new(area.loc.upscale(-1.), view_size);
                            self.insert_hint_element.update_render_elements(
                                area.size,
                                view_rect,
                                hint.corner_radius,
                                scale,
                            );
                            self.insert_hint_render_loc = Some(InsertHintRenderLoc {
                                workspace: hint.workspace,
                                location: area.loc,
                            });
                        }
                    } else {
                        error!("insert hint workspace missing from monitor");
                    }
                }
                InsertWorkspace::NewAt(ws_idx) => {
                    let scale = self.scale.fractional_scale();
                    let zoom = self.overview_zoom();
                    let gap = self.workspace_gap(zoom);

                    let hint_gap = round_logical_in_physical(scale, gap * 0.1);
                    let hint_height = gap - hint_gap * 2.;

                    let next_ws_geo = self.workspaces_render_geo().nth(ws_idx).unwrap();
                    let next_ws_geo = self.map_rect_in(next_ws_geo);
                    let hint_width = round_logical_in_physical(scale, next_ws_geo.size.w * 0.75);
                    let hint_x =
                        round_logical_in_physical(scale, (next_ws_geo.size.w - hint_width) / 2.);

                    let hint_loc_diff = Point::from((-hint_x, hint_height + hint_gap));
                    let hint_loc = next_ws_geo.loc - hint_loc_diff;
                    let hint_size = Size::from((hint_width, hint_height));

                    // Sometimes the hint ends up 1 px wider than necessary and/or 1 px
                    // narrower than necessary. The values here seem correct. Might have to do with
                    // how zooming out currently doesn't round to output scale properly.

                    // Compute view rect as if we're above the next workspace (rather than below
                    // the previous one).
                    let view_rect = Rectangle::new(hint_loc_diff, next_ws_geo.size);

                    self.insert_hint_element.update_render_elements(
                        self.map_size_out(hint_size),
                        self.map_rect_out(view_rect),
                        CornerRadius::default(),
                        scale,
                    );
                    self.insert_hint_render_loc = Some(InsertHintRenderLoc {
                        workspace: hint.workspace,
                        location: self.map_point_out(hint_loc),
                    });
                }
            }
        }
    }

    pub fn update_config(&mut self, base_options: Rc<Options>) {
        let options =
            Rc::new(Options::clone(&base_options).with_merged_layout(self.layout_config.as_ref()));

        if self.options.layout.empty_workspace_above_first
            != options.layout.empty_workspace_above_first
            && self.workspaces.len() > 1
        {
            if options.layout.empty_workspace_above_first {
                self.add_workspace_top();
            } else if self.workspace_switch.is_none() && self.active_workspace_idx != 0 {
                self.workspaces.remove(0);
                self.active_workspace_idx = self.active_workspace_idx.saturating_sub(1);
            }
        }

        for ws in &mut self.workspaces {
            ws.update_config(options.clone());
        }

        self.sticky.update_config(
            self.view_size,
            self.working_area,
            self.scale.fractional_scale(),
            options.clone(),
        );

        self.insert_hint_element
            .update_config(options.layout.insert_hint);

        self.base_options = base_options;
        self.options = options;
    }

    pub fn update_layout_config(&mut self, layout_config: Option<niri_config::LayoutPart>) -> bool {
        if self.layout_config == layout_config {
            return false;
        }

        self.layout_config = layout_config;
        self.update_config(self.base_options.clone());

        true
    }

    pub fn update_shaders(&mut self) {
        for ws in &mut self.workspaces {
            ws.update_shaders();
        }

        self.sticky.update_shaders();

        self.insert_hint_element.update_shaders();
    }

    pub fn update_output_size(&mut self) {
        self.scale = self.output.current_scale();
        self.view_size = output_size(&self.output);
        self.working_area = compute_working_area(&self.output);

        self.sticky.update_config(
            self.view_size,
            self.working_area,
            self.scale.fractional_scale(),
            self.options.clone(),
        );

        for ws in &mut self.workspaces {
            ws.update_output_size();
        }
    }

    pub fn move_workspace_down(&mut self) {
        // Stay within the visible region: hidden workspaces sit past its end.
        let visible_end = self
            .workspaces
            .iter()
            .position(|ws| ws.hidden)
            .unwrap_or(self.workspaces.len());
        let mut new_idx = min(self.active_workspace_idx + 1, visible_end - 1);
        if new_idx == self.active_workspace_idx {
            return;
        }

        self.workspaces.swap(self.active_workspace_idx, new_idx);

        if new_idx == visible_end - 1 {
            // Insert a new empty workspace.
            self.add_workspace_bottom();
        }

        if self.options.layout.empty_workspace_above_first && self.active_workspace_idx == 0 {
            self.add_workspace_top();
            new_idx += 1;
        }

        let previous_workspace_id = self.previous_workspace_id;
        self.activate_workspace(new_idx);
        self.workspace_switch = None;
        self.previous_workspace_id = previous_workspace_id;

        self.clean_up_workspaces();
    }

    pub fn move_workspace_up(&mut self) {
        let mut new_idx = self.active_workspace_idx.saturating_sub(1);
        if new_idx == self.active_workspace_idx {
            return;
        }

        self.workspaces.swap(self.active_workspace_idx, new_idx);

        let visible_end = self
            .workspaces
            .iter()
            .position(|ws| ws.hidden)
            .unwrap_or(self.workspaces.len());
        if self.active_workspace_idx == visible_end - 1 {
            // Insert a new empty workspace.
            self.add_workspace_bottom();
        }

        if self.options.layout.empty_workspace_above_first && new_idx == 0 {
            self.add_workspace_top();
            new_idx += 1;
        }

        let previous_workspace_id = self.previous_workspace_id;
        self.activate_workspace(new_idx);
        self.workspace_switch = None;
        self.previous_workspace_id = previous_workspace_id;

        self.clean_up_workspaces();
    }

    pub fn move_workspace_to_idx(&mut self, old_idx: usize, new_idx: usize) {
        if self.workspaces.len() <= old_idx {
            return;
        }
        // Hidden workspaces have no meaningful position; reordering must stay
        // within the visible region.
        if self.workspaces[old_idx].hidden {
            return;
        }
        let visible_end = self
            .workspaces
            .iter()
            .position(|ws| ws.hidden)
            .unwrap_or(self.workspaces.len());

        let mut new_idx = new_idx.clamp(0, visible_end - 1);
        if old_idx == new_idx {
            return;
        }

        let ws = self.workspaces.remove(old_idx);
        self.workspaces.insert(new_idx, ws);

        if new_idx > old_idx {
            if new_idx == visible_end - 1 {
                // Insert a new empty workspace.
                self.add_workspace_bottom();
            }

            if self.options.layout.empty_workspace_above_first && old_idx == 0 {
                self.add_workspace_top();
                new_idx += 1;
            }
        } else {
            if old_idx == visible_end - 1 {
                // Insert a new empty workspace.
                self.add_workspace_bottom();
            }

            if self.options.layout.empty_workspace_above_first && new_idx == 0 {
                self.add_workspace_top();
                new_idx += 1;
            }
        }

        // Only refocus the workspace if it was already focused
        if self.active_workspace_idx == old_idx {
            self.active_workspace_idx = new_idx;
        // If the workspace order was switched so that the current workspace moved down the
        // workspace stack, focus correctly
        } else if new_idx <= self.active_workspace_idx && old_idx > self.active_workspace_idx {
            self.active_workspace_idx += 1;
        } else if new_idx >= self.active_workspace_idx && old_idx < self.active_workspace_idx {
            self.active_workspace_idx = self.active_workspace_idx.saturating_sub(1);
        }

        self.workspace_switch = None;

        self.clean_up_workspaces();
    }

    /// Returns the geometry of the active window relative to and clamped to the output.
    ///
    /// During animations, assumes the final view position.
    pub fn active_window_visual_rectangle(&self) -> Option<Rectangle<f64, Logical>> {
        if self.overview_open {
            return None;
        }

        self.active_workspace_ref().active_window_visual_rectangle()
    }

    /// Returns the geometry of the window matching id relative to and clamped to the view.
    ///
    /// During animations, assumes the final view position.
    pub fn window_visual_rectangle(&self, id: &W::Id) -> Option<Rectangle<f64, Logical>> {
        if self.overview_open {
            return None;
        }

        self.workspaces
            .iter()
            .find_map(|ws| ws.window_visual_rectangle(id))
    }

    fn workspace_size(&self, zoom: f64) -> Size<f64, Logical> {
        let axis = self.overview_axis();
        let main = axis.size_main(self.view_size) * zoom;
        let cross = axis.size_cross(self.view_size) * zoom;
        let scale = self.scale.fractional_scale();
        axis.size_from_main_cross(main, cross)
            .to_physical_precise_ceil(scale)
            .to_logical(scale)
    }

    fn workspace_gap(&self, zoom: f64) -> f64 {
        let axis = self.overview_axis();
        let scale = self.scale.fractional_scale();
        let gap = axis.size_cross(self.view_size) * 0.1 * zoom;
        round_logical_in_physical_max1(scale, gap)
    }

    fn workspace_switch_span_with_gap(&self, zoom: f64) -> f64 {
        let axis = self.overview_axis();
        axis.size_cross(self.workspace_size(zoom)) + self.workspace_gap(zoom)
    }

    /// Get the current animated overview zoom value for rendering.
    fn overview_zoom_value(&self) -> f64 {
        self.overview_zoom_anim
            .as_ref()
            .map_or(self.overview_zoom_target, |anim| anim.value())
    }

    pub fn overview_zoom(&self) -> f64 {
        let progress = self.overview_progress.as_ref().map(|p| p.value());
        compute_overview_zoom(self.overview_zoom_value(), progress)
    }

    /// Get the current target overview zoom level (before animation interpolation).
    pub fn overview_zoom_target(&self) -> f64 {
        self.overview_zoom_target
    }

    /// Set zoom target without animation (for use before opening overview,
    /// where the open animation handles the visual transition).
    pub fn set_zoom_target_no_anim(&mut self, target: f64) {
        self.overview_zoom_target = target;
        self.overview_zoom_anim = None;
    }

    /// Set the preset cycling index.
    pub fn set_zoom_preset_idx(&mut self, idx: usize) {
        self.overview_zoom_preset_idx = idx;
    }

    /// Reset zoom to config default - call when overview closes.
    /// This is instant (no animation) since the overview is closing.
    pub fn reset_overview_zoom(&mut self, default_zoom: f64) {
        self.overview_zoom_target = default_zoom;
        self.overview_zoom_anim = None;
        self.overview_zoom_preset_idx = 0;
    }

    /// Cycle to next/previous zoom preset with animation.
    pub fn cycle_overview_zoom(
        &mut self,
        presets: &[f64],
        reverse: bool,
        config: niri_config::Animation,
    ) {
        if presets.is_empty() {
            return;
        }
        let len = presets.len();
        if reverse {
            self.overview_zoom_preset_idx = (self.overview_zoom_preset_idx + len - 1) % len;
        } else {
            self.overview_zoom_preset_idx = (self.overview_zoom_preset_idx + 1) % len;
        }
        let new_target = presets[self.overview_zoom_preset_idx];
        self.animate_zoom_to(new_target, config);
    }

    /// Zoom in to the next higher zoom preset (less zoomed out).
    pub fn overview_zoom_in(&mut self, presets: &[f64], config: niri_config::Animation) {
        if presets.is_empty() {
            return;
        }

        let current = self.overview_zoom_target;
        // Find the smallest preset greater than current (zoom in = higher value)
        let next = presets
            .iter()
            .copied()
            .filter(|&p| p > current + 0.0001)
            .min_by(|a, b| a.partial_cmp(b).unwrap());

        if let Some(new_target) = next {
            // Update preset index to match
            if let Some(idx) = presets
                .iter()
                .position(|&p| (p - new_target).abs() < 0.0001)
            {
                self.overview_zoom_preset_idx = idx;
            }
            self.animate_zoom_to(new_target, config);
        }
    }

    /// Zoom out to the next lower zoom preset (more zoomed out).
    pub fn overview_zoom_out(&mut self, presets: &[f64], config: niri_config::Animation) {
        if presets.is_empty() {
            return;
        }

        let current = self.overview_zoom_target;
        // Find the largest preset smaller than current (zoom out = lower value)
        let next = presets
            .iter()
            .copied()
            .filter(|&p| p < current - 0.0001)
            .max_by(|a, b| a.partial_cmp(b).unwrap());

        if let Some(new_target) = next {
            // Update preset index to match
            if let Some(idx) = presets
                .iter()
                .position(|&p| (p - new_target).abs() < 0.0001)
            {
                self.overview_zoom_preset_idx = idx;
            }
            self.animate_zoom_to(new_target, config);
        }
    }

    /// Start or retarget a zoom animation.
    fn animate_zoom_to(&mut self, new_target: f64, config: niri_config::Animation) {
        let current = self.overview_zoom_value();
        self.overview_zoom_target = new_target;

        if config.off || (current - new_target).abs() < 0.0001 {
            // No animation needed.
            self.overview_zoom_anim = None;
        } else {
            self.overview_zoom_anim = Some(Animation::new(
                self.clock.clone(),
                current,
                new_target,
                0.,
                config,
            ));
        }
    }

    pub(super) fn set_overview_progress(&mut self, progress: Option<&super::OverviewProgress>) {
        // Isolated outputs never enter the overview. The visual zoom is driven by
        // `overview_progress` (not `overview_open`), so refusing progress here is what actually
        // keeps them out. This is enforced centrally on purpose: there are several call sites and
        // gating each one is easy to get wrong.
        let progress = if self.isolated { None } else { progress };

        let prev_render_idx = self.workspace_render_idx();
        self.overview_progress = progress.map(OverviewProgress::from);
        let new_render_idx = self.workspace_render_idx();

        // If the view jumped (can happen when going from corrected to uncorrected render_idx, for
        // example when toggling the overview in the middle of an overview animation), then restart
        // the workspace switch to avoid jumps.
        if prev_render_idx != new_render_idx {
            if let Some(WorkspaceSwitch::Animation(anim)) = &mut self.workspace_switch {
                // FIXME: maintain velocity.
                *anim = anim.restarted(prev_render_idx, anim.to(), 0.);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn overview_progress_value(&self) -> Option<f64> {
        self.overview_progress.as_ref().map(|p| p.value())
    }

    pub fn workspace_render_idx(&self) -> f64 {
        // If workspace switch and overview progress are matching animations, then compute a
        // correction term to make the movement appear monotonic.
        if let (
            Some(WorkspaceSwitch::Animation(switch_anim)),
            Some(OverviewProgress::Animation(progress_anim)),
        ) = (&self.workspace_switch, &self.overview_progress)
        {
            if switch_anim.start_time() == progress_anim.start_time()
                && (switch_anim.duration().as_secs_f64() - progress_anim.duration().as_secs_f64())
                    .abs()
                    <= 0.001
            {
                // Interpolate the destination workspace's apparent position while zoom changes.
                // Subtract its index times the current span to recover the first workspace's
                // position; this keeps simultaneous zoom and switching monotonic.
                let from = progress_anim.from();
                let from_zoom = compute_overview_zoom(self.overview_zoom_value(), Some(from));
                let from_ws_switch_span = self.workspace_switch_span_with_gap(from_zoom);

                let zoom = self.overview_zoom();
                let ws_switch_span = self.workspace_switch_span_with_gap(zoom);

                let first_ws_cross = -switch_anim.value() * from_ws_switch_span
                    + switch_anim.to() * (from_ws_switch_span - ws_switch_span);

                return -first_ws_cross / ws_switch_span;
            }
        };

        if let Some(switch) = &self.workspace_switch {
            switch.current_idx()
        } else {
            self.active_workspace_idx as f64
        }
    }

    pub fn workspaces_render_geo(&self) -> impl Iterator<Item = Rectangle<f64, Logical>> {
        self.workspaces_render_geo_at_zoom(self.overview_zoom())
    }

    pub fn workspaces_with_render_geo_cull(
        &self,
        cull: bool,
    ) -> impl Iterator<Item = (&Workspace<W>, Rectangle<f64, Logical>)> {
        let output_geo = Rectangle::from_size(self.view_size);

        let geo = self.workspaces_render_geo();
        zip(self.workspaces.iter(), geo)
            // Cull out workspaces outside the output.
            .filter(move |(ws, geo)| {
                !ws.hidden && (!cull || geo.intersection(output_geo).is_some())
            })
    }

    pub fn workspaces_with_render_geo(
        &self,
    ) -> impl Iterator<Item = (&Workspace<W>, Rectangle<f64, Logical>)> {
        self.workspaces_with_render_geo_cull(true)
    }

    /// Shared placement for the live overview.
    fn workspaces_render_geo_at_zoom(
        &self,
        zoom: f64,
    ) -> impl Iterator<Item = Rectangle<f64, Logical>> {
        let scale = self.scale.fractional_scale();

        let axis = self.overview_axis();
        let ws_size = self.workspace_size(zoom);
        let gap = self.workspace_gap(zoom);
        let ws_switch_span = axis.size_cross(ws_size) + gap;

        let static_main = (axis.size_main(self.view_size) - axis.size_main(ws_size)) / 2.;
        let static_main = round_logical_in_physical(scale, static_main);
        let static_cross = (axis.size_cross(self.view_size) - axis.size_cross(ws_size)) / 2.;
        let static_cross = round_logical_in_physical(scale, static_cross);

        let first_ws_cross = static_cross - self.workspace_render_idx() * ws_switch_span;
        let first_ws_cross = round_logical_in_physical(scale, first_ws_cross);

        // Return position for one-past-last workspace too.
        (0..=self.workspaces.len()).map(move |idx| {
            let cross = first_ws_cross + idx as f64 * ws_switch_span;
            let loc = axis.point_from_main_cross(static_main, cross);

            // Even though all components that go into loc are rounded to physical pixels, the
            // floating point addition may lose precision. This can result for example in the
            // current workspace having subpixel coordinates and thus missing pointer hits at the
            // monitor edge. So, post-round the location too.
            let loc = loc.to_physical_precise_round(scale).to_logical(scale);

            Rectangle::new(loc, ws_size)
        })
    }
    pub fn workspaces_with_render_geo_idx(
        &self,
    ) -> impl Iterator<Item = ((usize, &Workspace<W>), Rectangle<f64, Logical>)> {
        let output_geo = Rectangle::from_size(self.view_size);

        let geo = self.workspaces_render_geo();
        zip(self.workspaces.iter().enumerate(), geo)
            // Cull out workspaces outside the output.
            .filter(move |(ws, geo)| !ws.1.hidden && geo.intersection(output_geo).is_some())
    }

    pub fn workspaces_with_render_geo_mut(
        &mut self,
        cull: bool,
    ) -> impl Iterator<Item = (&mut Workspace<W>, Rectangle<f64, Logical>)> {
        let output_geo = Rectangle::from_size(self.view_size);

        let geo = self.workspaces_render_geo();
        zip(self.workspaces.iter_mut(), geo)
            // Cull out workspaces outside the output.
            .filter(move |(ws, geo)| {
                !ws.hidden && (!cull || geo.intersection(output_geo).is_some())
            })
    }

    pub fn workspace_under(
        &self,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<(&Workspace<W>, Rectangle<f64, Logical>)> {
        let axis = self.overview_axis();
        let pos_cross = axis.point_cross(pos_within_output);
        let output_main_span = axis.size_main(self.view_size);

        self.workspaces_with_render_geo().find_map(|(ws, geo)| {
            let geo_cross = axis.point_cross(geo.loc);
            let geo_cross_end = geo_cross + axis.size_cross(geo.size);
            if !(geo_cross <= pos_cross && pos_cross < geo_cross_end) {
                return None;
            }

            let bounds = Rectangle::new(
                axis.point_from_main_cross(0., geo_cross),
                axis.size_from_main_cross(output_main_span, axis.size_cross(geo.size)),
            );
            bounds.contains(pos_within_output).then_some((ws, geo))
        })
    }

    pub fn workspace_under_narrow(
        &self,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<&Workspace<W>> {
        self.workspaces_with_render_geo()
            .find_map(|(ws, geo)| geo.contains(pos_within_output).then_some(ws))
    }

    pub fn window_under(&self, pos_within_output: Point<f64, Logical>) -> Option<(&W, HitType)> {
        let (ws, geo) = self.workspace_under(pos_within_output)?;

        let in_overview = self.overview_progress.is_some();
        let zoom = self.overview_zoom();
        let pos_within_workspace = if in_overview {
            (pos_within_output - geo.loc).downscale(zoom)
        } else {
            pos_within_output - geo.loc
        };

        if let Some((win, hit)) = self.sticky.window_under(pos_within_workspace) {
            let hit = if in_overview {
                hit.to_activate()
            } else {
                hit.offset_win_pos(geo.loc)
            };
            return Some((win, hit));
        }

        if in_overview {
            let (win, hit) = ws.window_under(pos_within_workspace)?;
            // During the overview animation, we cannot do input hits because we cannot really
            // represent scaled windows properly.
            Some((win, hit.to_activate()))
        } else {
            let (win, hit) = ws.window_under(pos_within_output - geo.loc)?;
            Some((win, hit.offset_win_pos(geo.loc)))
        }
    }

    pub fn resize_edges_under(&self, pos_within_output: Point<f64, Logical>) -> Option<ResizeEdge> {
        if self.overview_progress.is_some() {
            return None;
        }

        let (ws, geo) = self.workspace_under(pos_within_output)?;
        let pos_within_workspace = pos_within_output - geo.loc;
        if let Some(edges) = self.sticky.resize_edges_under(pos_within_workspace) {
            return Some(edges);
        }
        ws.resize_edges_under(pos_within_workspace)
    }

    pub(super) fn insert_position(
        &self,
        pos_within_output: Point<f64, Logical>,
    ) -> (InsertWorkspace, Rectangle<f64, Logical>) {
        let axis = self.overview_axis();
        let pos_cross = axis.point_cross(pos_within_output);

        let mut iter = self.workspaces_with_render_geo_idx();

        let dummy = Rectangle::default();

        // Monitors always have at least one workspace.
        let ((idx, ws), geo) = iter.next().unwrap();
        let geo_cross = axis.point_cross(geo.loc);
        let geo_cross_end = geo_cross + axis.size_cross(geo.size);

        // Check before first workspace along the overview-switch axis.
        if pos_cross < geo_cross {
            return (InsertWorkspace::NewAt(idx), dummy);
        }

        let contains = move |start: f64, end: f64| start <= pos_cross && pos_cross < end;

        // Check first.
        if contains(geo_cross, geo_cross_end) {
            return (InsertWorkspace::Existing(ws.id()), geo);
        }

        let mut last_cross_end = geo_cross_end;
        let mut last_idx = idx;
        for ((idx, ws), geo) in iter {
            let geo_cross = axis.point_cross(geo.loc);
            let geo_cross_end = geo_cross + axis.size_cross(geo.size);

            // Check gap before the current workspace.
            if contains(last_cross_end, geo_cross) {
                return (InsertWorkspace::NewAt(idx), dummy);
            }

            // Check workspace itself.
            if contains(geo_cross, geo_cross_end) {
                return (InsertWorkspace::Existing(ws.id()), geo);
            }

            last_cross_end = geo_cross_end;
            last_idx = idx;
        }

        // Anything after the last workspace along the overview-switch axis.
        (InsertWorkspace::NewAt(last_idx + 1), dummy)
    }

    pub fn fullscreen_window_above_top_layer(&self) -> Option<&W> {
        // Render above the top layer only if the view is stationary.
        if self.workspace_switch.is_some() || self.overview_progress.is_some() {
            return None;
        }

        let ws = &self.workspaces[self.active_workspace_idx];
        ws.fullscreen_window_above_top_layer()
    }

    pub fn render_above_top_layer(&self) -> bool {
        self.fullscreen_window_above_top_layer().is_some()
    }

    pub fn render_insert_hint_between_workspaces<R: NiriRenderer>(
        &self,
        renderer: &mut R,
        push: &mut dyn FnMut(MonitorRenderElement<R>),
    ) {
        if self.options.layout.insert_hint.off {
            return;
        }
        let Some(render_loc) = self.insert_hint_render_loc else {
            return;
        };
        let InsertWorkspace::NewAt(_) = render_loc.workspace else {
            return;
        };

        self.insert_hint_element
            .render(renderer, render_loc.location, &mut |elem| {
                let elem = MonitorInnerRenderElement::UncroppedInsertHint(elem);
                let elem = RescaleRenderElement::from_element(elem, Point::default(), 1.);
                let elem =
                    RelocateRenderElement::from_element(elem, Point::default(), Relocate::Relative);
                push(elem);
            });
    }

    pub fn render_workspaces<R: NiriRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        focus_ring: bool,
        push: &mut dyn FnMut(MonitorRenderElement<R>),
    ) where
        UniversalTextureRenderElement: RenderElement<R>,
        LayoutElementRenderElement<R>: RenderElement<R>,
        R::Error: Send + Sync + 'static,
        TileRenderElement<R>: RenderElement<R>,
    {
        let _span = tracy_client::span!("Monitor::render_workspaces");

        let scale = self.scale.fractional_scale();
        // Ceil the monitor size in physical pixels.
        let width = (self.view_size.w * scale).ceil() as i32;
        let height = (self.view_size.h * scale).ceil() as i32;

        let zoom = self.overview_zoom();

        let insert_hint_render_loc = self
            .insert_hint_render_loc
            .filter(|_| !self.options.layout.insert_hint.off);

        let scale_relocate = move |geo: Rectangle<f64, Logical>, elem| {
            let elem = RescaleRenderElement::from_element(elem, Point::from((0, 0)), zoom);
            RelocateRenderElement::from_element(
                elem,
                // The offset we get from workspaces_with_render_geo() is already
                // rounded to physical pixels, but it's in the logical coordinate
                // space, so we need to convert it to physical.
                geo.loc.to_physical_precise_round(scale),
                Relocate::Relative,
            )
        };

        // Sticky windows belong to the monitor rather than to any particular workspace, so
        // render them exactly once, fixed at the monitor origin, before any workspace content.
        // Monitor elements are pushed in top-to-bottom order, so pushing sticky first keeps it
        // above fullscreen/tiling windows and above workspace-switch transitions.
        if !self.sticky.is_empty() {
            let sticky_crop_bounds =
                if self.workspace_switch.is_some() || self.overview_progress.is_some() {
                    Rectangle::new(
                        Point::from((-i32::MAX / 2, 0)),
                        Size::from((i32::MAX, height)),
                    )
                } else {
                    Rectangle::new(
                        Point::from((-i32::MAX / 2, -i32::MAX / 2)),
                        Size::from((i32::MAX, i32::MAX)),
                    )
                };
            let sticky_geo = Rectangle::new(Point::from((0., 0.)), self.view_size);
            let sticky_focus_ring = focus_ring && self.active_space == ActiveSpace::Sticky;
            let xray_pos = XrayPos::new(sticky_geo.loc, zoom);

            self.sticky.render(
                ctx.r(),
                xray_pos,
                sticky_geo,
                sticky_focus_ring,
                RenderLayer::Normal,
                true,
                &mut |elem| {
                    let elem = CropRenderElement::from_element(elem, scale, sticky_crop_bounds);
                    if let Some(elem) = elem {
                        let elem = MonitorInnerRenderElement::from(elem);
                        push(scale_relocate(sticky_geo, elem));
                    }
                },
            );
        }

        let focus_ring = focus_ring && !self.sticky_is_active();

        // Draw in passes for correct Z ordering during window movement between workspaces:
        // - floating windows moving between workspaces
        // - normal floating windows
        // - scrolling windows moving between workspaces
        // - normal scrolling windows
        for pass in 0..4 {
            // Don't cull when drawing windows moving between workspaces so that windows moving to
            // workspaces off-screen will still render.
            let cull = matches!(pass, 1 | 3);

            // Crop the elements to prevent them overflowing, currently visible during a workspace
            // switch.
            //
            // HACK: crop to infinite bounds along the workspace-main axis where we
            // know there's no workspace joining or monitor bounds, otherwise
            // it will cut pixel shaders and mess up the coordinate space.
            // There's also a damage tracking bug which causes glitched
            // rendering for maximized GTK windows.
            //
            // FIXME: use proper bounds after fixing the Crop element.
            //
            // Also, check cull here to avoid cropping windows moving between workspaces.
            //
            // FIXME: for cull=true, it might be better visually to crop to a workspace-high region
            // anchored to the window/column as it moves between workspaces, to prevent overflowing
            // windows from appearing and disappearing.
            let crop_bounds =
                if cull && (self.workspace_switch.is_some() || self.overview_progress.is_some()) {
                    // Crop the workspace-switch axis; allow overflow along the scrolling axis.
                    match self.overview_axis().main_axis() {
                        MainAxis::Horizontal => Rectangle::new(
                            Point::from((-i32::MAX / 2, 0)),
                            Size::from((i32::MAX, height)),
                        ),
                        MainAxis::Vertical => Rectangle::new(
                            Point::from((0, -i32::MAX / 2)),
                            Size::from((width, i32::MAX)),
                        ),
                    }
                } else {
                    Rectangle::new(
                        Point::from((-i32::MAX / 2, -i32::MAX / 2)),
                        Size::from((i32::MAX, i32::MAX)),
                    )
                };

            for (ws, geo) in self.workspaces_with_render_geo_cull(cull) {
                // Macro instead of closure because ws and insert hint have different elem types.
                macro_rules! push {
                    () => {{
                        &mut |elem| {
                            let elem = CropRenderElement::from_element(elem, scale, crop_bounds);
                            if let Some(elem) = elem {
                                let elem = MonitorInnerRenderElement::from(elem);
                                push(scale_relocate(geo, elem));
                            }
                        }
                    }};
                }

                let xray_pos = XrayPos::new(geo.loc, zoom);

                match pass {
                    0 => {
                        ws.render_floating(
                            ctx.r(),
                            xray_pos,
                            focus_ring,
                            RenderLayer::MovingBetweenWorkspaces,
                            push!(),
                        );
                    }
                    1 => {
                        ws.render_floating(
                            ctx.r(),
                            xray_pos,
                            focus_ring,
                            RenderLayer::Normal,
                            push!(),
                        );

                        if let Some(loc) = insert_hint_render_loc {
                            if loc.workspace == InsertWorkspace::Existing(ws.id()) {
                                self.insert_hint_element.render(
                                    ctx.renderer,
                                    loc.location,
                                    push!(),
                                );
                            }
                        }
                    }
                    2 => {
                        ws.render_scrolling(
                            ctx.r(),
                            xray_pos,
                            focus_ring,
                            RenderLayer::MovingBetweenWorkspaces,
                            push!(),
                        );
                    }
                    _ => {
                        ws.render_scrolling(
                            ctx.r(),
                            xray_pos,
                            focus_ring,
                            RenderLayer::Normal,
                            push!(),
                        );
                    }
                }
            }
        }
    }

    pub fn render_workspace_shadows<R: NiriRenderer>(
        &self,
        renderer: &mut R,
        push: &mut dyn FnMut(MonitorRenderElement<R>),
    ) {
        let Some(progress) = self.overview_progress.as_ref().map(|p| p.clamped_value()) else {
            return;
        };
        let alpha = progress.clamp(0., 1.) as f32;

        let _span = tracy_client::span!("Monitor::render_workspace_shadows");

        let scale = self.scale.fractional_scale();
        let zoom = self.overview_zoom();

        for (ws, geo) in self.workspaces_with_render_geo() {
            ws.render_shadow(renderer, &mut |elem| {
                let elem = elem.with_alpha(alpha);
                let elem = MonitorInnerRenderElement::Shadow(elem);
                let elem = RescaleRenderElement::from_element(elem, Point::from((0, 0)), zoom);
                let elem = RelocateRenderElement::from_element(
                    elem,
                    geo.loc.to_physical_precise_round(scale),
                    Relocate::Relative,
                );
                push(elem);
            });
        }
    }

    pub fn workspace_switch_gesture_begin(&mut self, is_touchpad: bool) {
        let center_idx = self.active_workspace_idx;
        let current_idx = self.workspace_render_idx();

        let gesture = WorkspaceSwitchGesture {
            center_idx,
            start_idx: current_idx,
            current_idx,
            animation: None,
            tracker: SwipeTracker::new(),
            is_touchpad,
            is_clamped: !self.overview_open,
            dnd_last_event_time: None,
            dnd_nonzero_start_time: None,
        };
        self.workspace_switch = Some(WorkspaceSwitch::Gesture(gesture));
    }

    pub fn dnd_scroll_gesture_begin(&mut self) {
        if let Some(WorkspaceSwitch::Gesture(WorkspaceSwitchGesture {
            dnd_last_event_time: Some(_),
            ..
        })) = &self.workspace_switch
        {
            // Already active.
            return;
        }

        if !self.overview_open {
            // This gesture is only for the overview.
            return;
        }

        let center_idx = self.active_workspace_idx;
        let current_idx = self.workspace_render_idx();

        let gesture = WorkspaceSwitchGesture {
            center_idx,
            start_idx: current_idx,
            current_idx,
            animation: None,
            tracker: SwipeTracker::new(),
            is_touchpad: false,
            is_clamped: false,
            dnd_last_event_time: Some(self.clock.now_unadjusted()),
            dnd_nonzero_start_time: None,
        };
        self.workspace_switch = Some(WorkspaceSwitch::Gesture(gesture));
    }

    pub fn workspace_switch_gesture_update(
        &mut self,
        delta_y: f64,
        timestamp: Duration,
        is_touchpad: bool,
    ) -> Option<bool> {
        let Some(WorkspaceSwitch::Gesture(gesture)) = &self.workspace_switch else {
            return None;
        };

        if gesture.is_touchpad != is_touchpad || gesture.dnd_last_event_time.is_some() {
            return None;
        }

        let zoom = self.overview_zoom();
        let total_cross_span = if gesture.is_touchpad {
            WORKSPACE_GESTURE_MOVEMENT
        } else {
            self.workspace_switch_span_with_gap(1.)
        };

        let Some(WorkspaceSwitch::Gesture(gesture)) = &mut self.workspace_switch else {
            return None;
        };

        // Reduce the effect of zoom on the touchpad somewhat.
        let delta_scale = if gesture.is_touchpad {
            (zoom - 1.) / 2.5 + 1.
        } else {
            zoom
        };

        let delta_cross = delta_y / delta_scale;
        let mut rubber_band = WORKSPACE_GESTURE_RUBBER_BAND;
        rubber_band.limit /= zoom;

        gesture.tracker.push(delta_cross, timestamp);

        let pos = gesture.tracker.pos() / total_cross_span;

        let (min, max) = gesture.min_max(self.workspaces.len());
        let new_idx = gesture.start_idx + pos;
        let new_idx = rubber_band.clamp(min, max, new_idx);

        if gesture.current_idx == new_idx {
            return Some(false);
        }

        gesture.current_idx = new_idx;
        Some(true)
    }

    pub fn dnd_scroll_gesture_scroll(&mut self, pos: Point<f64, Logical>, speed: f64) -> bool {
        let zoom = self.overview_zoom();
        let axis = self.overview_axis();

        let Some(WorkspaceSwitch::Gesture(gesture)) = &mut self.workspace_switch else {
            return false;
        };

        let Some(last_time) = gesture.dnd_last_event_time else {
            // Not a DnD scroll.
            return false;
        };

        let config = &self.options.gestures.dnd_edge_workspace_switch;
        let trigger_span = config.trigger_height;

        // Restrict the scrolling to the visible workspace strip to avoid unwanted trigger after
        // using the hot corner or during orthogonal scroll.
        let strip_main_span = axis.size_main(self.view_size) * zoom;
        let main = axis.point_main(pos) - (axis.size_main(self.view_size) - strip_main_span) / 2.;

        // Consider the working area so layer-shell docks and such don't prevent scrolling.
        let cross = axis.point_cross(pos) - axis.point_cross(self.working_area.loc);
        let cross_span = axis.size_cross(self.working_area.size);

        let cross = cross.clamp(0., cross_span);
        let trigger_span = trigger_span.clamp(0., cross_span / 2.);

        let delta = if main < 0. || strip_main_span <= main {
            // Outside the bounds along the workspace strip.
            0.
        } else if cross < trigger_span {
            -(trigger_span - cross)
        } else if cross_span - cross < trigger_span {
            trigger_span - (cross_span - cross)
        } else {
            0.
        };

        let delta = if trigger_span < 0.01 {
            // Sanity check for trigger-height 0 or small window sizes.
            0.
        } else {
            // Normalize to [0, 1].
            delta / trigger_span
        };
        let delta = delta * speed;

        let now = self.clock.now_unadjusted();
        gesture.dnd_last_event_time = Some(now);

        if delta == 0. {
            // We're outside the scrolling zone.
            gesture.dnd_nonzero_start_time = None;
            return false;
        }

        let nonzero_start = *gesture.dnd_nonzero_start_time.get_or_insert(now);

        // Delay starting the gesture a bit to avoid unwanted movement when dragging across
        // monitors.
        let delay = Duration::from_millis(u64::from(config.delay_ms));
        if now.saturating_sub(nonzero_start) < delay {
            return true;
        }

        let time_delta = now.saturating_sub(last_time).as_secs_f64();

        let delta = delta * time_delta * config.max_speed;

        gesture.tracker.push(delta, now);

        let total_cross_span = WORKSPACE_DND_EDGE_SCROLL_MOVEMENT;
        let pos = gesture.tracker.pos() / total_cross_span;
        let unclamped = gesture.start_idx + pos;

        let (min, max) = gesture.min_max(self.workspaces.len());
        let clamped = unclamped.clamp(min, max);

        // Make sure that DnD scrolling too much outside the min/max does not "build up".
        gesture.start_idx += clamped - unclamped;
        gesture.current_idx = clamped;

        true
    }

    pub fn workspace_switch_gesture_end(&mut self, is_touchpad: Option<bool>) -> bool {
        let Some(WorkspaceSwitch::Gesture(gesture)) = &self.workspace_switch else {
            return false;
        };

        if is_touchpad.is_some_and(|x| gesture.is_touchpad != x) {
            return false;
        }

        let zoom = self.overview_zoom();
        let total_cross_span = if gesture.dnd_last_event_time.is_some() {
            WORKSPACE_DND_EDGE_SCROLL_MOVEMENT
        } else if gesture.is_touchpad {
            WORKSPACE_GESTURE_MOVEMENT
        } else {
            self.workspace_switch_span_with_gap(1.)
        };

        let Some(WorkspaceSwitch::Gesture(gesture)) = &mut self.workspace_switch else {
            return false;
        };

        // Take into account any idle time between the last event and now.
        let now = self.clock.now_unadjusted();
        gesture.tracker.push(0., now);

        let mut rubber_band = WORKSPACE_GESTURE_RUBBER_BAND;
        rubber_band.limit /= zoom;

        let mut velocity = gesture.tracker.velocity() / total_cross_span;
        let current_pos = gesture.tracker.pos() / total_cross_span;
        let pos = gesture.tracker.projected_end_pos() / total_cross_span;

        let (min, max) = gesture.min_max(self.workspaces.len());
        let new_idx = gesture.start_idx + pos;

        let new_idx = new_idx.clamp(min, max);
        let new_idx = new_idx.round() as usize;

        velocity *= rubber_band.clamp_derivative(min, max, gesture.start_idx + current_pos);

        if self.active_workspace_idx != new_idx {
            self.previous_workspace_id = Some(self.workspaces[self.active_workspace_idx].id());
        }

        self.active_workspace_idx = new_idx;
        self.workspace_switch = Some(WorkspaceSwitch::Animation(Animation::new(
            self.clock.clone(),
            gesture.current_idx,
            new_idx as f64,
            velocity,
            self.options.animations.workspace_switch.0,
        )));

        true
    }

    pub fn dnd_scroll_gesture_end(&mut self) {
        if !matches!(
            self.workspace_switch,
            Some(WorkspaceSwitch::Gesture(WorkspaceSwitchGesture {
                dnd_last_event_time: Some(_),
                ..
            }))
        ) {
            // Not a DnD scroll.
            return;
        };

        self.workspace_switch_gesture_end(None);
    }

    pub fn scale(&self) -> smithay::output::Scale {
        self.scale
    }

    pub fn view_size(&self) -> Size<f64, Logical> {
        self.view_size
    }

    pub fn working_area(&self) -> Rectangle<f64, Logical> {
        self.working_area
    }

    pub fn layout_config(&self) -> Option<&niri_config::LayoutPart> {
        self.layout_config.as_ref()
    }

    #[cfg(test)]
    pub(super) fn verify_invariants(&self) {
        use approx::assert_abs_diff_eq;

        let options =
            Options::clone(&self.base_options).with_merged_layout(self.layout_config.as_ref());
        assert_eq!(&*self.options, &options);

        assert!(
            !self.workspaces.is_empty(),
            "monitor must have at least one workspace"
        );
        assert!(self.active_workspace_idx < self.workspaces.len());

        if let Some(WorkspaceSwitch::Animation(anim)) = &self.workspace_switch {
            let before_idx = anim.from() as usize;
            let after_idx = anim.to() as usize;

            assert!(before_idx < self.workspaces.len());
            assert!(after_idx < self.workspaces.len());
        }

        // Hidden workspaces are contiguous at the end of the vec and always named
        // (unhide and toggle-visibility look workspaces up by name).
        let visible_count = self
            .workspaces
            .iter()
            .position(|ws| ws.hidden)
            .unwrap_or(self.workspaces.len());
        for ws in &self.workspaces[visible_count..] {
            assert!(
                ws.hidden,
                "hidden workspaces must be contiguous at the end of the workspace vec"
            );
            assert!(ws.name.is_some(), "hidden workspaces must be named");
        }
        assert!(
            visible_count > 0,
            "monitor must have at least one visible workspace"
        );
        assert!(
            self.active_workspace_idx < visible_count,
            "active workspace must not be inside the hidden block"
        );

        // The visible region ends with an empty unnamed workspace. When a hidden
        // block exists, that same workspace is the guard directly before the block.
        let last_visible = &self.workspaces[visible_count - 1];
        assert!(
            !last_visible.has_windows(),
            "monitor must have an empty workspace at the end of the visible region"
        );
        if self.options.layout.empty_workspace_above_first {
            assert!(
                !self.workspaces.first().unwrap().has_windows(),
                "first workspace must be empty when empty_workspace_above_first is set"
            )
        }

        assert!(
            last_visible.name.is_none(),
            "monitor must have an unnamed workspace at the end of the visible region"
        );
        if self.options.layout.empty_workspace_above_first {
            assert!(
                self.workspaces.first().unwrap().name.is_none(),
                "first workspace must be unnamed when empty_workspace_above_first is set"
            )
        }

        if self.options.layout.empty_workspace_above_first && visible_count == self.workspaces.len()
        {
            assert!(
                self.workspaces.len() != 2,
                "if empty_workspace_above_first is set there must be just 1 or 3+ workspaces"
            )
        }

        // If there's no workspace switch in progress, there can't be any non-last
        // non-active empty workspaces in the visible region. If
        // empty_workspace_above_first is set then the first workspace will be empty too.
        let pre_skip = if self.options.layout.empty_workspace_above_first {
            1
        } else {
            0
        };
        if self.workspace_switch.is_none() {
            for (idx, ws) in self.workspaces[..visible_count].iter().enumerate() {
                if idx >= pre_skip && idx != visible_count - 1 && idx != self.active_workspace_idx {
                    assert!(
                        ws.has_windows_or_name(),
                        "non-active workspace can't be empty and unnamed except the last visible one"
                    );
                }
            }
        }

        for workspace in &self.workspaces {
            assert_eq!(self.clock, workspace.clock);

            assert_eq!(
                self.scale().integer_scale(),
                workspace.scale().integer_scale()
            );
            assert_eq!(
                self.scale().fractional_scale(),
                workspace.scale().fractional_scale()
            );
            assert_eq!(self.view_size, workspace.view_size());
            assert_eq!(self.working_area, workspace.working_area());

            assert_eq!(
                workspace.base_options, self.options,
                "workspace options must be synchronized with monitor"
            );
        }

        let scale = self.scale().fractional_scale();
        let iter = self.workspaces_with_render_geo();
        for (_ws, ws_geo) in iter {
            let pos = ws_geo.loc;
            let rounded_pos = pos.to_physical_precise_round(scale).to_logical(scale);

            // Workspace positions must be rounded to physical pixels.
            assert_abs_diff_eq!(pos.x, rounded_pos.x, epsilon = 1e-5);
            assert_abs_diff_eq!(pos.y, rounded_pos.y, epsilon = 1e-5);
        }
    }
}
