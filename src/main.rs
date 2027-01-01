mod cluster;
mod config;

use std::{
    cell::RefCell,
    collections::HashMap,
    io::{BufRead, BufReader},
    process::Child,
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use cluster::{
    ClusterSnapshot, LogStream, ServiceBox, current_context, discover_service_pods,
    fetch_cluster_snapshot, format_cpu_cores, format_cpu_limit, format_cpu_used,
    format_memory_total, format_memory_used, format_percent, restart_service, spawn_pod_log_stream,
};
use config::{CardSize, Config};
use gpui::{
    App, Bounds, BoxShadow, ClipboardItem, Context, CursorStyle, Div, Element, ElementId,
    FocusHandle, FontWeight, GlobalElementId, Hsla, InspectorElementId, KeyBinding, KeyDownEvent,
    LayoutId, LineCap, LineJoin, Menu, MenuItem, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PathBuilder, PathStyle, Pixels, Point, QuitMode, Rgba, ScrollEvent, ScrollHandle,
    ShapedLine, SharedString, Stateful, StrokeOptions, Style, Task, TextAlign, TextRun,
    TitlebarOptions, WeakEntity, Window, WindowAppearance, WindowBounds, WindowControlArea,
    WindowHandle, WindowOptions, actions, anchored, canvas, deferred, div, fill, linear_color_stop,
    linear_gradient, point, prelude::*, px, relative, rgb, rgba, size,
};
use gpui_platform::application;

actions!(doven, [Quit, HideWindow]);

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

const DEFAULT_WINDOW_W: f32 = 1280.0;
const DEFAULT_WINDOW_H: f32 = 740.0;
const MIN_WINDOW_W: f32 = 760.0;
const MIN_WINDOW_H: f32 = 560.0;

const PAGE_PAD_X: f32 = 20.0;
#[cfg(target_os = "windows")]
const PAGE_PAD_TOP: f32 = 0.0;
#[cfg(not(target_os = "windows"))]
const PAGE_PAD_TOP: f32 = 3.0;
const PAGE_PAD_BOTTOM: f32 = 12.0;
const CONTENT_GAP: f32 = 12.0;

#[cfg(target_os = "windows")]
const TOP_BAR_H: f32 = 36.0;
#[cfg(not(target_os = "windows"))]
const TOP_BAR_H: f32 = 32.0;
const TOP_FADE_HEIGHT: f32 = 78.0;
const SCROLL_TOP_PAD: f32 = 72.0;
const SUMMARY_H: f32 = 86.0;
const SUMMARY_GAP: f32 = 14.0;
const SUMMARY_FOUR_COLUMN_MIN_W: f32 = 1080.0;

const SERVICE_MIN_W: f32 = 320.0;
const SERVICE_H: f32 = 126.0;
const GRID_GAP: f32 = 14.0;
const LAYOUT_HYSTERESIS: f32 = 32.0;

const MENU_BUTTON_SIZE: f32 = 26.0;
#[cfg(not(target_os = "windows"))]
const MENU_CORNER_INSET: f32 = 8.0;
const MENU_W: f32 = 224.0;

// The Windows merged titlebar has, from left to right: search, three-dot
// trigger, minimize, maximize/restore, close. Reading from the top-right
// corner inward gives close → maximize → minimize → three dots → search.
#[cfg(target_os = "windows")]
const WINDOW_CAPTION_BUTTON_W: f32 = 46.0;
#[cfg(target_os = "windows")]
const WINDOW_CAPTION_BUTTONS_W: f32 = WINDOW_CAPTION_BUTTON_W * 3.0;
#[cfg(target_os = "windows")]
const SEARCH_TOP_MARGIN: f32 = 0.0;
#[cfg(not(target_os = "windows"))]
const SEARCH_TOP_MARGIN: f32 = 4.0;
#[cfg(target_os = "windows")]
const SEARCH_RIGHT_MARGIN: f32 =
    WINDOW_CAPTION_BUTTONS_W + 8.0 + MENU_BUTTON_SIZE + 8.0 - PAGE_PAD_X;
#[cfg(not(target_os = "windows"))]
const SEARCH_RIGHT_MARGIN: f32 = 22.0;
#[cfg(target_os = "windows")]
const MENU_TRIGGER_TOP: f32 = 5.0;
#[cfg(not(target_os = "windows"))]
const MENU_TRIGGER_TOP: f32 = MENU_CORNER_INSET;
#[cfg(target_os = "windows")]
const MENU_TRIGGER_RIGHT: f32 = WINDOW_CAPTION_BUTTONS_W + 8.0;
#[cfg(not(target_os = "windows"))]
const MENU_TRIGGER_RIGHT: f32 = MENU_CORNER_INSET;

#[cfg(target_os = "macos")]
const TRAFFIC_LIGHT_INSET: f32 = 64.0;
#[cfg(not(target_os = "macos"))]
const TRAFFIC_LIGHT_INSET: f32 = 0.0;

const REFRESH_INTERVAL: Duration = Duration::from_secs(1);
const STARTUP_ERROR_GRACE: Duration = Duration::from_secs(2);
const UI_TICK: Duration = Duration::from_millis(500);
const WINDOW_SAVE_DEBOUNCE: Duration = Duration::from_millis(300);
const DRAG_THRESHOLD_PX: f64 = 4.0;

const SEARCH_TEXT_SIZE: f32 = 11.5;
const SEARCH_LINE_HEIGHT: f32 = 16.0;
const SEARCH_PLACEHOLDER: &str = "Search service names";
const SEARCH_TEXT_COLOR: u32 = 0xF5F7FA;
const SEARCH_PLACEHOLDER_COLOR: u32 = 0x7A8494;
const SEARCH_SELECTION_COLOR: u32 = 0xFFFFFF33;

const CPU_COLOR: u32 = 0x22D3EE;
const CPU_COLOR_LIGHT: u32 = 0x38BDF8;
const MEM_COLOR: u32 = 0xA78BFA;
const MEM_COLOR_LIGHT: u32 = 0xC4B5FD;
const WARN_COLOR: u32 = 0xF59E0B;
const WARN_COLOR_LIGHT: u32 = 0xFCD34D;
const CRITICAL_COLOR: u32 = 0xFB7185;
const CRITICAL_COLOR_LIGHT: u32 = 0xFED7DE;
const WARN_THRESHOLD: f32 = 0.75;
const CRITICAL_THRESHOLD: f32 = 0.90;
const DROP_TARGET_COLOR: u32 = 0x38BDF8;

const WIDE_IDENTITY_FRACTION: f32 = 0.36;
const WIDE_COLUMN_GAP: f32 = 14.0;
const FOCUS_PAD_X: f32 = 18.0;
const FOCUS_PAD_Y: f32 = 16.0;
const FOCUS_PANEL_GAP: f32 = 12.0;
const FOCUS_PANEL_PAD: f32 = 12.0;

// ---------------------------------------------------------------------------
// View state
// ---------------------------------------------------------------------------

struct ClusterDashboard {
    snapshot: Option<ClusterSnapshot>,
    error: Option<String>,
    last_updated: Option<Instant>,
    filter: Option<String>,
    config: Rc<RefCell<Config>>,
    pending_save: Option<Task<()>>,
    menu_open: bool,
    grid_columns: usize,
    summary_columns: usize,
    search_query: String,
    search_cursor: usize,
    search_selection_anchor: Option<usize>,
    search_dragging: bool,
    search_text_layout: Rc<RefCell<Option<SearchTextLayout>>>,
    search_focus: FocusHandle,
    search_edited_at: Instant,
    started_at: Instant,
    window_drag: Rc<RefCell<WindowDragState>>,
    hovered_card: Option<String>,
    card_gesture: CardGesture,
    card_bounds: Rc<RefCell<Vec<(String, Bounds<Pixels>)>>>,
    log_windows: Rc<RefCell<HashMap<String, Option<WindowHandle<LogsWindow>>>>>,
}

/// Pointer-driven card interaction. While a gesture is active, a window-level
/// element (`CardGestureTracker`) keeps receiving move/up events even when the
/// pointer leaves the original card.
#[derive(Debug, Clone)]
enum CardGesture {
    None,
    PendingDrag {
        key: String,
        origin: Point<Pixels>,
    },
    Dragging {
        key: String,
        target: Option<String>,
    },
    Resizing {
        key: String,
        origin: Point<Pixels>,
        origin_w: f32,
        origin_h: f32,
        cell_w: f32,
        columns: usize,
    },
}

#[derive(Debug, Clone, Copy)]
struct CardSlot {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    size: CardSize,
}

impl ClusterDashboard {
    fn new(window: &mut Window, config: Rc<RefCell<Config>>, cx: &mut Context<Self>) -> Self {
        let filter = config.borrow().current_filter();
        let search_focus = cx.focus_handle();
        let view = Self {
            snapshot: None,
            error: None,
            last_updated: None,
            filter,
            config: config.clone(),
            pending_save: None,
            menu_open: false,
            grid_columns: 0,
            summary_columns: 0,
            search_query: String::new(),
            search_cursor: 0,
            search_selection_anchor: None,
            search_dragging: false,
            search_text_layout: Rc::new(RefCell::new(None)),
            search_focus,
            search_edited_at: Instant::now(),
            started_at: Instant::now(),
            window_drag: Rc::new(RefCell::new(WindowDragState::default())),
            hovered_card: None,
            card_gesture: CardGesture::None,
            card_bounds: Rc::new(RefCell::new(Vec::new())),
            log_windows: Rc::new(RefCell::new(HashMap::new())),
        };

        // Persist the window size while resizing (debounced), and flush it
        // immediately when the window is closed.
        cx.observe_window_bounds(window, move |this, window, cx| {
            let window_size = window.bounds().size;
            if this
                .config
                .borrow_mut()
                .set_window_size(window_size.width.as_f32(), window_size.height.as_f32())
            {
                this.pending_save = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(WINDOW_SAVE_DEBOUNCE).await;
                    let _ = this.update(cx, |view, _| view.config.borrow().save_now());
                }));
            }
        })
        .detach();
        window.on_window_should_close(cx, move |_window, _cx| {
            config.borrow().save_now();
            true
        });

        // Poll kubectl on a background executor every second (fixed-rate: fetch
        // time counts toward the interval). Results are applied on the
        // foreground thread.
        cx.spawn(async move |this, cx| {
            let context = cx.background_spawn(async { current_context() }).await;
            let mut next_refresh = Instant::now();
            loop {
                next_refresh += REFRESH_INTERVAL;
                let context_for_fetch = context.clone();
                let result = cx
                    .background_spawn(async move { fetch_cluster_snapshot(&context_for_fetch) })
                    .await;
                let alive = this.update(cx, |view, cx| {
                    view.apply_result(result);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }

                let now = Instant::now();
                if next_refresh > now {
                    cx.background_executor().timer(next_refresh - now).await;
                } else {
                    next_refresh = now;
                }
            }
        })
        .detach();

        // Keep the "updated Xs ago" label current.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(UI_TICK).await;
                let alive = this.update(cx, |_, cx| cx.notify());
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        view
    }

    fn apply_result(&mut self, result: Result<ClusterSnapshot, String>) {
        match result {
            Ok(snapshot) => {
                if let Some(selected) = self.filter.as_deref() {
                    if !snapshot
                        .services
                        .iter()
                        .any(|service| service.namespace == selected)
                    {
                        self.filter = None;
                        self.config.borrow_mut().set_namespace(None);
                    }
                }
                self.snapshot = Some(snapshot);
                self.error = None;
                self.last_updated = Some(Instant::now());
            }
            Err(error) => {
                self.menu_open = false;
                self.error = Some(error);
            }
        }
    }

    fn schedule_config_save(&mut self, cx: &mut Context<Self>) {
        self.pending_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(WINDOW_SAVE_DEBOUNCE).await;
            let _ = this.update(cx, |view, _| view.config.borrow().save_now());
        }));
    }

    fn set_card_size(&mut self, key: &str, size: CardSize, cx: &mut Context<Self>) {
        if self.config.borrow().layout_locked() {
            return;
        }
        let changed = self.config.borrow_mut().set_card_size(key, size);
        if changed {
            self.schedule_config_save(cx);
            cx.notify();
        }
    }

    fn toggle_card_focus(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.config.borrow().layout_locked() {
            return;
        }
        let current = self.config.borrow().card_size(key);
        let target = if current == CardSize::Large {
            CardSize::Compact
        } else {
            CardSize::Large
        };
        self.set_card_size(key, target, cx);
    }

    fn toggle_layout_lock(&mut self, cx: &mut Context<Self>) {
        self.finish_card_gesture(true, cx);
        let next_locked = !self.config.borrow().layout_locked();
        let changed = self.config.borrow_mut().set_layout_locked(next_locked);
        if changed {
            self.config.borrow().save_now();
            if next_locked {
                self.hovered_card = None;
            }
            cx.notify();
        }
    }

    fn open_logs_window(
        &mut self,
        namespace: &str,
        service_name: &str,
        pod_keys: &[String],
        cx: &mut Context<Self>,
    ) {
        let key = format!("{namespace}/{service_name}");
        let existing = self.log_windows.borrow().get(&key).copied();
        if let Some(existing) = existing {
            if let Some(handle) = existing {
                if handle
                    .update(cx, |_, window, _| window.activate_window())
                    .is_ok()
                {
                    return;
                }
            } else {
                // Window is still being created; ignore extra clicks.
                return;
            }
            self.log_windows.borrow_mut().remove(&key);
        }
        self.log_windows.borrow_mut().insert(key.clone(), None);

        let bounds = Bounds::centered(None, size(px(960.0), px(640.0)), cx);
        #[cfg(target_os = "macos")]
        let titlebar = Some(TitlebarOptions {
            title: None,
            appears_transparent: true,
            traffic_light_position: None,
        });
        #[cfg(not(target_os = "macos"))]
        let titlebar = Some(TitlebarOptions {
            title: Some(format!("Logs · {key}").into()),
            ..Default::default()
        });
        let namespace_owned = namespace.to_string();
        let service_owned = service_name.to_string();
        let pods = pod_keys.to_vec();
        let logs_config = self.config.clone();
        let font_family = logs_config.borrow().log_font_family().to_string();
        let text_size = logs_config.borrow().log_font_size();
        let task = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar,
                app_owns_titlebar_drag: cfg!(target_os = "macos"),
                is_resizable: true,
                window_min_size: Some(size(px(540.0), px(360.0))),
                ..Default::default()
            },
            move |window, cx| {
                let entity = cx.new(|cx| {
                    LogsWindow::new(
                        namespace_owned,
                        service_owned,
                        pods,
                        font_family,
                        text_size,
                        logs_config,
                        cx,
                    )
                });
                let focus = entity.read(cx).focus.clone();
                window.focus(&focus, cx);
                entity
            },
        );
        let log_windows = self.log_windows.clone();
        let key_for_task = key;
        cx.spawn(async move |_this, _cx| match task.await {
            Ok(handle) => {
                log_windows.borrow_mut().insert(key_for_task, Some(handle));
            }
            Err(_) => {
                log_windows.borrow_mut().remove(&key_for_task);
            }
        })
        .detach();
    }

    fn begin_card_drag(&mut self, key: &str, origin: Point<Pixels>, cx: &mut Context<Self>) {
        if self.config.borrow().layout_locked() {
            return;
        }
        self.menu_open = false;
        self.card_gesture = CardGesture::PendingDrag {
            key: key.to_string(),
            origin,
        };
        cx.notify();
    }

    fn begin_card_resize(
        &mut self,
        key: &str,
        origin: Point<Pixels>,
        cell_w: f32,
        cx: &mut Context<Self>,
    ) {
        if self.config.borrow().layout_locked() {
            return;
        }
        let bounds = self
            .card_bounds
            .borrow()
            .iter()
            .find(|(bound_key, _)| bound_key == key)
            .map(|(_, bounds)| bounds.clone());
        let Some(bounds) = bounds else {
            return;
        };
        self.menu_open = false;
        self.card_gesture = CardGesture::Resizing {
            key: key.to_string(),
            origin,
            origin_w: bounds.size.width.as_f32(),
            origin_h: bounds.size.height.as_f32(),
            cell_w,
            columns: self.grid_columns.max(1),
        };
        cx.notify();
    }

    fn card_at_position(&self, position: Point<Pixels>, exclude: Option<&str>) -> Option<String> {
        self.card_bounds
            .borrow()
            .iter()
            .find(|(key, bounds)| Some(key.as_str()) != exclude && bounds.contains(&position))
            .map(|(key, _)| key.clone())
    }

    fn on_card_mouse_move(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let gesture = self.card_gesture.clone();
        match gesture {
            CardGesture::None => {}
            CardGesture::PendingDrag { key, origin } => {
                if position.relative_to(&origin).magnitude() >= DRAG_THRESHOLD_PX {
                    self.card_gesture = CardGesture::Dragging { key, target: None };
                    cx.notify();
                }
            }
            CardGesture::Dragging { key, target } => {
                let hit = self.card_at_position(position, Some(&key));
                if hit != target {
                    self.card_gesture = CardGesture::Dragging { key, target: hit };
                    cx.notify();
                }
            }
            CardGesture::Resizing {
                key,
                origin,
                origin_w,
                origin_h,
                cell_w,
                columns,
            } => {
                let delta = position.relative_to(&origin);
                let size = resized_card_size(
                    delta.x.as_f32(),
                    delta.y.as_f32(),
                    origin_w,
                    origin_h,
                    cell_w,
                    columns,
                );
                if self.config.borrow().card_size(&key) != size {
                    self.config.borrow_mut().set_card_size(&key, size);
                    cx.notify();
                }
            }
        }
    }

    fn finish_card_gesture(&mut self, commit: bool, cx: &mut Context<Self>) {
        let gesture = std::mem::replace(&mut self.card_gesture, CardGesture::None);
        match gesture {
            CardGesture::None => {}
            CardGesture::PendingDrag { .. } => {
                cx.notify();
            }
            CardGesture::Dragging { key, target } => {
                if commit {
                    if let Some(target) = target {
                        let services: Vec<ServiceBox> = self
                            .snapshot
                            .as_ref()
                            .map(|snapshot| snapshot.services.clone())
                            .unwrap_or_default();
                        let current_order = self.config.borrow().card_order().to_vec();
                        let mut order = full_card_order(&services, &current_order);
                        let reordered = move_card_before(&mut order, &key, &target);
                        let changed = reordered && self.config.borrow_mut().set_card_order(order);
                        if changed {
                            self.config.borrow().save_now();
                        }
                    }
                }
                cx.notify();
            }
            CardGesture::Resizing { .. } => {
                if commit {
                    self.config.borrow().save_now();
                }
                cx.notify();
            }
        }
    }

    fn search_selection(&self) -> Option<(usize, usize)> {
        let anchor = self.search_selection_anchor?;
        let query = &self.search_query;
        let cursor = clamp_char_boundary(query, self.search_cursor);
        let anchor = clamp_char_boundary(query, anchor);
        let (start, end) = (anchor.min(cursor), anchor.max(cursor));
        (start < end).then_some((start, end))
    }

    fn delete_search_selection(&mut self) -> bool {
        if let Some((start, end)) = self.search_selection() {
            self.search_query.replace_range(start..end, "");
            self.search_cursor = start;
            self.search_selection_anchor = None;
            self.search_edited_at = Instant::now();
            true
        } else {
            self.search_selection_anchor = None;
            false
        }
    }

    fn replace_search_selection(&mut self, text: &str) {
        self.delete_search_selection();
        let query = &mut self.search_query;
        let cursor = clamp_char_boundary(query, self.search_cursor);
        query.insert_str(cursor, text);
        self.search_cursor = cursor + text.len();
        self.search_selection_anchor = None;
        self.search_edited_at = Instant::now();
    }

    fn move_search_cursor(&mut self, to: usize, extend: bool) {
        let query = &self.search_query;
        let to = clamp_char_boundary(query, to);
        let previous = clamp_char_boundary(query, self.search_cursor);
        if extend {
            if self.search_selection_anchor.is_none() {
                self.search_selection_anchor = Some(previous);
            }
            self.search_cursor = to;
            if self.search_selection_anchor == Some(self.search_cursor) {
                self.search_selection_anchor = None;
            }
        } else {
            self.search_selection_anchor = None;
            self.search_cursor = to;
        }
        self.search_edited_at = Instant::now();
    }

    fn search_index_for_position(&self, position: gpui::Point<Pixels>) -> usize {
        if self.search_query.is_empty() {
            return 0;
        }
        let guard = self.search_text_layout.borrow();
        let Some(layout) = guard.as_ref() else {
            return clamp_char_boundary(&self.search_query, self.search_cursor);
        };
        if layout.line.text.as_ref() != self.search_query {
            return clamp_char_boundary(&self.search_query, self.search_cursor);
        }
        let x = position.x - layout.bounds.origin.x + layout.scroll_x;
        let index = layout.line.closest_index_for_x(x);
        clamp_char_boundary(&self.search_query, index)
    }

    fn on_search_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        let key = keystroke.key.as_str();
        let modifiers = keystroke.modifiers;
        let cmd = modifiers.platform;
        let shortcut = modifiers.platform || modifiers.control;
        let shift = modifiers.shift;
        let alt = modifiers.alt;

        if key == "escape" {
            if !self.search_query.is_empty() || self.search_selection().is_some() {
                self.search_query.clear();
                self.search_cursor = 0;
                self.search_selection_anchor = None;
                self.search_edited_at = Instant::now();
                cx.notify();
            } else {
                window.blur(cx);
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }

        if shortcut {
            match key {
                "a" => {
                    let end = self.search_query.len();
                    self.search_cursor = end;
                    self.search_selection_anchor = (end > 0).then_some(0);
                    self.search_edited_at = Instant::now();
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "c" => {
                    if let Some((start, end)) = self.search_selection() {
                        let text = self.search_query[start..end].to_string();
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                    cx.stop_propagation();
                    return;
                }
                "x" => {
                    if let Some((start, end)) = self.search_selection() {
                        let text = self.search_query[start..end].to_string();
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        self.search_query.replace_range(start..end, "");
                        self.search_cursor = start;
                        self.search_selection_anchor = None;
                        self.search_edited_at = Instant::now();
                        cx.notify();
                    }
                    cx.stop_propagation();
                    return;
                }
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        let cleaned: String = text.chars().filter(|ch| !ch.is_control()).collect();
                        if !cleaned.is_empty() {
                            self.replace_search_selection(&cleaned);
                            cx.notify();
                        }
                    }
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        match key {
            "backspace" | "delete" => {
                let backward = key == "backspace";
                let mut changed = self.delete_search_selection();
                if !changed {
                    let len = self.search_query.len();
                    let cursor = clamp_char_boundary(&self.search_query, self.search_cursor);
                    if backward && cursor > 0 {
                        let start = if cmd {
                            0
                        } else if alt {
                            prev_word_boundary(&self.search_query, cursor)
                        } else {
                            prev_char_boundary(&self.search_query, cursor)
                        };
                        self.search_query.replace_range(start..cursor, "");
                        self.search_cursor = start;
                        self.search_edited_at = Instant::now();
                        changed = true;
                    } else if !backward && cursor < len {
                        let end = if cmd {
                            len
                        } else if alt {
                            next_word_boundary(&self.search_query, cursor)
                        } else {
                            next_char_boundary(&self.search_query, cursor)
                        };
                        self.search_query.replace_range(cursor..end, "");
                        self.search_edited_at = Instant::now();
                        changed = true;
                    }
                }
                if changed {
                    cx.notify();
                }
                cx.stop_propagation();
                return;
            }
            "left" | "right" | "home" | "end" => {
                let len = self.search_query.len();
                let cursor = clamp_char_boundary(&self.search_query, self.search_cursor);
                let to = match key {
                    "left" if cmd => 0,
                    "left" if alt => prev_word_boundary(&self.search_query, cursor),
                    "left" => prev_char_boundary(&self.search_query, cursor),
                    "right" if cmd => len,
                    "right" if alt => next_word_boundary(&self.search_query, cursor),
                    "right" => next_char_boundary(&self.search_query, cursor),
                    "home" => 0,
                    _ => len,
                };
                self.move_search_cursor(to, shift);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            _ => {}
        }

        if modifiers.platform || modifiers.control {
            return;
        }
        if let Some(text) = &keystroke.key_char {
            let cleaned: String = text.chars().filter(|ch| !ch.is_control()).collect();
            if !cleaned.is_empty() {
                self.replace_search_selection(&cleaned);
                cx.notify();
                cx.stop_propagation();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn clamp_char_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn prev_char_boundary(text: &str, index: usize) -> usize {
    let index = clamp_char_boundary(text, index);
    if index == 0 {
        0
    } else {
        text[..index]
            .char_indices()
            .next_back()
            .map_or(0, |(boundary, _)| boundary)
    }
}

fn next_char_boundary(text: &str, index: usize) -> usize {
    let index = clamp_char_boundary(text, index);
    if index >= text.len() {
        return text.len();
    }
    text[index..]
        .chars()
        .next()
        .map_or(text.len(), |ch| index + ch.len_utf8())
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn prev_word_boundary(text: &str, index: usize) -> usize {
    let mut index = clamp_char_boundary(text, index);
    while index > 0 {
        let prev = prev_char_boundary(text, index);
        let ch = text[prev..index].chars().next().unwrap_or(' ');
        if is_word_char(ch) {
            break;
        }
        index = prev;
    }
    while index > 0 {
        let prev = prev_char_boundary(text, index);
        let ch = text[prev..index].chars().next().unwrap_or(' ');
        if !is_word_char(ch) {
            break;
        }
        index = prev;
    }
    index
}

fn next_word_boundary(text: &str, index: usize) -> usize {
    let mut index = clamp_char_boundary(text, index);
    while index < text.len() {
        let ch = text[index..].chars().next().unwrap_or(' ');
        if is_word_char(ch) {
            break;
        }
        index += ch.len_utf8();
    }
    while index < text.len() {
        let ch = text[index..].chars().next().unwrap_or(' ');
        if !is_word_char(ch) {
            break;
        }
        index += ch.len_utf8();
    }
    index
}

fn namespace_color(namespace: &str) -> Rgba {
    match namespace {
        "production" => rgb(0x34D399),
        "ingress-nginx" => rgb(0xFBBF24),
        "kube-system" => rgb(0xA78BFA),
        "default" => rgb(0x94A3B8),
        _ => rgb(0x22D3EE),
    }
}

fn truncate_text(text: &str, max_chars: usize) -> String {
    let flattened: String = text
        .chars()
        .map(|ch| if ch == '\n' { ' ' } else { ch })
        .collect();
    if flattened.chars().count() <= max_chars {
        flattened
    } else {
        let mut shortened: String = flattened.chars().take(max_chars).collect();
        shortened.push('…');
        shortened
    }
}

fn ago_text(now: Instant, then: Instant) -> String {
    let seconds = now.saturating_duration_since(then).as_secs();
    if seconds < 1 {
        "just now".to_string()
    } else {
        format!("{seconds}s ago")
    }
}

fn search_icon(color: Rgba) -> impl IntoElement {
    canvas(
        move |_, _, _| {},
        move |bounds, _, window, _| {
            let ox = bounds.origin.x.as_f32();
            let oy = bounds.origin.y.as_f32();
            let scale = bounds.size.width.as_f32() / 12.0;
            let center_x = ox + 5.1 * scale;
            let center_y = oy + 5.1 * scale;
            let radius = 3.3 * scale;
            let stroke = 1.3 * scale;
            let mut builder =
                PathBuilder::stroke(px(stroke)).with_style(PathStyle::Stroke(StrokeOptions {
                    line_width: stroke,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Default::default()
                }));
            builder.move_to(point(px(center_x + radius), px(center_y)));
            builder.arc_to(
                point(px(radius), px(radius)),
                px(0.0),
                false,
                false,
                point(px(center_x - radius), px(center_y)),
            );
            builder.arc_to(
                point(px(radius), px(radius)),
                px(0.0),
                false,
                false,
                point(px(center_x + radius), px(center_y)),
            );
            builder.move_to(point(
                px(center_x + radius * 0.7071),
                px(center_y + radius * 0.7071),
            ));
            builder.line_to(point(px(ox + 10.25 * scale), px(oy + 10.25 * scale)));
            if let Ok(path) = builder.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(12.0))
    .flex_none()
}

fn clear_icon(color: Rgba) -> impl IntoElement {
    canvas(
        move |_, _, _| {},
        move |bounds, _, window, _| {
            let ox = bounds.origin.x.as_f32();
            let oy = bounds.origin.y.as_f32();
            let scale = bounds.size.width.as_f32() / 10.0;
            let stroke = 1.35 * scale;
            let mut builder =
                PathBuilder::stroke(px(stroke)).with_style(PathStyle::Stroke(StrokeOptions {
                    line_width: stroke,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Default::default()
                }));
            builder.move_to(point(px(ox + 2.6 * scale), px(oy + 2.6 * scale)));
            builder.line_to(point(px(ox + 7.4 * scale), px(oy + 7.4 * scale)));
            builder.move_to(point(px(ox + 7.4 * scale), px(oy + 2.6 * scale)));
            builder.line_to(point(px(ox + 2.6 * scale), px(oy + 7.4 * scale)));
            if let Ok(path) = builder.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(10.0))
    .flex_none()
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Default)]
struct ScreenPoint {
    x: f64,
    y: f64,
}

#[derive(Default)]
struct WindowDragState {
    pending_origin: Option<Point<Pixels>>,
    #[cfg(target_os = "macos")]
    pending_screen: Option<ScreenPoint>,
    #[cfg(target_os = "macos")]
    last_screen: Option<ScreenPoint>,
    #[cfg(not(target_os = "macos"))]
    last_position: Option<Point<Pixels>>,
    dragging: bool,
}

impl WindowDragState {
    fn reset(&mut self) {
        self.pending_origin = None;
        #[cfg(target_os = "macos")]
        {
            self.pending_screen = None;
            self.last_screen = None;
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.last_position = None;
        }
        self.dragging = false;
    }
}

#[cfg(target_os = "macos")]
fn cursor_screen_point() -> ScreenPoint {
    let point = objc2_app_kit::NSEvent::mouseLocation();
    ScreenPoint {
        x: point.x,
        y: point.y,
    }
}

/// Moves the key window in Cocoa screen coordinates (origin bottom-left).
/// Both deltas use that same coordinate space.
#[cfg(target_os = "macos")]
fn move_key_window_by(dx: f64, dy: f64) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let Some(window) = app.keyWindow().or_else(|| app.mainWindow()) else {
        return;
    };
    let frame = window.frame();
    window.setFrameOrigin(objc2_foundation::NSPoint::new(
        frame.origin.x + dx,
        frame.origin.y + dy,
    ));
}

/// Window-level mouse listener that keeps delivering drag updates even when
/// the pointer leaves the titlebar, and moves the OS window by hand.
struct WindowDragTracker {
    state: Rc<RefCell<WindowDragState>>,
}

impl Element for WindowDragTracker {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = px(0.0).into();
        style.size.height = px(0.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        let state = self.state.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, _phase, window, _cx| {
            let mut drag = state.borrow_mut();
            if drag.pending_origin.is_none() && !drag.dragging {
                return;
            }
            if event.pressed_button != Some(MouseButton::Left) {
                drag.reset();
                return;
            }

            if let Some(origin) = drag.pending_origin {
                if event.position.relative_to(&origin).magnitude() < DRAG_THRESHOLD_PX {
                    return;
                }
                drag.pending_origin = None;
                drag.dragging = true;

                #[cfg(target_os = "macos")]
                {
                    let current = cursor_screen_point();
                    let start = drag.pending_screen.take().unwrap_or(current);
                    drag.last_screen = Some(current);
                    let dx = current.x - start.x;
                    let dy = current.y - start.y;
                    if !window.is_fullscreen() && (dx != 0.0 || dy != 0.0) {
                        move_key_window_by(dx, dy);
                    }
                    return;
                }
                #[cfg(not(target_os = "macos"))]
                {
                    drag.last_position = Some(origin);
                }
            }

            if !drag.dragging {
                return;
            }

            #[cfg(target_os = "macos")]
            {
                // Screen coordinates stay stable while the window moves and
                // while GPUI replays the last drag event, so replays yield a
                // zero delta.
                let current = cursor_screen_point();
                let last = drag.last_screen.unwrap_or(current);
                drag.last_screen = Some(current);
                let dx = current.x - last.x;
                let dy = current.y - last.y;
                if !window.is_fullscreen() && (dx != 0.0 || dy != 0.0) {
                    move_key_window_by(dx, dy);
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                let Some(last) = drag.last_position else {
                    return;
                };
                let delta = event.position.relative_to(&last);
                drag.last_position = Some(event.position);
                if delta.x == px(0.0) && delta.y == px(0.0) {
                    return;
                }
                window.start_window_move();
                drag.reset();
            }
        });
        let state = self.state.clone();
        window.on_mouse_event(move |_: &MouseUpEvent, _phase, _window, _cx| {
            state.borrow_mut().reset();
        });
    }
}

/// Window-level mouse listener for card gestures so drag/resize tracking keeps
/// working when the pointer moves outside the originating card.
struct CardGestureTracker {
    entity: WeakEntity<ClusterDashboard>,
}

impl Element for CardGestureTracker {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = px(0.0).into();
        style.size.height = px(0.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        let entity = self.entity.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, _phase, _window, cx| {
            let entity = entity.clone();
            let _ = entity.update(cx, |this, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    if !matches!(this.card_gesture, CardGesture::None) {
                        this.finish_card_gesture(true, cx);
                    }
                } else {
                    this.on_card_mouse_move(event.position, cx);
                }
            });
        });
        let entity = self.entity.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, _phase, _window, cx| {
            if event.button != MouseButton::Left {
                return;
            }
            let entity = entity.clone();
            let _ = entity.update(cx, |this, cx| this.finish_card_gesture(true, cx));
        });
    }
}

struct SearchTextLayout {
    line: ShapedLine,
    bounds: Bounds<Pixels>,
    scroll_x: Pixels,
}

struct SearchTextElement {
    query: String,
    focused: bool,
    cursor: usize,
    selection: Option<(usize, usize)>,
    caret_visible: bool,
    layout_slot: Rc<RefCell<Option<SearchTextLayout>>>,
}

struct SearchTextPrepaint {
    line: ShapedLine,
    cursor_x: Pixels,
    selection_x: Option<(Pixels, Pixels)>,
    scroll_x: Pixels,
}

impl Element for SearchTextElement {
    type RequestLayoutState = ();
    type PrepaintState = SearchTextPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = px(SEARCH_LINE_HEIGHT).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let is_placeholder = self.query.is_empty();
        let text: SharedString = if is_placeholder {
            SEARCH_PLACEHOLDER.into()
        } else {
            self.query.clone().into()
        };
        let mut font = style.font();
        font.weight = if is_placeholder {
            FontWeight::NORMAL
        } else {
            FontWeight::MEDIUM
        };
        let color: Hsla = if is_placeholder {
            rgb(SEARCH_PLACEHOLDER_COLOR).into()
        } else {
            rgb(SEARCH_TEXT_COLOR).into()
        };
        let run = TextRun {
            len: text.len(),
            font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text, font_size, &[run], None);

        let cursor = clamp_char_boundary(&self.query, self.cursor);
        let cursor_x = if is_placeholder {
            px(0.0)
        } else {
            line.x_for_index(cursor)
        };
        let selection_x = if is_placeholder {
            None
        } else {
            self.selection.and_then(|(start, end)| {
                let start_x = line.x_for_index(start);
                let end_x = line.x_for_index(end);
                (end_x > start_x).then_some((start_x, end_x))
            })
        };

        let available = bounds.size.width;
        let max_scroll = (line.width() - available).max(px(0.0));
        let previous_scroll = self
            .layout_slot
            .borrow()
            .as_ref()
            .map_or(px(0.0), |layout| layout.scroll_x);
        let mut scroll_x = if is_placeholder {
            px(0.0)
        } else {
            previous_scroll.clamp(px(0.0), max_scroll)
        };
        if !is_placeholder {
            if cursor_x < scroll_x + px(0.5) {
                scroll_x = cursor_x.max(px(0.0));
            } else if cursor_x + px(2.0) > scroll_x + available {
                scroll_x = (cursor_x + px(2.0) - available).min(max_scroll);
            }
        }

        SearchTextPrepaint {
            line,
            cursor_x,
            selection_x,
            scroll_x,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let origin = point(bounds.origin.x - prepaint.scroll_x, bounds.origin.y);

        if let Some((start_x, end_x)) = prepaint.selection_x {
            window.paint_quad(fill(
                Bounds::from_corners(
                    point(origin.x + start_x, bounds.origin.y + px(0.5)),
                    point(
                        origin.x + end_x,
                        bounds.origin.y + bounds.size.height - px(0.5),
                    ),
                ),
                rgba(SEARCH_SELECTION_COLOR),
            ));
        }

        prepaint
            .line
            .paint(
                origin,
                bounds.size.height,
                TextAlign::Left,
                None,
                window,
                cx,
            )
            .ok();

        if self.focused && self.caret_visible && self.selection.is_none() {
            let cursor_x = origin.x + prepaint.cursor_x;
            window.paint_quad(fill(
                Bounds::from_corners(
                    point(cursor_x, bounds.origin.y + px(1.0)),
                    point(
                        cursor_x + px(1.5),
                        bounds.origin.y + bounds.size.height - px(1.0),
                    ),
                ),
                rgb(SEARCH_TEXT_COLOR),
            ));
        }

        *self.layout_slot.borrow_mut() = Some(SearchTextLayout {
            line: prepaint.line.clone(),
            bounds,
            scroll_x: prepaint.scroll_x,
        });
    }
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy)]
enum CaptionIcon {
    Minimize,
    Maximize,
    Restore,
    Close,
}

#[cfg(target_os = "windows")]
fn caption_icon(icon: CaptionIcon) -> impl IntoElement {
    canvas(
        move |_, _, _| {},
        move |bounds, _, window, _| {
            let ox = bounds.origin.x.as_f32();
            let oy = bounds.origin.y.as_f32();
            let scale = bounds.size.width.as_f32() / 12.0;
            let stroke = 1.1 * scale;
            let p = |x: f32, y: f32| point(px(ox + x * scale), px(oy + y * scale));
            let mut builder =
                PathBuilder::stroke(px(stroke)).with_style(PathStyle::Stroke(StrokeOptions {
                    line_width: stroke,
                    line_cap: LineCap::Butt,
                    line_join: LineJoin::Miter,
                    ..Default::default()
                }));
            match icon {
                CaptionIcon::Minimize => {
                    builder.move_to(p(1.0, 6.0));
                    builder.line_to(p(11.0, 6.0));
                }
                CaptionIcon::Maximize => {
                    builder.move_to(p(1.0, 1.0));
                    builder.line_to(p(11.0, 1.0));
                    builder.line_to(p(11.0, 11.0));
                    builder.line_to(p(1.0, 11.0));
                    builder.close();
                }
                CaptionIcon::Restore => {
                    // Front window (bottom-left).
                    builder.move_to(p(1.0, 4.5));
                    builder.line_to(p(1.0, 11.0));
                    builder.line_to(p(7.5, 11.0));
                    builder.line_to(p(7.5, 4.5));
                    builder.close();
                    // Back window bracket (top-right).
                    builder.move_to(p(4.5, 4.5));
                    builder.line_to(p(4.5, 1.0));
                    builder.line_to(p(11.0, 1.0));
                    builder.line_to(p(11.0, 7.5));
                    builder.line_to(p(7.5, 7.5));
                }
                CaptionIcon::Close => {
                    builder.move_to(p(1.0, 1.0));
                    builder.line_to(p(11.0, 11.0));
                    builder.move_to(p(11.0, 1.0));
                    builder.line_to(p(1.0, 11.0));
                }
            }
            if let Ok(path) = builder.build() {
                window.paint_path(path, rgb(0xE2E8F0));
            }
        },
    )
    .size(px(12.0))
    .flex_none()
}

#[cfg(target_os = "windows")]
fn caption_button(area: WindowControlArea, icon: CaptionIcon, is_close: bool) -> impl IntoElement {
    let id = match area {
        WindowControlArea::Min => "window-minimize",
        WindowControlArea::Max => "window-maximize",
        _ => "window-close",
    };
    // These buttons rely on Windows' native non-client hit testing
    // (`window_control_area`) so clicking, Snap Layouts, and maximize/restore
    // toggling are handled by the platform while GPUI paints the chrome.
    div()
        .id(id)
        .occlude()
        .window_control_area(area)
        .w(px(WINDOW_CAPTION_BUTTON_W))
        .h(px(TOP_BAR_H))
        .flex()
        .items_center()
        .justify_center()
        .when(is_close, |el| el.hover(|style| style.bg(rgb(0xC42B1C))))
        .when(!is_close, |el| el.hover(|style| style.bg(rgba(0xFFFFFF14))))
        .child(caption_icon(icon))
}

#[cfg(target_os = "windows")]
fn window_controls(maximized: bool) -> impl IntoElement {
    div()
        .absolute()
        .top(px(0.0))
        .right(px(0.0))
        .h(px(TOP_BAR_H))
        .flex()
        .items_center()
        .child(caption_button(
            WindowControlArea::Min,
            CaptionIcon::Minimize,
            false,
        ))
        .child(caption_button(
            WindowControlArea::Max,
            if maximized {
                CaptionIcon::Restore
            } else {
                CaptionIcon::Maximize
            },
            false,
        ))
        .child(caption_button(
            WindowControlArea::Close,
            CaptionIcon::Close,
            true,
        ))
}

/// Paints a smooth top-down scrim over scrolling content: nearly opaque behind
/// the top bar, then easing to fully clear toward the bottom.
fn paint_top_fade(window: &mut Window, bounds: Bounds<Pixels>) {
    const DARK_UNTIL: f32 = 36.0;
    const FADE_END: f32 = 68.0;
    const MAX_ALPHA: f32 = 0.96;

    let left = bounds.origin.x.as_f32();
    let top = bounds.origin.y.as_f32();
    let width = bounds.size.width.as_f32();
    let height = bounds.size.height.as_f32();

    let mut y = 0.0;
    while y < height {
        let alpha = if y <= DARK_UNTIL {
            MAX_ALPHA
        } else if y >= FADE_END {
            0.0
        } else {
            let t = (y - DARK_UNTIL) / (FADE_END - DARK_UNTIL);
            let smooth = t * t * (3.0 - 2.0 * t);
            MAX_ALPHA * (1.0 - smooth)
        };
        if alpha > 0.002 {
            window.paint_quad(fill(
                Bounds {
                    origin: point(px(left), px(top + y)),
                    size: size(px(width), px(1.0)),
                },
                rgb(0x000000).opacity(alpha),
            ));
        }
        y += 1.0;
    }
}

fn grid_columns(content_w: f32) -> usize {
    (((content_w + GRID_GAP) / (SERVICE_MIN_W + GRID_GAP)).floor() as usize).clamp(1, 4)
}

fn grid_column_threshold(columns: usize) -> f32 {
    columns as f32 * SERVICE_MIN_W + columns.saturating_sub(1) as f32 * GRID_GAP
}

/// Keeps the previous column count inside a dead-band around each breakpoint so
/// slow resizing (or small width jitter) does not rapidly flip card layouts.
fn stable_grid_columns(content_w: f32, previous: usize) -> usize {
    if previous == 0 {
        return grid_columns(content_w);
    }
    let mut columns = previous.clamp(1, 4);
    loop {
        if columns < 4 && content_w >= grid_column_threshold(columns + 1) + LAYOUT_HYSTERESIS {
            columns += 1;
            continue;
        }
        if columns > 1 && content_w < grid_column_threshold(columns) - LAYOUT_HYSTERESIS {
            columns -= 1;
            continue;
        }
        break;
    }
    columns
}

fn stable_summary_columns(content_w: f32, previous: usize) -> usize {
    if previous == 0 {
        return if content_w >= SUMMARY_FOUR_COLUMN_MIN_W {
            4
        } else {
            2
        };
    }
    if previous == 2 && content_w >= SUMMARY_FOUR_COLUMN_MIN_W + LAYOUT_HYSTERESIS {
        4
    } else if previous == 4 && content_w < SUMMARY_FOUR_COLUMN_MIN_W - LAYOUT_HYSTERESIS {
        2
    } else {
        previous
    }
}

/// Service cards are filtered by namespace and by service name only; other
/// fields (type, namespace, etc.) never participate in the text search.
fn service_matches_filters(
    service_name: &str,
    service_namespace: &str,
    selected_namespace: Option<&str>,
    query: &str,
) -> bool {
    let namespace_matches =
        selected_namespace.is_none_or(|namespace| namespace == service_namespace);
    let query = query.trim().to_lowercase();
    let name_matches = query.is_empty() || service_name.to_lowercase().contains(&query);
    namespace_matches && name_matches
}

fn grid_card_width(content_w: f32, columns: usize) -> f32 {
    let gaps = GRID_GAP * columns.saturating_sub(1) as f32;
    // Floor to whole pixels: fractional widths get rounded up during layout,
    // which can make `columns * card_w + gaps` exceed `content_w` by a fraction
    // of a pixel and wrap the final card onto the next row (leaving an empty
    // column on every row).
    ((content_w - gaps) / columns.max(1) as f32)
        .floor()
        .max(1.0)
}

/// `Wide` needs two columns; in a single-column window it renders (and packs)
/// like a compact card instead of showing half-width or overflowing.
fn effective_card_size(size: CardSize, columns: usize) -> CardSize {
    if columns < 2 && size == CardSize::Wide {
        CardSize::Compact
    } else {
        size
    }
}

/// Packs service cards onto a column grid with mixed spans. Cards are placed in
/// order at the first free slot that fits their span, which lets a Large card
/// occupy a 2x2 block while smaller cards fill the remaining slots beside it.
fn layout_cards(
    sizes: &[CardSize],
    columns: usize,
    cell_w: f32,
    gap: f32,
    row_h: f32,
) -> (Vec<CardSlot>, f32) {
    let cols = columns.max(1);
    let mut occupied: Vec<Vec<bool>> = Vec::new();
    let mut slots = Vec::with_capacity(sizes.len());
    let mut max_row = 0usize;

    for size in sizes {
        let size = effective_card_size(*size, cols);
        let col_span = size.columns().min(cols);
        let row_span = size.rows();

        let col;
        let mut row = 0usize;
        'search: loop {
            while occupied.len() < row + row_span {
                occupied.push(vec![false; cols]);
            }
            for candidate_col in 0..=cols - col_span {
                let free = (row..row + row_span)
                    .all(|r| (candidate_col..candidate_col + col_span).all(|c| !occupied[r][c]));
                if free {
                    col = candidate_col;
                    break 'search;
                }
            }
            row += 1;
        }
        for r in row..row + row_span {
            for c in col..col + col_span {
                occupied[r][c] = true;
            }
        }
        max_row = max_row.max(row + row_span);
        slots.push(CardSlot {
            left: col as f32 * (cell_w + gap),
            top: row as f32 * (row_h + gap),
            width: col_span as f32 * cell_w + (col_span - 1) as f32 * gap,
            height: row_span as f32 * row_h + (row_span - 1) as f32 * gap,
            size,
        });
    }

    let total_h = if slots.is_empty() {
        0.0
    } else {
        max_row as f32 * (row_h + gap) - gap
    };
    (slots, total_h)
}

/// Maps the pointer delta while dragging a card's bottom-right corner to the
/// nearest size preset relative to where the drag began.
fn resized_card_size(
    delta_w: f32,
    delta_h: f32,
    origin_w: f32,
    origin_h: f32,
    cell_w: f32,
    columns: usize,
) -> CardSize {
    let desired_w = origin_w + delta_w;
    let desired_h = origin_h + delta_h;
    let wants_two_rows = desired_h >= SERVICE_H * 1.5 + GRID_GAP * 0.5;
    let wants_two_cols = columns >= 2 && desired_w >= cell_w * 1.5 + GRID_GAP * 0.5;
    if wants_two_rows {
        CardSize::Large
    } else if wants_two_cols {
        CardSize::Wide
    } else {
        CardSize::Compact
    }
}

fn card_key(service: &ServiceBox) -> String {
    format!("{}/{}", service.namespace, service.name)
}

/// Full display order across every service: saved order first (restricted to
/// services that still exist), then unseen services in snapshot order.
fn full_card_order(services: &[ServiceBox], saved_order: &[String]) -> Vec<String> {
    let mut order: Vec<String> = Vec::new();
    for key in saved_order {
        if services.iter().any(|service| card_key(service) == *key) && !order.contains(key) {
            order.push(key.clone());
        }
    }
    for service in services {
        let key = card_key(service);
        if !order.contains(&key) {
            order.push(key);
        }
    }
    order
}

/// Moves `moved` so it sits immediately before `target` in the full order.
fn move_card_before(order: &mut Vec<String>, moved: &str, target: &str) -> bool {
    if moved == target {
        return false;
    }
    let Some(from) = order.iter().position(|key| key == moved) else {
        return false;
    };
    let Some(target_index) = order.iter().position(|key| key == target) else {
        return false;
    };
    let key = order.remove(from);
    let insert_at = if from < target_index {
        target_index - 1
    } else {
        target_index
    };
    order.insert(insert_at, key);
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum UsageSeverity {
    Normal,
    Warning,
    Critical,
}

fn usage_severity(fraction: f32) -> UsageSeverity {
    if fraction >= CRITICAL_THRESHOLD {
        UsageSeverity::Critical
    } else if fraction >= WARN_THRESHOLD {
        UsageSeverity::Warning
    } else {
        UsageSeverity::Normal
    }
}

/// Returns `(bar_accent, bar_light, percent_text)` for a metric at a severity.
fn severity_colors(
    severity: UsageSeverity,
    accent: Rgba,
    accent_light: Rgba,
) -> (Rgba, Rgba, Rgba) {
    match severity {
        UsageSeverity::Normal => (accent, accent_light, accent),
        UsageSeverity::Warning => (
            rgb(WARN_COLOR),
            rgb(WARN_COLOR_LIGHT),
            rgb(WARN_COLOR_LIGHT),
        ),
        UsageSeverity::Critical => (
            rgb(CRITICAL_COLOR),
            rgb(CRITICAL_COLOR_LIGHT),
            rgb(0xFECDD3),
        ),
    }
}

fn stat_card(
    width: f32,
    label: &'static str,
    value: String,
    suffix: String,
    percent: Option<String>,
    subtitle: String,
    bar: Option<(f32, Rgba, Rgba)>,
) -> impl IntoElement {
    let inner_w = (width - 32.0).max(1.0);
    let mut top = div()
        .h(px(18.0))
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_size(px(10.0))
                .line_height(px(12.0))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(0x7C8BA5))
                .child(label),
        );

    if let (Some(percent), Some((_, accent, _))) = (&percent, &bar) {
        top = top.child(
            div()
                .px(px(7.0))
                .py(px(2.0))
                .rounded_full()
                .bg(accent.opacity(0.14))
                .border_1()
                .border_color(accent.opacity(0.24))
                .child(
                    div()
                        .font_family("Menlo")
                        .text_size(px(9.5))
                        .line_height(px(11.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(*accent)
                        .child(percent.clone()),
                ),
        );
    }

    let bottom = if let Some((fraction, accent, accent_light)) = bar {
        let fill_width = if fraction > 0.0 {
            (fraction.clamp(0.0, 1.0) * inner_w).max(4.0).min(inner_w)
        } else {
            0.0
        };
        div().h(px(14.0)).w_full().flex().items_center().child(
            div()
                .h(px(5.0))
                .w_full()
                .rounded_full()
                .bg(rgba(0xFFFFFF0F))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(px(fill_width))
                        .rounded_full()
                        .bg(linear_gradient(
                            90.,
                            linear_color_stop(accent, 0.0),
                            linear_color_stop(accent_light, 1.0),
                        )),
                ),
        )
    } else {
        div().h(px(14.0)).w_full().flex().items_center().child(
            div()
                .text_size(px(10.5))
                .line_height(px(13.0))
                .text_color(rgb(0x64748B))
                .child(subtitle),
        )
    };

    div()
        .w(px(width))
        .h(px(SUMMARY_H))
        .flex()
        .flex_col()
        .justify_between()
        .px(px(16.0))
        .py(px(12.0))
        .rounded(px(14.0))
        .bg(linear_gradient(
            180.,
            linear_color_stop(rgba(0xFFFFFF0B), 0.0),
            linear_color_stop(rgba(0xFFFFFF03), 1.0),
        ))
        .border_1()
        .border_color(rgba(0xFFFFFF0F))
        .child(top)
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(7.0))
                .child(
                    div()
                        .text_size(px(26.0))
                        .line_height(px(30.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(0xF8FAFC))
                        .child(value),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(15.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(0x7C8BA5))
                        .child(suffix),
                ),
        )
        .child(bottom)
}

fn headroom_card(
    width: f32,
    cpu_free_cores: Option<f64>,
    memory_free_bytes: Option<f64>,
    requested_cpu_cores: Option<f64>,
    requested_memory_bytes: Option<f64>,
) -> impl IntoElement {
    let cpu_text = cpu_free_cores
        .map(format_cpu_cores)
        .unwrap_or_else(|| "—".to_string());
    let memory_text = memory_free_bytes
        .map(format_memory_used)
        .unwrap_or_else(|| "—".to_string());
    let subtitle = match (requested_cpu_cores, requested_memory_bytes) {
        (Some(cpu), Some(memory)) => format!(
            "requests {} · {}",
            format_cpu_cores(cpu),
            format_memory_used(memory)
        ),
        _ => "loading cluster…".to_string(),
    };

    div()
        .w(px(width))
        .h(px(SUMMARY_H))
        .flex()
        .flex_col()
        .justify_between()
        .px(px(16.0))
        .py(px(12.0))
        .rounded(px(14.0))
        .bg(linear_gradient(
            180.,
            linear_color_stop(rgba(0xFFFFFF0B), 0.0),
            linear_color_stop(rgba(0xFFFFFF03), 1.0),
        ))
        .border_1()
        .border_color(rgba(0xFFFFFF0F))
        .child(
            div().h(px(18.0)).flex().items_center().child(
                div()
                    .text_size(px(10.0))
                    .line_height(px(12.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0x7C8BA5))
                    .child("SCALE HEADROOM"),
            ),
        )
        .child(
            div()
                .h(px(30.0))
                .flex()
                .items_center()
                .gap(px(14.0))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(px(8.5))
                                .line_height(px(10.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(0x7C8BA5))
                                .child("CPU FREE"),
                        )
                        .child(
                            div()
                                .text_size(px(18.0))
                                .line_height(px(20.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0xF8FAFC))
                                .child(cpu_text),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(px(8.5))
                                .line_height(px(10.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(0x7C8BA5))
                                .child("MEM FREE"),
                        )
                        .child(
                            div()
                                .text_size(px(18.0))
                                .line_height(px(20.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0xF8FAFC))
                                .child(memory_text),
                        ),
                ),
        )
        .child(
            div().h(px(14.0)).w_full().flex().items_center().child(
                div()
                    .text_size(px(10.5))
                    .line_height(px(13.0))
                    .text_color(rgb(0x64748B))
                    .child(subtitle),
            ),
        )
}

struct MetricLine {
    used_text: String,
    total_text: String,
    percent_text: String,
    bar_width: f32,
    marker_left: Option<f32>,
    has_limit: bool,
    fraction: f32,
}

fn metric_line(
    used_value: f64,
    limit: Option<f64>,
    request: Option<f64>,
    has_workloads: bool,
    inner_w: f32,
    format_used: impl Fn(f64) -> String,
    format_limit: impl Fn(f64) -> String,
) -> MetricLine {
    if !has_workloads {
        return MetricLine {
            used_text: "—".to_string(),
            total_text: "no matching pods".to_string(),
            percent_text: "—".to_string(),
            bar_width: 0.0,
            marker_left: None,
            has_limit: false,
            fraction: 0.0,
        };
    }

    let used_text = format_used(used_value);
    if let Some(limit) = limit {
        let ratio = if limit > 0.0 { used_value / limit } else { 0.0 };
        let fraction = ratio.clamp(0.0, 1.0) as f32;
        let bar_width = if fraction > 0.0 {
            (fraction * inner_w).max(4.0).min(inner_w)
        } else {
            0.0
        };
        let marker_left = request.and_then(|request| {
            (limit > 0.0)
                .then(|| ((request / limit).clamp(0.0, 1.0) as f32 * inner_w - 0.75).max(0.0))
        });
        MetricLine {
            used_text,
            total_text: format!("/ {}", format_limit(limit)),
            percent_text: format_percent(ratio as f32),
            bar_width,
            marker_left,
            has_limit: true,
            fraction,
        }
    } else {
        let total_text = match request {
            Some(request) => format!("/ no limit · req {}", format_used(request)),
            None => "/ no limit".to_string(),
        };
        MetricLine {
            used_text,
            total_text,
            percent_text: "—".to_string(),
            bar_width: 0.0,
            marker_left: None,
            has_limit: false,
            fraction: 0.0,
        }
    }
}

fn metric_bar(
    bar_width: f32,
    marker_left: Option<f32>,
    track_color: Rgba,
    accent: Rgba,
    accent_light: Rgba,
    bar_height: f32,
) -> impl IntoElement {
    div()
        .h(px(bar_height))
        .w_full()
        .relative()
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .h(px(bar_height))
                .w_full()
                .rounded_full()
                .bg(track_color)
                .overflow_hidden()
                .child(div().h_full().w(px(bar_width.max(0.0))).rounded_full().bg(
                    linear_gradient(
                        90.,
                        linear_color_stop(accent, 0.0),
                        linear_color_stop(accent_light, 1.0),
                    ),
                )),
        )
        .when_some(marker_left, |track, left| {
            track.child(
                div()
                    .absolute()
                    .top(px(-2.0))
                    .left(px(left))
                    .w(px(1.5))
                    .h(px(bar_height + 4.0))
                    .rounded_full()
                    .bg(rgba(0xFFFFFF80)),
            )
        })
}

fn compact_metric_row(
    label: &'static str,
    line: MetricLine,
    accent: Rgba,
    accent_light: Rgba,
) -> impl IntoElement {
    let MetricLine {
        used_text,
        total_text,
        percent_text,
        bar_width,
        marker_left,
        has_limit,
        fraction,
    } = line;
    let severity = if has_limit {
        usage_severity(fraction)
    } else {
        UsageSeverity::Normal
    };
    let (bar_accent, bar_light, severity_percent) = severity_colors(severity, accent, accent_light);
    let percent_color = if has_limit {
        severity_percent
    } else {
        rgb(0x64748B)
    };
    let track_color = if has_limit {
        rgba(0xFFFFFF0F)
    } else {
        rgba(0xFFFFFF0A)
    };
    let mut pill = div()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .child(
            div()
                .font_family("Menlo")
                .text_size(px(9.5))
                .line_height(px(12.0))
                .font_weight(FontWeight::BOLD)
                .text_color(percent_color)
                .child(percent_text),
        );
    if has_limit {
        pill = pill
            .px(px(5.0))
            .py(px(1.0))
            .bg(bar_accent.opacity(0.14))
            .border_1()
            .border_color(bar_accent.opacity(0.24));
    }

    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .h(px(15.0))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(9.5))
                        .line_height(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(0x7C8BA5))
                        .child(label),
                )
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(5.0))
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_size(px(11.5))
                                .line_height(px(14.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(0xE8EEF8))
                                .child(used_text),
                        )
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_size(px(10.5))
                                .line_height(px(14.0))
                                .text_color(rgb(0x7C8BA5))
                                .child(total_text),
                        )
                        .child(div().w(px(48.0)).flex().justify_end().child(pill)),
                ),
        )
        .child(metric_bar(
            bar_width,
            marker_left,
            track_color,
            bar_accent,
            bar_light,
            6.0,
        ))
}

fn focus_metric_panel(
    label: &'static str,
    line: MetricLine,
    accent: Rgba,
    accent_light: Rgba,
    request_text: String,
) -> impl IntoElement {
    let MetricLine {
        used_text,
        total_text,
        percent_text,
        bar_width,
        marker_left,
        has_limit,
        fraction,
    } = line;
    let severity = if has_limit {
        usage_severity(fraction)
    } else {
        UsageSeverity::Normal
    };
    let (bar_accent, bar_light, severity_percent) = severity_colors(severity, accent, accent_light);
    let percent_color = if has_limit {
        severity_percent
    } else {
        rgb(0x64748B)
    };
    let pill_accent = if has_limit { bar_accent } else { rgb(0x64748B) };
    let track_color = if has_limit {
        rgba(0xFFFFFF12)
    } else {
        rgba(0xFFFFFF0A)
    };
    let mut pill = div()
        .flex_none()
        .px(px(6.0))
        .py(px(1.0))
        .rounded_full()
        .bg(pill_accent.opacity(0.15))
        .border_1()
        .border_color(pill_accent.opacity(0.28))
        .child(
            div()
                .font_family("Menlo")
                .text_size(px(10.0))
                .line_height(px(12.0))
                .font_weight(FontWeight::BOLD)
                .text_color(percent_color)
                .child(percent_text),
        );
    if !has_limit {
        pill = pill.bg(rgba(0xFFFFFF0A)).border_color(rgba(0xFFFFFF10));
    }

    div()
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .justify_between()
        .px(px(FOCUS_PANEL_PAD))
        .py(px(8.0))
        .rounded(px(12.0))
        .bg(rgba(0xFFFFFF06))
        .border_1()
        .border_color(rgba(0xFFFFFF0E))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .items_baseline()
                        .gap(px(7.0))
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(9.5))
                                .line_height(px(12.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(0x8A98B0))
                                .child(label),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(9.5))
                                .line_height(px(12.0))
                                .text_color(rgb(0x64748B))
                                .child(request_text),
                        ),
                )
                .child(pill),
        )
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(6.0))
                .overflow_hidden()
                .child(
                    div()
                        .flex_none()
                        .font_family("Menlo")
                        .text_size(px(17.0))
                        .line_height(px(20.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(0xF8FAFC))
                        .child(used_text),
                )
                .child(
                    div()
                        .truncate()
                        .font_family("Menlo")
                        .text_size(px(11.0))
                        .line_height(px(14.0))
                        .text_color(rgb(0x7C8BA5))
                        .child(total_text),
                ),
        )
        .child(metric_bar(
            bar_width,
            marker_left,
            track_color,
            bar_accent,
            bar_light,
            7.0,
        ))
}

fn focus_footer(pod_keys: &[String]) -> impl IntoElement {
    let mut footer = div()
        .h(px(20.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .overflow_hidden()
        .child(
            div()
                .flex_none()
                .text_size(px(8.5))
                .line_height(px(11.0))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(0x64748B))
                .child("PODS"),
        );
    if pod_keys.is_empty() {
        footer = footer.child(
            div()
                .text_size(px(10.0))
                .line_height(px(13.0))
                .text_color(rgb(0x64748B))
                .child("no matching pods"),
        );
    } else {
        for key in pod_keys.iter().take(3) {
            let name = key
                .split_once('/')
                .map(|(_, name)| name)
                .unwrap_or(key.as_str());
            footer = footer.child(
                div()
                    .flex_none()
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(5.0))
                    .bg(rgba(0xFFFFFF0B))
                    .border_1()
                    .border_color(rgba(0xFFFFFF0F))
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_size(px(9.0))
                            .line_height(px(11.0))
                            .text_color(rgb(0xA8B4C8))
                            .child(name.to_string()),
                    ),
            );
        }
        if pod_keys.len() > 3 {
            footer = footer.child(
                div()
                    .flex_none()
                    .font_family("Menlo")
                    .text_size(px(9.0))
                    .line_height(px(11.0))
                    .text_color(rgb(0x64748B))
                    .child(format!("+{}", pod_keys.len() - 3)),
            );
        }
    }
    footer
}

fn card_header(namespace: String, service_type: String, namespace_tint: Rgba) -> impl IntoElement {
    div()
        .h(px(13.0))
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(div().size(px(6.0)).rounded_full().bg(namespace_tint))
                .child(
                    div()
                        .font_family("Menlo")
                        .text_size(px(9.5))
                        .line_height(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(namespace_tint)
                        .child(namespace),
                ),
        )
        .child(
            div()
                .text_size(px(8.5))
                .line_height(px(11.0))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(0x64748B))
                .child(service_type.to_uppercase()),
        )
}

fn size_glyph(size: CardSize, color: Rgba) -> impl IntoElement {
    let (inner_w, inner_h) = match size {
        CardSize::Compact => (5.0, 5.0),
        CardSize::Wide => (9.0, 5.0),
        CardSize::Large => (9.0, 8.0),
    };
    div()
        .relative()
        .w(px(11.0))
        .h(px(10.0))
        .rounded(px(2.0))
        .border_1()
        .border_color(color.opacity(0.5))
        .child(
            div()
                .absolute()
                .left(px(0.5))
                .bottom(px(0.5))
                .w(px(inner_w))
                .h(px(inner_h))
                .rounded(px(1.0))
                .bg(color),
        )
}

fn card_size_button(
    key: String,
    target: CardSize,
    active: bool,
    cx: &mut Context<ClusterDashboard>,
) -> Stateful<Div> {
    let key_for_click = key.clone();
    let id = SharedString::from(format!("size-{key}-{}", target.as_str()));
    let mut button = div()
        .id(id)
        .size(px(16.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .cursor_pointer()
        .hover(|style| style.bg(rgba(0xFFFFFF24)))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            this.set_card_size(&key_for_click, target, cx);
        }));
    if active {
        button = button.bg(rgba(0xFFFFFF1F));
    }
    button.child(size_glyph(
        target,
        if active { rgb(0xF5F7FA) } else { rgb(0x94A3B8) },
    ))
}

fn grip_icon(color: Rgba) -> impl IntoElement {
    let dot = || div().size(px(2.0)).rounded_full().bg(color);
    let column = || {
        div()
            .flex()
            .flex_col()
            .gap(px(1.5))
            .child(dot())
            .child(dot())
            .child(dot())
    };
    div().flex().gap(px(1.5)).child(column()).child(column())
}

fn resize_grip(color: Rgba) -> impl IntoElement {
    canvas(
        move |_, _, _| {},
        move |bounds, _, window, _| {
            let ox = bounds.origin.x.as_f32();
            let oy = bounds.origin.y.as_f32();
            let w = bounds.size.width.as_f32();
            let h = bounds.size.height.as_f32();
            let stroke = 1.2;
            let mut builder =
                PathBuilder::stroke(px(stroke)).with_style(PathStyle::Stroke(StrokeOptions {
                    line_width: stroke,
                    line_cap: LineCap::Round,
                    ..Default::default()
                }));
            builder.move_to(point(px(ox + w * 0.4), px(oy + h)));
            builder.line_to(point(px(ox + w), px(oy + h * 0.4)));
            builder.move_to(point(px(ox + w * 0.68), px(oy + h)));
            builder.line_to(point(px(ox + w), px(oy + h * 0.68)));
            if let Ok(path) = builder.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(11.0))
}

fn service_card(
    service: ServiceBox,
    key: String,
    configured_size: CardSize,
    slot: CardSlot,
    hovered: bool,
    dragging: bool,
    is_drop_target: bool,
    layout_locked: bool,
    cx: &mut Context<ClusterDashboard>,
) -> Stateful<Div> {
    let width = slot.width;
    let height = slot.height;
    let size = slot.size;
    let ServiceBox {
        namespace,
        name,
        service_type,
        pod_keys,
        cpu_used_cores,
        memory_used_bytes,
        cpu_limit_cores,
        memory_limit_bytes,
        cpu_request_cores,
        memory_request_bytes,
    } = service;

    let namespace_tint = namespace_color(&namespace);
    let pod_count = pod_keys.len();
    let has_workloads = pod_count > 0;
    let pod_label = format!(
        "{pod_count} {}",
        if pod_count == 1 { "pod" } else { "pods" }
    );

    let (inner_w, wide_left_w) = match size {
        CardSize::Compact => ((width - 32.0).max(1.0), 0.0),
        CardSize::Wide => {
            let left = (width * WIDE_IDENTITY_FRACTION).clamp(120.0, 220.0);
            let right = (width - 32.0 - left - WIDE_COLUMN_GAP).max(1.0);
            (right, left)
        }
        CardSize::Large => {
            // CPU and MEM panels stack vertically at full card width, so each
            // metric bar gets the entire inner width.
            let inner = (width - 2.0 * FOCUS_PAD_X - 2.0 * FOCUS_PANEL_PAD).max(1.0);
            (inner, 0.0)
        }
    };

    let cpu_line = metric_line(
        cpu_used_cores,
        cpu_limit_cores,
        cpu_request_cores,
        has_workloads,
        inner_w,
        format_cpu_used,
        format_cpu_limit,
    );
    let memory_line = metric_line(
        memory_used_bytes,
        memory_limit_bytes,
        memory_request_bytes,
        has_workloads,
        inner_w,
        format_memory_used,
        format_memory_total,
    );

    let cpu_request_text = if !has_workloads {
        "no matching pods".to_string()
    } else {
        match cpu_request_cores {
            Some(request) => format!("request {}", format_cpu_limit(request)),
            None => "no request set".to_string(),
        }
    };
    let memory_request_text = if !has_workloads {
        "no matching pods".to_string()
    } else {
        match memory_request_bytes {
            Some(request) => format!("request {}", format_memory_total(request)),
            None => "no request set".to_string(),
        }
    };

    let cpu_severity = if cpu_line.has_limit {
        usage_severity(cpu_line.fraction)
    } else {
        UsageSeverity::Normal
    };
    let memory_severity = if memory_line.has_limit {
        usage_severity(memory_line.fraction)
    } else {
        UsageSeverity::Normal
    };
    let overall_severity = cpu_severity.max(memory_severity);

    let normal_border = match overall_severity {
        UsageSeverity::Critical => rgb(CRITICAL_COLOR).opacity(0.42),
        UsageSeverity::Warning => rgb(WARN_COLOR).opacity(0.30),
        UsageSeverity::Normal if size == CardSize::Large => rgba(0xFFFFFF1F),
        UsageSeverity::Normal => rgba(0xFFFFFF0F),
    };
    let border_color = if is_drop_target {
        rgb(DROP_TARGET_COLOR).opacity(0.85)
    } else if dragging {
        rgba(0xFFFFFF30)
    } else {
        normal_border
    };
    let mut shadows: Vec<BoxShadow> = Vec::new();
    if is_drop_target {
        shadows.push(
            BoxShadow::new(
                px(0.0),
                px(0.0),
                rgb(DROP_TARGET_COLOR).opacity(0.30).into(),
            )
            .blur_radius(px(22.0)),
        );
    } else if overall_severity == UsageSeverity::Critical {
        shadows.push(
            BoxShadow::new(px(0.0), px(0.0), rgb(CRITICAL_COLOR).opacity(0.16).into())
                .blur_radius(px(20.0)),
        );
    } else if size == CardSize::Large {
        shadows
            .push(BoxShadow::new(px(0.0), px(12.0), rgba(0x00000080).into()).blur_radius(px(28.0)));
    }

    let pod_pill = |large: bool| {
        div()
            .flex_none()
            .px(px(if large { 9.0 } else { 7.0 }))
            .py(px(if large { 3.0 } else { 2.0 }))
            .rounded_full()
            .bg(rgba(0xFFFFFF08))
            .border_1()
            .border_color(rgba(0xFFFFFF0D))
            .child(
                div()
                    .font_family("Menlo")
                    .text_size(px(if large { 10.5 } else { 9.5 }))
                    .line_height(px(if large { 13.0 } else { 11.0 }))
                    .text_color(rgb(0x94A3B8))
                    .child(pod_label.clone()),
            )
    };

    let mut content = div().size_full().flex().flex_col();
    match size {
        CardSize::Compact => {
            content = content
                .px(px(16.0))
                .py(px(12.0))
                .child(card_header(
                    namespace.clone(),
                    service_type.clone(),
                    namespace_tint,
                ))
                .child(
                    div()
                        .h(px(22.0))
                        .mt(px(2.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div().flex_1().overflow_hidden().child(
                                div()
                                    .truncate()
                                    .text_size(px(15.0))
                                    .line_height(px(20.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(0xF8FAFC))
                                    .child(name.clone()),
                            ),
                        )
                        .child(pod_pill(false)),
                )
                .child(div().h(px(7.0)))
                .child(compact_metric_row(
                    "CPU",
                    cpu_line,
                    rgb(CPU_COLOR),
                    rgb(CPU_COLOR_LIGHT),
                ))
                .child(div().h(px(6.0)))
                .child(compact_metric_row(
                    "MEM",
                    memory_line,
                    rgb(MEM_COLOR),
                    rgb(MEM_COLOR_LIGHT),
                ));
        }
        CardSize::Wide => {
            content = content
                .px(px(16.0))
                .py(px(13.0))
                .child(card_header(
                    namespace.clone(),
                    service_type.clone(),
                    namespace_tint,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .flex()
                        .items_center()
                        .gap(px(WIDE_COLUMN_GAP))
                        .child(
                            div()
                                .w(px(wide_left_w))
                                .flex_none()
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(18.0))
                                        .line_height(px(22.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(0xF8FAFC))
                                        .child(name.clone()),
                                )
                                .child(pod_pill(false)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .justify_center()
                                .gap(px(8.0))
                                .child(compact_metric_row(
                                    "CPU",
                                    cpu_line,
                                    rgb(CPU_COLOR),
                                    rgb(CPU_COLOR_LIGHT),
                                ))
                                .child(compact_metric_row(
                                    "MEM",
                                    memory_line,
                                    rgb(MEM_COLOR),
                                    rgb(MEM_COLOR_LIGHT),
                                )),
                        ),
                );
        }
        CardSize::Large => {
            content = content
                .px(px(FOCUS_PAD_X))
                .py(px(FOCUS_PAD_Y))
                .child(card_header(
                    namespace.clone(),
                    service_type.clone(),
                    namespace_tint,
                ))
                .child(
                    div()
                        .h(px(30.0))
                        .mt(px(2.0))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div().flex_1().overflow_hidden().child(
                                div()
                                    .truncate()
                                    .text_size(px(21.0))
                                    .line_height(px(26.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(0xF8FAFC))
                                    .child(name.clone()),
                            ),
                        )
                        .child(pod_pill(true)),
                )
                .child(div().h(px(10.0)))
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(FOCUS_PANEL_GAP))
                        .child(focus_metric_panel(
                            "CPU",
                            cpu_line,
                            rgb(CPU_COLOR),
                            rgb(CPU_COLOR_LIGHT),
                            cpu_request_text,
                        ))
                        .child(focus_metric_panel(
                            "MEM",
                            memory_line,
                            rgb(MEM_COLOR),
                            rgb(MEM_COLOR_LIGHT),
                            memory_request_text,
                        )),
                )
                .child(div().h(px(8.0)))
                .child(focus_footer(&pod_keys));
        }
    }

    let hover_key = key.clone();
    let drag_key = key.clone();
    let resize_key = key.clone();
    let log_namespace = namespace.clone();
    let log_service = name.clone();
    let log_pods = pod_keys.clone();
    let mut root = div()
        .id(SharedString::from(format!("card-{key}")))
        .relative()
        .overflow_hidden()
        .w(px(width))
        .h(px(height))
        .rounded(px(16.0))
        .bg(linear_gradient(
            180.,
            linear_color_stop(rgba(0xFFFFFF0B), 0.0),
            linear_color_stop(rgba(0xFFFFFF03), 1.0),
        ))
        .border_1()
        .border_color(border_color)
        .shadow(shadows)
        .opacity(if dragging { 0.55 } else { 1.0 })
        .cursor(if layout_locked {
            CursorStyle::PointingHand
        } else if dragging {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::OpenHand
        })
        .hover(|style| {
            style.bg(linear_gradient(
                180.,
                linear_color_stop(rgba(0xFFFFFF14), 0.0),
                linear_color_stop(rgba(0xFFFFFF06), 1.0),
            ))
        })
        .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
            if layout_locked {
                return;
            }
            let changed = if *hovered {
                if this.hovered_card.as_deref() == Some(hover_key.as_str()) {
                    false
                } else {
                    this.hovered_card = Some(hover_key.clone());
                    true
                }
            } else if this.hovered_card.as_deref() == Some(hover_key.as_str()) {
                this.hovered_card = None;
                true
            } else {
                false
            };
            if changed {
                cx.notify();
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                if this.config.borrow().layout_locked() {
                    return;
                }
                if event.click_count >= 2 {
                    this.toggle_card_focus(&drag_key, cx);
                    cx.stop_propagation();
                    return;
                }
                this.begin_card_drag(&drag_key, event.position, cx);
            }),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            if this.config.borrow().layout_locked() {
                this.open_logs_window(&log_namespace, &log_service, &log_pods, cx);
            }
        }))
        .child(content);

    if !layout_locked && !dragging {
        let mut overlay = div()
            .absolute()
            .top(px(6.0))
            .right(px(6.0))
            .flex()
            .items_center()
            .gap(px(1.0))
            .p(px(2.0))
            .rounded(px(8.0))
            .bg(rgba(0x05070CF5))
            .border_1()
            .border_color(rgba(0xFFFFFF1F))
            .shadow(vec![
                BoxShadow::new(px(0.0), px(4.0), rgba(0x00000080).into()).blur_radius(px(10.0)),
            ]);
        for target in [CardSize::Compact, CardSize::Wide, CardSize::Large] {
            overlay = overlay.child(card_size_button(
                key.clone(),
                target,
                configured_size == target,
                cx,
            ));
        }
        overlay = overlay.child(
            div()
                .size(px(16.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor(CursorStyle::OpenHand)
                .child(grip_icon(rgb(0x94A3B8))),
        );
        root = root.child(overlay);
    }

    if !layout_locked {
        root = root.child(
            div()
                .id(SharedString::from(format!("resize-{key}")))
                .absolute()
                .bottom(px(1.0))
                .right(px(1.0))
                .size(px(18.0))
                .flex()
                .items_end()
                .justify_end()
                .cursor(CursorStyle::ResizeUpLeftDownRight)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let content_w =
                            (window.viewport_size().width.as_f32() - 2.0 * PAGE_PAD_X).max(1.0);
                        let cell_w = grid_card_width(content_w, this.grid_columns.max(1));
                        this.begin_card_resize(&resize_key, event.position, cell_w, cx);
                    }),
                )
                .child(resize_grip(if hovered || size == CardSize::Large {
                    rgba(0x94A3B8)
                } else {
                    rgba(0x4B5B73)
                })),
        );
    }

    root
}

fn skeleton_card(width: f32) -> impl IntoElement {
    div()
        .w(px(width))
        .h(px(SERVICE_H))
        .flex()
        .flex_col()
        .px(px(16.0))
        .py(px(13.0))
        .rounded(px(16.0))
        .bg(linear_gradient(
            180.,
            linear_color_stop(rgba(0xFFFFFF0B), 0.0),
            linear_color_stop(rgba(0xFFFFFF03), 1.0),
        ))
        .border_1()
        .border_color(rgba(0xFFFFFF0F))
        .opacity(0.72)
        .child(
            div()
                .h(px(13.0))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .h(px(8.0))
                        .w(px(78.0))
                        .rounded_full()
                        .bg(rgba(0xFFFFFF12)),
                )
                .child(
                    div()
                        .h(px(8.0))
                        .w(px(56.0))
                        .rounded_full()
                        .bg(rgba(0xFFFFFF0A)),
                ),
        )
        .child(
            div()
                .mt(px(9.0))
                .h(px(16.0))
                .w(px(156.0))
                .rounded(px(5.0))
                .bg(rgba(0xFFFFFF14)),
        )
        .child(
            div()
                .mt(px(14.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .h(px(8.0))
                        .flex()
                        .justify_between()
                        .child(
                            div()
                                .h(px(8.0))
                                .w(px(28.0))
                                .rounded_full()
                                .bg(rgba(0xFFFFFF0C)),
                        )
                        .child(
                            div()
                                .h(px(8.0))
                                .w(px(118.0))
                                .rounded_full()
                                .bg(rgba(0xFFFFFF0C)),
                        ),
                )
                .child(
                    div()
                        .h(px(6.0))
                        .w_full()
                        .rounded_full()
                        .bg(rgba(0xFFFFFF0A)),
                ),
        )
        .child(
            div()
                .mt(px(10.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .h(px(8.0))
                        .flex()
                        .justify_between()
                        .child(
                            div()
                                .h(px(8.0))
                                .w(px(30.0))
                                .rounded_full()
                                .bg(rgba(0xFFFFFF0C)),
                        )
                        .child(
                            div()
                                .h(px(8.0))
                                .w(px(132.0))
                                .rounded_full()
                                .bg(rgba(0xFFFFFF0C)),
                        ),
                )
                .child(
                    div()
                        .h(px(6.0))
                        .w_full()
                        .rounded_full()
                        .bg(rgba(0xFFFFFF0A)),
                ),
        )
}

fn error_panel(message: String) -> impl IntoElement {
    div()
        .w_full()
        .h(px(260.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .rounded(px(18.0))
        .bg(linear_gradient(
            180.,
            linear_color_stop(rgba(0x1A1019D9), 0.0),
            linear_color_stop(rgba(0x0B0E18D9), 1.0),
        ))
        .border_1()
        .border_color(rgb(0xFB7185).opacity(0.25))
        .child(
            div()
                .size(px(40.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgb(0xFB7185).opacity(0.14))
                .border_1()
                .border_color(rgb(0xFB7185).opacity(0.30))
                .child(
                    div()
                        .text_size(px(20.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(0xFDA4AF))
                        .child("!"),
                ),
        )
        .child(
            div()
                .text_size(px(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(0xF8FAFC))
                .child("Could not load cluster data"),
        )
        .child(
            div()
                .w(px(680.0))
                .text_center()
                .text_size(px(12.0))
                .line_height(px(18.0))
                .text_color(rgb(0xFDA4AF))
                .child(message),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(rgb(0x7C8BA5))
                .child(format!(
                    "Check your kubectl context and cluster connectivity. Retrying every {}s.",
                    REFRESH_INTERVAL.as_secs()
                )),
        )
}

// ---------------------------------------------------------------------------
// Render
// ---------------------------------------------------------------------------

impl Render for ClusterDashboard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let viewport_w = viewport.width.as_f32();
        let content_w = (viewport_w - 2.0 * PAGE_PAD_X).max(1.0);
        let columns = stable_grid_columns(content_w, self.grid_columns);
        self.grid_columns = columns;
        let card_w = grid_card_width(content_w, columns);
        let summary_cols = stable_summary_columns(content_w, self.summary_columns);
        self.summary_columns = summary_cols;
        // Floor to whole pixels so subpixel rounding can never push the last
        // wrapped column onto a new row.
        let summary_card_w =
            ((content_w - SUMMARY_GAP * (summary_cols - 1) as f32) / summary_cols as f32).floor();

        let filter = self.filter.clone();
        let layout_locked = self.config.borrow().layout_locked();
        let snapshot = self.snapshot.as_ref();
        // Hide transient first-poll failures (e.g. while kubectl starts) for a
        // short grace period instead of flashing the full error panel.
        let error_for_display = self
            .error
            .clone()
            .filter(|_| snapshot.is_some() || self.started_at.elapsed() >= STARTUP_ERROR_GRACE);

        // --- Header copy ------------------------------------------------------
        let (context_label, subtitle, subtitle_color) = match snapshot {
            Some(snap) => {
                let (subtitle, color) = if let Some(error) = &error_for_display {
                    (
                        format!(
                            "Refresh failed · {} · retrying in {}s",
                            truncate_text(error, 72),
                            REFRESH_INTERVAL.as_secs()
                        ),
                        rgb(0xFDA4AF),
                    )
                } else if let Some(then) = self.last_updated {
                    (
                        format!(
                            "Service resources from metrics-server · updated {}",
                            ago_text(Instant::now(), then)
                        ),
                        rgb(0x8291A9),
                    )
                } else {
                    ("Connected · fetching metrics…".to_string(), rgb(0x8291A9))
                };
                (snap.context.clone(), subtitle, color)
            }
            None => {
                if let Some(error) = &error_for_display {
                    (
                        "disconnected".to_string(),
                        format!("kubectl error · {}", truncate_text(error, 86)),
                        rgb(0xFDA4AF),
                    )
                } else {
                    (
                        "connecting…".to_string(),
                        "Connecting to Kubernetes via kubectl…".to_string(),
                        rgb(0x8291A9),
                    )
                }
            }
        };

        // --- Namespace menu trigger --------------------------------------------
        let mut trigger_overlay: Option<Div> = None;
        let mut menu_options: Option<Vec<(Option<String>, String, usize)>> = None;
        if let Some(snap) = snapshot {
            let mut options: Vec<(Option<String>, String, usize)> =
                vec![(None, "All".to_string(), snap.services.len())];
            for (namespace, count) in snap.namespaces() {
                options.push((Some(namespace.clone()), namespace, count));
            }
            menu_options = Some(options);

            let dot_color = if self.menu_open {
                rgb(0xFFFFFF)
            } else {
                rgb(0x94A3B8)
            };
            let menu_trigger = div()
                .id("ns-menu-trigger")
                .occlude()
                .group("ns-trigger")
                .size(px(MENU_BUTTON_SIZE))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(2.0))
                .rounded(px(8.0))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.search_focus.is_focused(window) {
                        window.blur(cx);
                    }
                    this.search_selection_anchor = None;
                    this.search_dragging = false;
                    this.menu_open = !this.menu_open;
                    cx.notify();
                }))
                .child(
                    div()
                        .size(px(3.0))
                        .rounded_full()
                        .bg(dot_color)
                        .group_hover("ns-trigger", |style| style.bg(rgb(0xFFFFFF))),
                )
                .child(
                    div()
                        .size(px(3.0))
                        .rounded_full()
                        .bg(dot_color)
                        .group_hover("ns-trigger", |style| style.bg(rgb(0xFFFFFF))),
                )
                .child(
                    div()
                        .size(px(3.0))
                        .rounded_full()
                        .bg(dot_color)
                        .group_hover("ns-trigger", |style| style.bg(rgb(0xFFFFFF))),
                );

            trigger_overlay = Some(
                div()
                    .absolute()
                    .top(px(MENU_TRIGGER_TOP))
                    .right(px(MENU_TRIGGER_RIGHT))
                    .child(menu_trigger),
            );
        }

        let search_focused = self.search_focus.is_focused(window);
        let search_query = self.search_query.clone();
        let cursor_held = self.search_edited_at.elapsed() < Duration::from_millis(450);
        let caret_visible = search_focused
            && (cursor_held || (self.started_at.elapsed().as_millis() / 500) % 2 == 0);
        let search_selection = if search_focused {
            self.search_selection()
        } else {
            None
        };
        let search_text = SearchTextElement {
            query: search_query.clone(),
            focused: search_focused,
            cursor: self.search_cursor,
            selection: search_selection,
            caret_visible,
            layout_slot: self.search_text_layout.clone(),
        };
        let search_row = div()
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .h(px(SEARCH_LINE_HEIGHT))
            .overflow_hidden()
            .text_size(px(SEARCH_TEXT_SIZE))
            .line_height(px(SEARCH_LINE_HEIGHT))
            .child(search_text);

        let has_accessory = !search_query.is_empty();
        let mut search_box = div()
            .id("service-search")
            .group("service-search")
            .track_focus(&self.search_focus)
            .occlude()
            .flex_none()
            .w(px(220.0))
            .h(px(26.0))
            .mt(px(SEARCH_TOP_MARGIN))
            .mr(px(8.0))
            .pl(px(10.0))
            .pr(if has_accessory { px(6.0) } else { px(10.0) })
            .flex()
            .items_center()
            .gap(px(7.0))
            .rounded_full()
            .bg(rgb(0x000000))
            .border_1()
            .border_color(if search_focused {
                rgb(0xFFFFFF)
            } else {
                rgba(0xFFFFFF1F)
            })
            .when(!search_focused, |style| {
                style.hover(|style| style.border_color(rgba(0xFFFFFF40)))
            })
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.search_focus, cx);
                    let index = this.search_index_for_position(event.position);
                    this.search_cursor = index;
                    this.search_selection_anchor = Some(index);
                    this.search_dragging = true;
                    this.search_edited_at = Instant::now();
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                if !this.search_dragging || event.pressed_button != Some(MouseButton::Left) {
                    return;
                }
                let index = this.search_index_for_position(event.position);
                if index != this.search_cursor {
                    this.search_cursor = index;
                    this.search_edited_at = Instant::now();
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.search_dragging {
                        this.search_dragging = false;
                        if this.search_selection_anchor == Some(this.search_cursor) {
                            this.search_selection_anchor = None;
                        }
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.search_dragging {
                        this.search_dragging = false;
                        if this.search_selection_anchor == Some(this.search_cursor) {
                            this.search_selection_anchor = None;
                        }
                        cx.notify();
                    }
                }),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.search_focus, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(Self::on_search_key_down))
            .child(search_icon(rgb(0x7C8695)))
            .child(search_row);

        if !search_query.is_empty() {
            search_box = search_box.child(
                div()
                    .id("search-clear")
                    .flex_none()
                    .size(px(18.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|style| style.bg(rgba(0xFFFFFF1F)))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.search_query.clear();
                        this.search_cursor = 0;
                        this.search_selection_anchor = None;
                        this.search_dragging = false;
                        this.search_edited_at = Instant::now();
                        window.focus(&this.search_focus, cx);
                        cx.notify();
                    }))
                    .child(clear_icon(rgb(0xB8C0CC))),
            );
        }

        let drag_region = div()
            .id("titlebar-drag")
            .flex_1()
            .min_w(px(0.0))
            .h(px(TOP_BAR_H))
            .flex()
            .items_center()
            .overflow_hidden()
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, _cx| {
                    let mut drag = this.window_drag.borrow_mut();
                    drag.reset();
                    if event.click_count >= 2 {
                        drop(drag);
                        #[cfg(not(target_os = "windows"))]
                        if !window.is_fullscreen() {
                            window.zoom_window();
                        }
                        #[cfg(target_os = "windows")]
                        let _ = window;
                        return;
                    }
                    drag.pending_origin = Some(event.position);
                    #[cfg(target_os = "macos")]
                    {
                        drag.pending_screen = Some(cursor_screen_point());
                    }
                    let _ = &drag;
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .pl(px(TRAFFIC_LIGHT_INSET))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_none()
                            .font_family("Menlo")
                            .text_size(px(10.5))
                            .line_height(px(14.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0x94A3B8))
                            .child(context_label),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .line_height(px(14.0))
                            .text_color(rgb(0x4B5B73))
                            .child("·"),
                    )
                    .child(
                        div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                            div()
                                .truncate()
                                .text_size(px(11.5))
                                .line_height(px(15.0))
                                .text_color(subtitle_color)
                                .child(subtitle),
                        ),
                    ),
            );

        let lock_toggle = div()
            .id("layout-lock")
            .flex_none()
            .occlude()
            .h(px(26.0))
            .px(px(9.0))
            .mt(px(SEARCH_TOP_MARGIN))
            .mr(px(SEARCH_RIGHT_MARGIN))
            .flex()
            .items_center()
            .gap(px(7.0))
            .rounded_full()
            .bg(rgb(0x000000))
            .border_1()
            .border_color(if layout_locked {
                rgba(0xFFFFFF40)
            } else {
                rgba(0xFFFFFF1F)
            })
            .cursor_pointer()
            .hover(|style| style.border_color(rgba(0xFFFFFF40)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_layout_lock(cx);
            }))
            .child(
                div()
                    .text_size(px(11.0))
                    .line_height(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if layout_locked {
                        rgb(0xF5F7FA)
                    } else {
                        rgb(0x94A3B8)
                    })
                    .child("Lock"),
            )
            .child(
                div()
                    .relative()
                    .w(px(24.0))
                    .h(px(14.0))
                    .rounded_full()
                    .bg(if layout_locked {
                        rgba(0xFFFFFF40)
                    } else {
                        rgba(0xFFFFFF1C)
                    })
                    .child(
                        div()
                            .absolute()
                            .top(px(2.0))
                            .left(px(if layout_locked { 12.0 } else { 2.0 }))
                            .size(px(10.0))
                            .rounded_full()
                            .bg(if layout_locked {
                                rgb(0xF8FAFC)
                            } else {
                                rgb(0x7C8BA5)
                            }),
                    ),
            );

        let header = div()
            .mt(px(PAGE_PAD_TOP))
            .h(px(TOP_BAR_H))
            .w_full()
            .px(px(PAGE_PAD_X))
            .flex()
            .items_center()
            .child(drag_region)
            .child(search_box)
            .child(lock_toggle);

        // --- Cluster capacity cards ---------------------------------------------
        let capacity = snapshot.map(|snap| &snap.capacity);

        let nodes_card = if let Some(capacity) = capacity {
            let subtitle = if capacity.nodes_total == 0 {
                "no nodes found".to_string()
            } else {
                let ready = if capacity.nodes_ready == capacity.nodes_total {
                    "all ready".to_string()
                } else {
                    format!("{} of {} ready", capacity.nodes_ready, capacity.nodes_total)
                };
                format!(
                    "{} · {} · {}",
                    ready,
                    format_cpu_cores(capacity.allocatable_cpu_cores),
                    format_memory_total(capacity.allocatable_memory_bytes)
                )
            };
            stat_card(
                summary_card_w,
                "NODES",
                capacity.nodes_total.to_string(),
                "VMs".to_string(),
                None,
                subtitle,
                None,
            )
        } else {
            stat_card(
                summary_card_w,
                "NODES",
                "—".to_string(),
                "VMs".to_string(),
                None,
                "loading cluster…".to_string(),
                None,
            )
        };

        let cluster_cpu_card = if let Some(capacity) = capacity {
            let fraction = capacity.cpu_fraction();
            stat_card(
                summary_card_w,
                "CLUSTER CPU",
                format_cpu_cores(capacity.used_cpu_cores),
                format!("/ {}", format_cpu_cores(capacity.allocatable_cpu_cores)),
                Some(format_percent(fraction)),
                String::new(),
                Some((
                    fraction.clamp(0.0, 1.0),
                    rgb(CPU_COLOR),
                    rgb(CPU_COLOR_LIGHT),
                )),
            )
        } else {
            stat_card(
                summary_card_w,
                "CLUSTER CPU",
                "—".to_string(),
                "/ —".to_string(),
                None,
                "waiting for metrics".to_string(),
                None,
            )
        };

        let cluster_memory_card = if let Some(capacity) = capacity {
            let fraction = capacity.memory_fraction();
            stat_card(
                summary_card_w,
                "CLUSTER MEMORY",
                format_memory_used(capacity.used_memory_bytes),
                format!(
                    "/ {}",
                    format_memory_total(capacity.allocatable_memory_bytes)
                ),
                Some(format_percent(fraction)),
                String::new(),
                Some((
                    fraction.clamp(0.0, 1.0),
                    rgb(MEM_COLOR),
                    rgb(MEM_COLOR_LIGHT),
                )),
            )
        } else {
            stat_card(
                summary_card_w,
                "CLUSTER MEMORY",
                "—".to_string(),
                "/ —".to_string(),
                None,
                "waiting for metrics".to_string(),
                None,
            )
        };

        let headroom = if let Some(capacity) = capacity {
            headroom_card(
                summary_card_w,
                Some(capacity.cpu_headroom_cores()),
                Some(capacity.memory_headroom_bytes()),
                Some(capacity.requested_cpu_cores),
                Some(capacity.requested_memory_bytes),
            )
        } else {
            headroom_card(summary_card_w, None, None, None, None)
        };

        let summary_row = div()
            .w_full()
            .flex()
            .flex_wrap()
            .gap(px(SUMMARY_GAP))
            .child(nodes_card)
            .child(cluster_cpu_card)
            .child(cluster_memory_card)
            .child(headroom);

        // --- Service grid -------------------------------------------------------
        let mut grid_area = div().w_full();

        match snapshot {
            Some(snap) => {
                let query = self.search_query.trim();
                let saved_order = self.config.borrow().card_order().to_vec();
                let ordered_keys = full_card_order(&snap.services, &saved_order);
                let mut cards: Vec<ServiceBox> = Vec::new();
                for key in ordered_keys {
                    if let Some(service) = snap
                        .services
                        .iter()
                        .find(|service| card_key(service) == key)
                    {
                        if service_matches_filters(
                            &service.name,
                            &service.namespace,
                            filter.as_deref(),
                            &query,
                        ) {
                            cards.push(service.clone());
                        }
                    }
                }
                if cards.is_empty() {
                    let empty_message = if query.is_empty() {
                        "No services match the selected namespace.".to_string()
                    } else if let Some(namespace) = filter.as_deref() {
                        format!(
                            "No services match \"{}\" in namespace {namespace}.",
                            truncate_text(query, 40)
                        )
                    } else {
                        format!("No services match \"{}\".", truncate_text(query, 40))
                    };
                    grid_area = grid_area.child(
                        div()
                            .w_full()
                            .h(px(160.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(16.0))
                            .bg(rgba(0xFFFFFF04))
                            .border_1()
                            .border_color(rgba(0xFFFFFF0C))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(rgb(0x94A3B8))
                                    .child(empty_message),
                            ),
                    );
                } else {
                    let sizes: Vec<CardSize> = cards
                        .iter()
                        .map(|service| self.config.borrow().card_size(&card_key(service)))
                        .collect();
                    let (slots, grid_h) =
                        layout_cards(&sizes, columns, card_w, GRID_GAP, SERVICE_H);
                    self.card_bounds.borrow_mut().clear();
                    let drag_key = match &self.card_gesture {
                        CardGesture::Dragging { key, .. } => Some(key.clone()),
                        _ => None,
                    };
                    let drop_target = match &self.card_gesture {
                        CardGesture::Dragging { target, .. } => target.clone(),
                        _ => None,
                    };
                    let mut grid = div().relative().w_full().h(px(grid_h.max(1.0)));
                    for (service, slot) in cards.into_iter().zip(slots.into_iter()) {
                        let key = card_key(&service);
                        let configured_size = self.config.borrow().card_size(&key);
                        let hovered = self.hovered_card.as_deref() == Some(key.as_str());
                        let dragging = drag_key.as_deref() == Some(key.as_str());
                        let is_drop_target = drop_target.as_deref() == Some(key.as_str());
                        let bounds_slot = self.card_bounds.clone();
                        let key_for_bounds = key.clone();
                        let card = service_card(
                            service,
                            key,
                            configured_size,
                            slot,
                            hovered,
                            dragging,
                            is_drop_target,
                            layout_locked,
                            cx,
                        )
                        .child(
                            canvas(
                                move |bounds, _, _| {
                                    let mut entries = bounds_slot.borrow_mut();
                                    if let Some(entry) = entries
                                        .iter_mut()
                                        .find(|(bound_key, _)| *bound_key == key_for_bounds)
                                    {
                                        entry.1 = bounds;
                                    } else {
                                        entries.push((key_for_bounds, bounds));
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .top(px(0.0))
                            .left(px(0.0))
                            .size_full(),
                        )
                        .absolute()
                        .left(px(slot.left))
                        .top(px(slot.top));
                        grid = grid.child(card);
                    }
                    grid_area = grid_area.child(grid);
                }
            }
            None => {
                if let Some(error) = error_for_display.clone() {
                    grid_area = grid_area.child(error_panel(error));
                } else {
                    let mut skeletons = div()
                        .w_full()
                        .flex()
                        .flex_wrap()
                        .content_start()
                        .gap(px(GRID_GAP));
                    let skeleton_count = columns * if columns == 2 { 4 } else { 3 };
                    for _ in 0..skeleton_count {
                        skeletons = skeletons.child(skeleton_card(card_w));
                    }
                    grid_area = grid_area.child(skeletons);
                }
            }
        }
        let grid_content = grid_area;

        // --- Namespace dropdown overlay -----------------------------------------
        let menu_overlay = if self.menu_open {
            match (snapshot, menu_options) {
                (Some(_), Some(options)) => {
                    let menu_x = (viewport_w - MENU_TRIGGER_RIGHT - 2.0 - MENU_W).max(12.0);
                    let menu_y = MENU_TRIGGER_TOP + MENU_BUTTON_SIZE + 8.0;

                    let mut menu = div()
                        .id("ns-menu-panel")
                        .occlude()
                        .w(px(MENU_W))
                        .flex()
                        .flex_col()
                        .p(px(6.0))
                        .rounded(px(14.0))
                        .bg(linear_gradient(
                            180.,
                            linear_color_stop(rgba(0x1C1C1CFF), 0.0),
                            linear_color_stop(rgba(0x0B0B0BFF), 1.0),
                        ))
                        .border_1()
                        .border_color(rgba(0xFFFFFF24))
                        .shadow(vec![
                            BoxShadow::new(px(0.0), px(18.0), rgba(0x000000D9).into())
                                .blur_radius(px(48.0)),
                            BoxShadow::new(px(0.0), px(4.0), rgba(0x00000080).into())
                                .blur_radius(px(12.0)),
                        ]);

                    for (index, (value, label, count)) in options.into_iter().enumerate() {
                        let selected = filter == value;
                        let icon_color = if selected {
                            rgb(0xFFFFFF)
                        } else {
                            rgb(0x9A9A9A)
                        };
                        let icon = if let Some(namespace) = &value {
                            div()
                                .w(px(16.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .size(px(7.0))
                                        .rounded_full()
                                        .bg(namespace_color(namespace)),
                                )
                        } else {
                            div()
                                .w(px(16.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(1.5))
                                        .child(
                                            div()
                                                .flex()
                                                .gap(px(1.5))
                                                .child(
                                                    div()
                                                        .size(px(3.5))
                                                        .rounded(px(1.0))
                                                        .bg(icon_color),
                                                )
                                                .child(
                                                    div()
                                                        .size(px(3.5))
                                                        .rounded(px(1.0))
                                                        .bg(icon_color),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .gap(px(1.5))
                                                .child(
                                                    div()
                                                        .size(px(3.5))
                                                        .rounded(px(1.0))
                                                        .bg(icon_color),
                                                )
                                                .child(
                                                    div()
                                                        .size(px(3.5))
                                                        .rounded(px(1.0))
                                                        .bg(icon_color),
                                                ),
                                        ),
                                )
                        };
                        let value_for_click = value.clone();

                        menu = menu.child(
                            div()
                                .id(("ns-option", index))
                                .h(px(31.0))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .px(px(9.0))
                                .rounded(px(7.0))
                                .bg(if selected {
                                    rgba(0xFFFFFF14)
                                } else {
                                    rgba(0x00000000)
                                })
                                .cursor_pointer()
                                .hover(move |style| {
                                    style.bg(if selected {
                                        rgba(0xFFFFFF24)
                                    } else {
                                        rgba(0xFFFFFF0A)
                                    })
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.filter = value_for_click.clone();
                                    this.config
                                        .borrow_mut()
                                        .set_namespace(value_for_click.as_deref());
                                    this.menu_open = false;
                                    cx.notify();
                                }))
                                .child(icon)
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(11.5))
                                        .line_height(px(15.0))
                                        .font_weight(if selected {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(if selected {
                                            rgb(0xFFFFFF)
                                        } else {
                                            rgb(0xD0D0D0)
                                        })
                                        .child(label),
                                )
                                .child(
                                    div()
                                        .font_family("Menlo")
                                        .text_size(px(9.5))
                                        .line_height(px(13.0))
                                        .text_color(if selected {
                                            rgb(0xFFFFFF)
                                        } else {
                                            rgb(0x8A8A8A)
                                        })
                                        .child(count.to_string()),
                                )
                                .child(
                                    div().w(px(12.0)).flex().justify_end().child(
                                        div()
                                            .text_size(px(10.5))
                                            .line_height(px(13.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(0xFFFFFF))
                                            .child(if selected { "✓" } else { "" }),
                                    ),
                                ),
                        );
                    }

                    let backdrop_layer = deferred(
                        anchored().position(point(px(0.0), px(0.0))).child(
                            div()
                                .id("ns-menu-backdrop")
                                .w(px(viewport.width.as_f32()))
                                .h(px(viewport.height.as_f32()))
                                .occlude()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.menu_open = false;
                                        cx.notify();
                                    }),
                                ),
                        ),
                    )
                    .with_priority(9);

                    let menu_layer = deferred(
                        anchored()
                            .position(point(px(menu_x), px(menu_y)))
                            .snap_to_window_with_margin(px(12.0))
                            .child(menu),
                    )
                    .with_priority(10);

                    Some((backdrop_layer, menu_layer))
                }
                _ => None,
            }
        } else {
            None
        };

        // --- Solid black background + single scrollable page ---------------------
        let fade_canvas = canvas(
            |_, _, _| {},
            |bounds, _, window, _| {
                paint_top_fade(window, bounds);
            },
        )
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size_full();

        let mut root = div()
            .id("dashboard-root")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(0x000000))
            .text_color(rgb(0xE2E8F0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if this.search_focus.is_focused(window) {
                        window.blur(cx);
                        this.search_selection_anchor = None;
                        this.search_dragging = false;
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .id("dashboard-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(CONTENT_GAP))
                            .px(px(PAGE_PAD_X))
                            .pt(px(SCROLL_TOP_PAD))
                            .pb(px(PAGE_PAD_BOTTOM))
                            .child(summary_row)
                            .child(grid_content),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .w_full()
                    .h(px(TOP_FADE_HEIGHT))
                    .child(fade_canvas)
                    .child(header),
            );

        if let Some(trigger) = trigger_overlay {
            root = root.child(trigger);
        }

        #[cfg(target_os = "windows")]
        {
            root = root.child(window_controls(window.is_maximized()));
        }

        if let Some((backdrop_layer, menu_layer)) = menu_overlay {
            root = root.child(backdrop_layer).child(menu_layer);
        }

        root.child(WindowDragTracker {
            state: self.window_drag.clone(),
        })
        .child(CardGestureTracker {
            entity: cx.weak_entity(),
        })
    }
}

const LOG_TAIL_LINES: usize = 100;
const LOG_MAX_LINES: usize = 2000;
const LOG_POD_POLL_INTERVAL: Duration = Duration::from_millis(1200);
const DEFAULT_LOG_FONT_SIZE: f32 = 11.0;
const MIN_LOG_FONT_SIZE: f32 = 8.0;
const MAX_LOG_FONT_SIZE: f32 = 22.0;
const LOG_FONT_STEP: f32 = 1.0;
#[cfg(target_os = "macos")]
const LOGS_HEADER_H: f32 = 38.0;
#[cfg(not(target_os = "macos"))]
const LOGS_HEADER_H: f32 = 58.0;
#[cfg(target_os = "macos")]
const LOGS_HEADER_PAD_LEFT: f32 = TRAFFIC_LIGHT_INSET + 20.0;
#[cfg(not(target_os = "macos"))]
const LOGS_HEADER_PAD_LEFT: f32 = 16.0;

struct LogChunk {
    pod: String,
    line: String,
    is_error: bool,
}

struct PodStream {
    child: Child,
    restart_count: u32,
    saw_output: bool,
}

struct LogEntry {
    text: String,
    is_error: bool,
}

/// Independent window showing live `kubectl logs -f` streams from every pod
/// backing a service, with each line prefixed by its pod name.
struct LogsWindow {
    namespace: String,
    service_name: String,
    pods: Vec<String>,
    font_family: String,
    config: Rc<RefCell<Config>>,
    lines: Vec<LogEntry>,
    stream_ended: bool,
    spawn_error: Option<String>,
    last_updated: Option<Instant>,
    scroll: ScrollHandle,
    children: Rc<RefCell<HashMap<String, PodStream>>>,
    stream_generation: u64,
    restarting: bool,
    action_status: Option<(String, bool)>,
    log_font_size: f32,
    selection: Option<(usize, usize)>,
    selection_anchor: Option<usize>,
    selecting: bool,
    line_bounds: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    focus: FocusHandle,
    copy_notice: Option<(String, Instant)>,
    live_mode: bool,
    window_drag: Rc<RefCell<WindowDragState>>,
}

impl LogsWindow {
    fn new(
        namespace: String,
        service_name: String,
        pods: Vec<String>,
        font_family: String,
        text_size: f32,
        config: Rc<RefCell<Config>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            namespace,
            service_name,
            pods,
            font_family,
            config,
            lines: Vec::new(),
            stream_ended: false,
            spawn_error: None,
            last_updated: None,
            scroll: ScrollHandle::new(),
            children: Rc::new(RefCell::new(HashMap::new())),
            stream_generation: 0,
            restarting: false,
            action_status: None,
            log_font_size: text_size.clamp(MIN_LOG_FONT_SIZE, MAX_LOG_FONT_SIZE),
            selection: None,
            selection_anchor: None,
            selecting: false,
            line_bounds: Rc::new(RefCell::new(Vec::new())),
            focus: cx.focus_handle(),
            copy_notice: None,
            live_mode: true,
            window_drag: Rc::new(RefCell::new(WindowDragState::default())),
        };
        view.start_stream(cx);
        // Keep relative timestamps and the restart-confirm timeout fresh.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(UI_TICK).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        view
    }

    fn start_stream(&mut self, cx: &mut Context<Self>) {
        {
            let mut children = self.children.borrow_mut();
            for (_, mut stream) in children.drain() {
                let _ = stream.child.kill();
            }
        }
        self.stream_generation = self.stream_generation.wrapping_add(1);
        let generation = self.stream_generation;
        self.lines.clear();
        self.stream_ended = false;
        self.spawn_error = None;
        self.last_updated = None;
        self.selection = None;
        self.selection_anchor = None;
        self.selecting = false;
        self.scroll.scroll_to_bottom();

        let namespace = self.namespace.clone();
        let service_name = self.service_name.clone();
        let fallback_pods = self.pods.clone();
        let (tx, rx) = async_channel::unbounded::<LogChunk>();
        let seen_pods: Arc<Mutex<HashMap<String, bool>>> = Arc::new(Mutex::new(HashMap::new()));

        // Receiver: one foreground task appends chunks from every pod stream.
        cx.spawn(async move |this, cx| {
            while let Ok(chunk) = rx.recv().await {
                let alive = this.update(cx, |view, cx| {
                    if view.stream_generation != generation {
                        return;
                    }
                    view.push_log_chunk(chunk);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        })
        .detach();

        // Manager: polls the Service's pods, starts a stream per pod, and
        // stops streams for pods that disappeared.
        cx.spawn(async move |this, cx| {
            loop {
                let alive = this.update(cx, |view, _| view.stream_generation == generation);
                if !matches!(alive, Ok(true)) {
                    break;
                }
                let ns = namespace.clone();
                let svc = service_name.clone();
                let fallback = fallback_pods.clone();
                let discovered = cx
                    .background_spawn(async move { discover_service_pods(&ns, &svc, &fallback) })
                    .await;

                let continue_loop = this.update(cx, |view, cx| {
                    if view.stream_generation != generation {
                        return false;
                    }
                    match discovered {
                        Ok(pods) => {
                            let mut pod_error: Option<String> = None;
                            {
                                let mut children = view.children.borrow_mut();
                                let pod_names: Vec<&str> =
                                    pods.iter().map(|pod| pod.name.as_str()).collect();
                                let removed: Vec<String> = children
                                    .keys()
                                    .filter(|name| !pod_names.contains(&name.as_str()))
                                    .cloned()
                                    .collect();
                                for pod in removed {
                                    if let Some(mut stream) = children.remove(&pod) {
                                        let _ = stream.child.kill();
                                    }
                                    seen_pods.lock().unwrap().remove(&pod);
                                }
                                for pod in &pods {
                                    let needs_spawn = match children.get_mut(&pod.name) {
                                        Some(stream) => {
                                            stream.saw_output = stream.saw_output
                                                || seen_pods
                                                    .lock()
                                                    .unwrap()
                                                    .contains_key(&pod.name);
                                            match stream.child.try_wait() {
                                                Ok(None) => false,
                                                Ok(Some(status)) => {
                                                    if status.success() {
                                                        pod.restart_count != stream.restart_count
                                                    } else {
                                                        !stream.saw_output
                                                            || pod.restart_count
                                                                != stream.restart_count
                                                    }
                                                }
                                                Err(_) => true,
                                            }
                                        }
                                        None => true,
                                    };
                                    if !needs_spawn {
                                        continue;
                                    }
                                    if let Some(mut old) = children.remove(&pod.name) {
                                        let _ = old.child.kill();
                                    }
                                    seen_pods.lock().unwrap().remove(&pod.name);
                                    match spawn_pod_log_stream(
                                        &view.namespace,
                                        &pod.name,
                                        LOG_TAIL_LINES,
                                    ) {
                                        Ok(LogStream {
                                            child,
                                            stdout,
                                            stderr,
                                        }) => {
                                            children.insert(
                                                pod.name.clone(),
                                                PodStream {
                                                    child,
                                                    restart_count: pod.restart_count,
                                                    saw_output: false,
                                                },
                                            );
                                            if let Some(stdout) = stdout {
                                                let tx = tx.clone();
                                                let pod_name = pod.name.clone();
                                                let seen = seen_pods.clone();
                                                std::thread::spawn(move || {
                                                    for line in BufReader::new(stdout).lines() {
                                                        match line {
                                                            Ok(line) => {
                                                                seen.lock()
                                                                    .unwrap()
                                                                    .insert(pod_name.clone(), true);
                                                                if tx
                                                                    .send_blocking(LogChunk {
                                                                        pod: pod_name.clone(),
                                                                        line,
                                                                        is_error: false,
                                                                    })
                                                                    .is_err()
                                                                {
                                                                    break;
                                                                }
                                                            }
                                                            Err(_) => break,
                                                        }
                                                    }
                                                });
                                            }
                                            if let Some(stderr) = stderr {
                                                let tx = tx.clone();
                                                let pod_name = pod.name.clone();
                                                std::thread::spawn(move || {
                                                    for line in BufReader::new(stderr).lines() {
                                                        match line {
                                                            Ok(line) => {
                                                                if tx
                                                                    .send_blocking(LogChunk {
                                                                        pod: pod_name.clone(),
                                                                        line,
                                                                        is_error: true,
                                                                    })
                                                                    .is_err()
                                                                {
                                                                    break;
                                                                }
                                                            }
                                                            Err(_) => break,
                                                        }
                                                    }
                                                });
                                            }
                                        }
                                        Err(error) => {
                                            pod_error = Some(error);
                                        }
                                    }
                                }
                            }
                            view.stream_ended = view.children.borrow().is_empty();
                            view.spawn_error = if view.stream_ended { pod_error } else { None };
                        }
                        Err(error) => {
                            view.stream_ended = view.children.borrow().is_empty();
                            if view.stream_ended {
                                view.spawn_error = Some(error);
                            }
                        }
                    }
                    cx.notify();
                    true
                });
                if !matches!(continue_loop, Ok(true)) {
                    break;
                }
                cx.background_executor().timer(LOG_POD_POLL_INTERVAL).await;
            }
        })
        .detach();
    }

    fn push_log_chunk(&mut self, chunk: LogChunk) {
        let LogChunk {
            pod,
            line,
            is_error,
        } = chunk;
        if !is_error && line.trim().is_empty() {
            return;
        }
        let text = format!("{pod} | {line}");
        if is_error
            && self
                .lines
                .last()
                .is_some_and(|last| last.is_error && last.text == text)
        {
            return;
        }
        self.last_updated = Some(Instant::now());
        self.lines.push(LogEntry { text, is_error });
        if self.lines.len() > LOG_MAX_LINES {
            let excess = self.lines.len() - LOG_MAX_LINES;
            // While paused, removing old lines from the top would shift the
            // content under the viewport; compensate the scroll offset by the
            // removed height so the line the user is reading stays put.
            self.drop_old_lines(excess, !self.live_mode);
        }
        if self.live_mode {
            self.scroll.scroll_to_bottom();
        }
    }

    fn drop_old_lines(&mut self, excess: usize, preserve_scroll: bool) {
        if excess == 0 || excess >= self.lines.len() {
            return;
        }
        let removed_height = {
            let mut bounds = self.line_bounds.borrow_mut();
            let available = excess.min(bounds.len());
            let mut height: f32 = bounds
                .iter()
                .take(available)
                .map(|bound| bound.size.height.as_f32())
                .sum();
            // Keep the cached heights aligned with the remaining lines when
            // several chunks are trimmed before the next layout pass.
            bounds.drain(..available);
            if preserve_scroll && available < excess {
                let fallback = if available > 0 {
                    height / available as f32
                } else {
                    (self.log_font_size * 1.55)
                        .round()
                        .max(self.log_font_size + 3.0)
                };
                height += fallback * (excess - available) as f32;
            }
            height
        };
        if preserve_scroll && removed_height > 0.0 {
            let offset = self.scroll.offset();
            self.scroll
                .set_offset(point(offset.x, offset.y + px(removed_height)));
        }
        self.lines.drain(..excess);
        if let Some((start, end)) = self.selection {
            if end < excess {
                self.selection = None;
                self.selection_anchor = None;
            } else {
                self.selection = Some((start.saturating_sub(excess), end - excess));
                self.selection_anchor = self
                    .selection_anchor
                    .map(|anchor| anchor.saturating_sub(excess));
            }
        }
    }

    fn toggle_live_mode(&mut self, cx: &mut Context<Self>) {
        self.live_mode = !self.live_mode;
        if self.live_mode {
            self.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    fn is_scrolled_to_bottom(&self) -> bool {
        let offset = self.scroll.offset();
        let max = self.scroll.max_offset();
        max.y.as_f32() <= 0.5 || offset.y.as_f32() <= -max.y.as_f32() + 2.0
    }

    fn resume_live_if_at_bottom(&mut self) -> bool {
        if !self.live_mode && self.is_scrolled_to_bottom() {
            self.live_mode = true;
            true
        } else {
            false
        }
    }

    fn set_log_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        let size = size.clamp(MIN_LOG_FONT_SIZE, MAX_LOG_FONT_SIZE);
        if (self.log_font_size - size).abs() < f32::EPSILON {
            return;
        }
        self.log_font_size = size;
        let changed = self.config.borrow_mut().set_log_font_size(size);
        if changed {
            self.config.borrow().save_now();
        }
        if self.live_mode {
            self.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    fn adjust_log_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_log_font_size(self.log_font_size + delta, cx);
    }

    fn line_at_position(&self, position: Point<Pixels>) -> Option<usize> {
        let bounds = self.line_bounds.borrow();
        if bounds.is_empty() {
            return None;
        }
        let y = position.y.as_f32();
        for (index, bound) in bounds.iter().enumerate() {
            let top = bound.origin.y.as_f32();
            let bottom = top + bound.size.height.as_f32();
            if y < top {
                return Some(index);
            }
            if y <= bottom {
                return Some(index);
            }
        }
        Some(bounds.len() - 1)
    }

    fn begin_selection_at(
        &mut self,
        position: Point<Pixels>,
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        if self.lines.is_empty() {
            self.selection = None;
            self.selection_anchor = None;
            self.selecting = false;
            return;
        }
        let Some(index) = self.line_at_position(position) else {
            return;
        };
        if extend {
            let anchor = self
                .selection_anchor
                .or_else(|| self.selection.map(|(start, _)| start))
                .unwrap_or(index);
            self.selection_anchor = Some(anchor);
            let range = if anchor <= index {
                (anchor, index)
            } else {
                (index, anchor)
            };
            self.selection = Some(range);
        } else {
            self.selection_anchor = Some(index);
            self.selection = Some((index, index));
        }
        self.selecting = true;
        self.live_mode = false;
        self.copy_notice = None;
        cx.notify();
    }

    fn update_selection_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.selecting {
            return;
        }
        let Some(anchor) = self.selection_anchor else {
            return;
        };
        let Some(head) = self.line_at_position(position) else {
            return;
        };
        let range = if anchor <= head {
            (anchor, head)
        } else {
            (head, anchor)
        };
        if self.selection != Some(range) {
            self.selection = Some(range);
            cx.notify();
        }
    }

    fn finish_selection(&mut self, _cx: &mut Context<Self>) {
        if self.selecting {
            self.selecting = false;
        }
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((start, end)) = self.selection else {
            return false;
        };
        if self.lines.is_empty() {
            return false;
        }
        let end = end.min(self.lines.len() - 1);
        let start = start.min(end);
        let text = self.lines[start..=end]
            .iter()
            .map(|entry| entry.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if text.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let count = end - start + 1;
        self.copy_notice = Some((
            format!(
                "Copied {count} {} to clipboard",
                if count == 1 { "line" } else { "lines" }
            ),
            Instant::now(),
        ));
        cx.notify();
        true
    }

    fn on_logs_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        let primary = modifiers.platform || modifiers.control;
        let key = keystroke.key.as_str();

        if primary && !modifiers.alt {
            match key {
                "=" | "+" | "add" => {
                    self.adjust_log_font_size(LOG_FONT_STEP, cx);
                    cx.stop_propagation();
                    return;
                }
                "-" | "_" | "subtract" => {
                    self.adjust_log_font_size(-LOG_FONT_STEP, cx);
                    cx.stop_propagation();
                    return;
                }
                "0" => {
                    self.set_log_font_size(DEFAULT_LOG_FONT_SIZE, cx);
                    cx.stop_propagation();
                    return;
                }
                "c" => {
                    if self.copy_selection(cx) {
                        cx.stop_propagation();
                    }
                    return;
                }
                "a" => {
                    if !self.lines.is_empty() {
                        self.selection = Some((0, self.lines.len() - 1));
                        self.selection_anchor = Some(0);
                        self.live_mode = false;
                        cx.notify();
                    }
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        if key == "escape" {
            if self.selection.take().is_some() {
                self.selection_anchor = None;
                self.selecting = false;
                cx.notify();
                cx.stop_propagation();
            }
        }
    }

    fn on_restart_clicked(&mut self, cx: &mut Context<Self>) {
        if self.restarting {
            return;
        }
        self.restarting = true;
        self.action_status = Some((format!("Restarting {}…", self.service_name), false));
        cx.notify();

        let namespace = self.namespace.clone();
        let service_name = self.service_name.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { restart_service(&namespace, &service_name) })
                .await;
            if result.is_ok() {
                cx.background_executor()
                    .timer(Duration::from_millis(2000))
                    .await;
            }
            let _ = this.update(cx, |view, cx| {
                view.restarting = false;
                match result {
                    Ok(message) => {
                        view.action_status = Some((message, false));
                        view.start_stream(cx);
                    }
                    Err(error) => {
                        view.action_status = Some((error, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

struct LogsSelectionTracker {
    entity: WeakEntity<LogsWindow>,
}

impl Element for LogsSelectionTracker {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = px(0.0).into();
        style.size.height = px(0.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        let entity = self.entity.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, _phase, _window, cx| {
            if event.pressed_button != Some(MouseButton::Left) {
                return;
            }
            let entity = entity.clone();
            let position = event.position;
            let _ = entity.update(cx, |this, cx| this.update_selection_to(position, cx));
        });
        let entity = self.entity.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, _phase, _window, cx| {
            if event.button != MouseButton::Left {
                return;
            }
            let entity = entity.clone();
            let _ = entity.update(cx, |this, cx| this.finish_selection(cx));
        });
    }
}

impl Drop for LogsWindow {
    fn drop(&mut self) {
        for (_, mut stream) in self.children.borrow_mut().drain() {
            let _ = stream.child.kill();
        }
    }
}

impl Render for LogsWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tint = namespace_color(&self.namespace);
        let active_pods = self.children.borrow().len();
        let fresh_copy_notice = self
            .copy_notice
            .as_ref()
            .filter(|(_, at)| at.elapsed() < Duration::from_secs(2));
        let selected_count = self.selection.map(|(start, end)| end - start + 1);
        let status_line = if let Some((message, _)) = fresh_copy_notice {
            (message.clone(), rgb(0x6EE7B7))
        } else if let Some((message, is_error)) = &self.action_status {
            (
                message.clone(),
                if *is_error {
                    rgb(0xFDA4AF)
                } else {
                    rgb(0x6EE7B7)
                },
            )
        } else if let Some(error) = &self.spawn_error {
            (error.clone(), rgb(0xFDA4AF))
        } else if let Some(count) = selected_count {
            (
                format!(
                    "{count} {} selected · Ctrl/Cmd+C copies · drag or Shift+click to extend",
                    if count == 1 { "line" } else { "lines" }
                ),
                rgb(0x7DD3FC),
            )
        } else if !self.live_mode && !self.stream_ended {
            (
                "Live paused · scroll to bottom or click LIVE to follow".to_string(),
                rgb(WARN_COLOR_LIGHT),
            )
        } else if self.stream_ended {
            (
                "Reconnecting to latest pod…".to_string(),
                rgb(WARN_COLOR_LIGHT),
            )
        } else if let Some(then) = self.last_updated {
            (
                format!(
                    "Streaming · tail {LOG_TAIL_LINES} · updated {}",
                    ago_text(Instant::now(), then)
                ),
                rgb(0x7C8BA5),
            )
        } else {
            ("Connecting to kubectl logs…".to_string(), rgb(0x7C8BA5))
        };
        let live_color = if !self.live_mode {
            rgb(WARN_COLOR_LIGHT)
        } else if self.stream_ended {
            rgb(WARN_COLOR_LIGHT)
        } else {
            rgb(0x34D399)
        };
        let live_label = if !self.live_mode {
            "PAUSED"
        } else if self.stream_ended {
            "SYNCING"
        } else {
            "LIVE"
        };

        let font_size = self.log_font_size;
        let log_font_family = self.font_family.clone();
        let line_height = (font_size * 1.55).round().max(font_size + 3.0);
        let mut log_list = div().flex().flex_col().gap(px(0.0)).w_full();
        if self.lines.is_empty() {
            let (message, color) = if let Some(error) = &self.spawn_error {
                (error.clone(), rgb(0xFDA4AF))
            } else if self.stream_ended {
                ("Reconnecting to latest pod…".to_string(), rgb(0x94A3B8))
            } else {
                ("Waiting for logs…".to_string(), rgb(0x64748B))
            };
            log_list = log_list.child(
                div()
                    .w_full()
                    .py(px(24.0))
                    .flex()
                    .justify_center()
                    .child(div().text_size(px(12.0)).text_color(color).child(message)),
            );
        } else {
            let selection = self.selection;
            for (index, entry) in self.lines.iter().enumerate() {
                let line_color = if entry.is_error {
                    rgb(0xFDA4AF)
                } else {
                    rgb(0xD7DFEC)
                };
                let selected = selection.is_some_and(|(start, end)| index >= start && index <= end);
                log_list = log_list.child(
                    div()
                        .w_full()
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded(px(3.0))
                        .when(selected, |style| style.bg(rgba(0x38BDF83D)))
                        .font_family(log_font_family.clone())
                        .text_size(px(font_size))
                        .line_height(px(line_height))
                        .text_color(line_color)
                        .child(entry.text.clone()),
                );
            }
        }
        let bounds_slot = self.line_bounds.clone();
        let log_list = log_list.on_children_prepainted(move |bounds, _, _| {
            *bounds_slot.borrow_mut() = bounds;
        });
        let log_list = log_list.id("log-lines").on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.begin_selection_at(event.position, event.modifiers.shift, cx);
            }),
        );

        let restart_label = if self.restarting {
            "Restarting…"
        } else {
            "Restart"
        };
        let restart_button = div()
            .id("restart-service")
            .flex_none()
            .h(px(26.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.0))
            .border_1()
            .when(!self.restarting, |style| {
                style.bg(rgba(0xFFFFFF08)).border_color(rgba(0xFFFFFF16))
            })
            .when(self.restarting, |style| {
                style
                    .bg(rgba(0xFFFFFF05))
                    .border_color(rgba(0xFFFFFF0F))
                    .opacity(0.6)
            })
            .cursor_pointer()
            .hover(|style| style.border_color(rgba(0xFFFFFF45)))
            .on_click(cx.listener(|this, _, _, cx| this.on_restart_clicked(cx)))
            .child(
                div()
                    .text_size(px(11.0))
                    .line_height(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if self.restarting {
                        rgb(0x7C8BA5)
                    } else {
                        rgb(0xE2E8F0)
                    })
                    .child(restart_label),
            );
        let copy_button = selected_count.map(|count| {
            div()
                .id("copy-selection")
                .flex_none()
                .h(px(26.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.0))
                .border_1()
                .bg(rgba(0x38BDF81F))
                .border_color(rgba(0x38BDF866))
                .cursor_pointer()
                .hover(|style| style.border_color(rgba(0x7DD3FCCC)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.copy_selection(cx);
                }))
                .child(
                    div()
                        .text_size(px(11.0))
                        .line_height(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(0xBAE6FD))
                        .child(format!("Copy {count}")),
                )
        });

        div()
            .id("logs-root")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x04060B))
            .text_color(rgb(0xE2E8F0))
            .on_key_down(cx.listener(Self::on_logs_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus, cx);
                }),
            )
            .child(
                div()
                    .flex_none()
                    .h(px(LOGS_HEADER_H))
                    .pl(px(LOGS_HEADER_PAD_LEFT))
                    .pr(px(16.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(rgba(0xFFFFFF0B), 0.0),
                        linear_color_stop(rgba(0xFFFFFF02), 1.0),
                    ))
                    .border_b_1()
                    .border_color(rgba(0xFFFFFF0F))
                    .child(
                        div()
                            .id("logs-titlebar-drag")
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .window_control_area(WindowControlArea::Drag)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, event: &MouseDownEvent, window, _cx| {
                                    let mut drag = this.window_drag.borrow_mut();
                                    drag.reset();
                                    if event.click_count >= 2 {
                                        drop(drag);
                                        #[cfg(not(target_os = "windows"))]
                                        if !window.is_fullscreen() {
                                            window.zoom_window();
                                        }
                                        #[cfg(target_os = "windows")]
                                        let _ = window;
                                        return;
                                    }
                                    drag.pending_origin = Some(event.position);
                                    #[cfg(target_os = "macos")]
                                    {
                                        drag.pending_screen = Some(cursor_screen_point());
                                    }
                                    let _ = &drag;
                                }),
                            )
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(7.0))
                                            .child(div().size(px(6.0)).rounded_full().bg(tint))
                                            .child(
                                                div()
                                                    .font_family("Menlo")
                                                    .text_size(px(10.0))
                                                    .line_height(px(13.0))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(tint)
                                                    .child(format!(
                                                        "{} / {}{}",
                                                        self.namespace,
                                                        self.service_name,
                                                        if active_pods == 0 {
                                                            String::new()
                                                        } else {
                                                            format!(
                                                                " · {active_pods} {}",
                                                                if active_pods == 1 {
                                                                    "pod"
                                                                } else {
                                                                    "pods"
                                                                }
                                                            )
                                                        }
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.0))
                                            .line_height(px(14.0))
                                            .text_color(status_line.1)
                                            .child(status_line.0),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("live-toggle")
                                    .h(px(22.0))
                                    .px(px(8.0))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .bg(live_color.opacity(0.12))
                                    .border_1()
                                    .border_color(live_color.opacity(0.28))
                                    .cursor_pointer()
                                    .hover(|style| style.border_color(live_color.opacity(0.6)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_live_mode(cx);
                                    }))
                                    .child(div().size(px(5.0)).rounded_full().bg(live_color))
                                    .child(
                                        div()
                                            .font_family("Menlo")
                                            .text_size(px(9.0))
                                            .line_height(px(11.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(live_color)
                                            .child(live_label),
                                    ),
                            )
                            .when_some(copy_button, |row, button| row.child(button))
                            .child(restart_button),
                    ),
            )
            .child(
                div()
                    .id("logs-scroll")
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .on_scroll(cx.listener(|this, _event: &ScrollEvent, window, cx| {
                        if this.live_mode {
                            this.live_mode = false;
                            cx.notify();
                        }
                        // The scroll offset is updated after listeners run, so
                        // re-check on the next frame whether the user landed at
                        // the absolute bottom (which resumes live mode).
                        let entity = cx.weak_entity();
                        window.on_next_frame(move |_window, cx| {
                            let _ = entity.update(cx, |this, cx| {
                                if this.resume_live_if_at_bottom() {
                                    cx.notify();
                                }
                            });
                        });
                    }))
                    .px(px(12.0))
                    .py(px(12.0))
                    .child(log_list),
            )
            .child(WindowDragTracker {
                state: self.window_drag.clone(),
            })
            .child(LogsSelectionTracker {
                entity: cx.weak_entity(),
            })
    }
}

/// Restores the saved size (clamped to the minimum and current display) and
/// centers it on the focused/active display's visible work area.
fn launch_window_bounds(saved: Option<(f32, f32)>, cx: &App) -> Bounds<Pixels> {
    let (saved_w, saved_h) = saved.unwrap_or((DEFAULT_WINDOW_W, DEFAULT_WINDOW_H));
    let display = cx.active_display().or_else(|| cx.primary_display());
    let Some(display) = display else {
        return Bounds::centered(
            None,
            size(px(saved_w.max(MIN_WINDOW_W)), px(saved_h.max(MIN_WINDOW_H))),
            cx,
        );
    };

    let visible = display.visible_bounds();
    let max_w = visible.size.width.as_f32().max(MIN_WINDOW_W);
    let max_h = visible.size.height.as_f32().max(MIN_WINDOW_H);
    let width = saved_w.clamp(MIN_WINDOW_W, max_w);
    let height = saved_h.clamp(MIN_WINDOW_H, max_h);
    Bounds::centered_at(visible.center(), size(px(width), px(height)))
}

/// Sets the Dock / Cmd-Tab icon at runtime for raw executables launched from
/// `cargo run` or `target/debug/Doven`. A bundled `.app` uses `AppIcon.icns`
/// via `Info.plist` instead.
#[cfg(target_os = "macos")]
fn apply_macos_app_icon() {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    static ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let data = NSData::with_bytes(ICON_PNG);
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
        return;
    };
    // SAFETY: called on the main thread during app startup.
    unsafe {
        app.setApplicationIconImage(Some(&image));
    }
}

// Hides the current window without closing it or quitting the app, so the
// polling task keeps running and the app stays in the Dock. Clicking the Dock
// icon later triggers the application reopen handler, which brings it back.
#[cfg(target_os = "macos")]
thread_local! {
    static HIDDEN_APP_WINDOW: RefCell<Option<objc2::rc::Retained<objc2_app_kit::NSWindow>>> =
        const { RefCell::new(None) };
}

#[cfg(target_os = "macos")]
fn hide_app_window() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    if let Some(window) = app.keyWindow().or_else(|| app.mainWindow()) {
        window.orderOut(None);
        HIDDEN_APP_WINDOW.with(|slot| *slot.borrow_mut() = Some(window));
    }
}

#[cfg(target_os = "macos")]
fn show_app_window() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let hidden = HIDDEN_APP_WINDOW.with(|slot| slot.borrow_mut().take());
    if let Some(window) = hidden {
        window.makeKeyAndOrderFront(None);
    }
    app.activate();
}

fn main() {
    let app = application().with_quit_mode(QuitMode::LastWindowClosed);
    app.on_reopen(|cx| {
        #[cfg(target_os = "macos")]
        show_app_window();
        cx.refresh_windows();
        cx.activate(true);
    });
    app.run(|cx: &mut App| {
        #[cfg(target_os = "macos")]
        apply_macos_app_icon();
        cx.set_window_appearance(Some(WindowAppearance::Dark));
        let config = Rc::new(RefCell::new(Config::load_or_create()));

        let config_for_quit = config.clone();
        cx.on_action(move |_: &Quit, cx| {
            config_for_quit.borrow().save_now();
            cx.quit();
        });
        #[cfg(target_os = "macos")]
        cx.on_action(|_: &HideWindow, _cx| hide_app_window());
        #[cfg(target_os = "macos")]
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-w", HideWindow, None),
        ]);
        #[cfg(not(target_os = "macos"))]
        cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
        cx.set_menus([Menu::new("Doven").items([MenuItem::action("Quit Doven", Quit)])]);

        let bounds = launch_window_bounds(config.borrow().window_size(), cx);

        #[cfg(target_os = "macos")]
        let titlebar = Some(TitlebarOptions {
            title: None,
            appears_transparent: true,
            traffic_light_position: None,
        });
        // On Windows, `appears_transparent` makes GPUI remove the native
        // caption (WM_NCCALCSIZE) while keeping borderless resize hit
        // testing, so the app paints its own merged titlebar controls.
        #[cfg(target_os = "windows")]
        let titlebar = Some(TitlebarOptions {
            title: Some("Doven".into()),
            appears_transparent: true,
            traffic_light_position: None,
        });
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let titlebar = Some(TitlebarOptions {
            title: Some("Doven".into()),
            ..Default::default()
        });

        let window_config = config.clone();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar,
                // The header drags the window itself from GPUI mouse events.
                // Letting AppKit own titlebar drags makes it steal drags that
                // start inside the search box (breaking text selection) and
                // on macOS 27 `start_window_move()` does not move the window.
                app_owns_titlebar_drag: cfg!(target_os = "macos"),
                is_resizable: true,
                window_min_size: Some(size(px(MIN_WINDOW_W), px(MIN_WINDOW_H))),
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| ClusterDashboard::new(window, window_config, cx)),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    #[test]
    fn grid_columns_use_hysteresis_around_breakpoints() {
        // First render picks the natural layout.
        assert_eq!(stable_grid_columns(1240.0, 0), 3);
        assert_eq!(stable_grid_columns(720.0, 0), 2);

        // 2 → 3 breakpoint is 988, with a 32px dead-band on each side.
        assert_eq!(stable_grid_columns(1019.0, 2), 2);
        assert_eq!(stable_grid_columns(1020.0, 2), 3);
        assert_eq!(stable_grid_columns(980.0, 3), 3);
        assert_eq!(stable_grid_columns(956.0, 3), 3);
        assert_eq!(stable_grid_columns(955.0, 3), 2);

        // 3 → 4 breakpoint is 1322.
        assert_eq!(stable_grid_columns(1353.0, 3), 3);
        assert_eq!(stable_grid_columns(1354.0, 3), 4);
        assert_eq!(stable_grid_columns(1290.0, 4), 4);
        assert_eq!(stable_grid_columns(1289.0, 4), 3);

        // Large jumps can cross multiple breakpoints in one go.
        assert_eq!(stable_grid_columns(700.0, 4), 2);
        assert_eq!(stable_grid_columns(1500.0, 2), 4);
    }

    #[test]
    fn summary_columns_use_hysteresis_around_breakpoint() {
        assert_eq!(stable_summary_columns(1240.0, 0), 4);
        assert_eq!(stable_summary_columns(720.0, 0), 2);

        // 4 → 2 breakpoint is 1080, with a 32px dead-band.
        assert_eq!(stable_summary_columns(1048.0, 4), 4);
        assert_eq!(stable_summary_columns(1047.0, 4), 2);
        assert_eq!(stable_summary_columns(1111.0, 2), 2);
        assert_eq!(stable_summary_columns(1112.0, 2), 4);
    }

    #[test]
    fn service_search_matches_only_the_service_name() {
        assert!(service_matches_filters(
            "ingress-nginx-controller",
            "ingress-nginx",
            None,
            "ing"
        ));
        assert!(service_matches_filters(
            "ingress-nginx-controller",
            "ingress-nginx",
            None,
            "NGINX"
        ));

        // Type, namespace, and other fields are not part of the text search.
        assert!(!service_matches_filters(
            "metrics-server",
            "kube-system",
            None,
            "system"
        ));
        assert!(!service_matches_filters(
            "metrics-server",
            "kube-system",
            None,
            "clusterip"
        ));
        assert!(!service_matches_filters(
            "ingress-nginx-controller",
            "ingress-nginx",
            None,
            "production"
        ));

        // Empty query keeps every service in the selected namespace.
        assert!(service_matches_filters("volt", "production", None, ""));
        assert!(service_matches_filters(
            "volt",
            "production",
            Some("production"),
            ""
        ));
        assert!(!service_matches_filters(
            "volt",
            "production",
            Some("default"),
            ""
        ));

        // Namespace and name filters combine.
        assert!(service_matches_filters(
            "volt",
            "production",
            Some("production"),
            "vo"
        ));
        assert!(!service_matches_filters(
            "volt",
            "production",
            Some("production"),
            "metrics"
        ));
    }

    #[test]
    fn card_widths_never_overflow_their_row() {
        for content_w in 720..=2000 {
            for columns in 2..=4 {
                let width = grid_card_width(content_w as f32, columns);
                let gaps = GRID_GAP * (columns - 1) as f32;
                assert!(
                    columns as f32 * width + gaps <= content_w as f32,
                    "service grid overflows at content_w={content_w}, columns={columns}, width={width}"
                );
            }
            for columns in [2usize, 4usize] {
                let width = ((content_w as f32 - SUMMARY_GAP * (columns - 1) as f32)
                    / columns as f32)
                    .floor();
                let gaps = SUMMARY_GAP * (columns - 1) as f32;
                assert!(
                    columns as f32 * width + gaps <= content_w as f32,
                    "summary grid overflows at content_w={content_w}, columns={columns}, width={width}"
                );
            }
        }

        // Regression: 1116px window → 1076px content, 3 columns of 349px used
        // to round to 349.5px and wrap the third card onto its own row.
        assert_eq!(grid_card_width(1076.0, 3), 349.0);
        assert!(3.0 * 349.0 + 2.0 * GRID_GAP <= 1076.0);
    }

    #[test]
    fn layout_cards_packs_mixed_sizes_without_overlap() {
        let sizes = [
            CardSize::Compact,
            CardSize::Large,
            CardSize::Compact,
            CardSize::Compact,
            CardSize::Wide,
            CardSize::Compact,
        ];
        let columns = 4usize;
        let cell_w = 300.0;
        let (slots, total_h) = layout_cards(&sizes, columns, cell_w, GRID_GAP, SERVICE_H);
        assert_eq!(slots.len(), sizes.len());
        assert_eq!(slots[1].size, CardSize::Large);
        assert_eq!(slots[1].left, 300.0 + GRID_GAP);
        assert_eq!(slots[1].top, 0.0);
        assert_eq!(slots[1].width, 600.0 + GRID_GAP);
        assert_eq!(slots[1].height, 2.0 * SERVICE_H + GRID_GAP);

        let row_width = columns as f32 * cell_w + (columns - 1) as f32 * GRID_GAP;
        let mut max_bottom = 0.0f32;
        for (index, slot) in slots.iter().enumerate() {
            assert!(slot.left >= 0.0);
            assert!(slot.left + slot.width <= row_width + 0.001);
            assert!(slot.top >= 0.0);
            max_bottom = max_bottom.max(slot.top + slot.height);
            for (other_index, other) in slots.iter().enumerate().skip(index + 1) {
                let overlaps_x =
                    slot.left < other.left + other.width && other.left < slot.left + slot.width;
                let overlaps_y =
                    slot.top < other.top + other.height && other.top < slot.top + slot.height;
                assert!(
                    !(overlaps_x && overlaps_y),
                    "cards {index} and {other_index} overlap"
                );
            }
        }
        assert_eq!(total_h, max_bottom);
    }

    #[test]
    fn layout_cards_handles_single_column_and_empty_grid() {
        let (slots, total_h) = layout_cards(
            &[CardSize::Wide, CardSize::Large],
            1,
            320.0,
            GRID_GAP,
            SERVICE_H,
        );
        // Wide collapses to compact in one column; Large keeps its extra row.
        assert_eq!(slots[0].size, CardSize::Compact);
        assert_eq!(slots[0].width, 320.0);
        assert_eq!(slots[0].height, SERVICE_H);
        assert_eq!(slots[1].size, CardSize::Large);
        assert_eq!(slots[1].width, 320.0);
        assert_eq!(slots[1].height, 2.0 * SERVICE_H + GRID_GAP);
        assert_eq!(slots[1].top, SERVICE_H + GRID_GAP);
        assert_eq!(total_h, 3.0 * SERVICE_H + 2.0 * GRID_GAP);

        let (empty, height) = layout_cards(&[], 3, 320.0, GRID_GAP, SERVICE_H);
        assert!(empty.is_empty());
        assert_eq!(height, 0.0);
    }

    fn test_service(namespace: &str, name: &str) -> ServiceBox {
        ServiceBox {
            namespace: namespace.to_string(),
            name: name.to_string(),
            service_type: "ClusterIP".to_string(),
            pod_keys: Vec::new(),
            cpu_used_cores: 0.0,
            memory_used_bytes: 0.0,
            cpu_limit_cores: None,
            memory_limit_bytes: None,
            cpu_request_cores: None,
            memory_request_bytes: None,
        }
    }

    #[test]
    fn card_order_prefers_saved_order_and_reorders_before_target() {
        let services = vec![
            test_service("production", "a"),
            test_service("production", "b"),
            test_service("production", "c"),
            test_service("production", "d"),
        ];
        let saved = vec![
            "production/c".to_string(),
            "production/removed".to_string(),
            "production/c".to_string(),
        ];
        let mut order = full_card_order(&services, &saved);
        assert_eq!(
            order,
            vec![
                "production/c".to_string(),
                "production/a".to_string(),
                "production/b".to_string(),
                "production/d".to_string(),
            ]
        );

        assert!(move_card_before(&mut order, "production/d", "production/a"));
        assert_eq!(
            order,
            vec![
                "production/c".to_string(),
                "production/d".to_string(),
                "production/a".to_string(),
                "production/b".to_string(),
            ]
        );

        assert!(move_card_before(&mut order, "production/c", "production/a"));
        assert_eq!(
            order,
            vec![
                "production/d".to_string(),
                "production/c".to_string(),
                "production/a".to_string(),
                "production/b".to_string(),
            ]
        );

        assert!(!move_card_before(
            &mut order,
            "production/a",
            "production/a"
        ));
        assert!(!move_card_before(
            &mut order,
            "production/missing",
            "production/a"
        ));
    }

    #[test]
    fn resize_drag_snaps_to_size_presets() {
        let cell_w = 320.0;
        assert_eq!(
            resized_card_size(0.0, 0.0, cell_w, SERVICE_H, cell_w, 4),
            CardSize::Compact
        );
        assert_eq!(
            resized_card_size(cell_w, 0.0, cell_w, SERVICE_H, cell_w, 4),
            CardSize::Wide
        );
        assert_eq!(
            resized_card_size(0.0, SERVICE_H, cell_w, SERVICE_H, cell_w, 4),
            CardSize::Large
        );

        let large_w = 2.0 * cell_w + GRID_GAP;
        let large_h = 2.0 * SERVICE_H + GRID_GAP;
        assert_eq!(
            resized_card_size(0.0, 0.0, large_w, large_h, cell_w, 4),
            CardSize::Large
        );
        assert_eq!(
            resized_card_size(-cell_w, -SERVICE_H, large_w, large_h, cell_w, 4),
            CardSize::Compact
        );
        assert_eq!(
            resized_card_size(-100.0, -SERVICE_H, large_w, large_h, cell_w, 4),
            CardSize::Wide
        );

        // Single-column windows cannot pick Wide.
        assert_eq!(
            resized_card_size(cell_w, 0.0, cell_w, SERVICE_H, cell_w, 1),
            CardSize::Compact
        );
    }

    #[test]
    fn text_editing_boundaries_handle_unicode_and_words() {
        let text = "héllo ingress-nginx";
        // Char boundaries never split a multi-byte character.
        assert_eq!(clamp_char_boundary(text, 2), 1);
        assert_eq!(next_char_boundary(text, 1), 3);
        assert_eq!(prev_char_boundary(text, 3), 1);
        assert_eq!(next_char_boundary(text, 0), 1);
        assert_eq!(prev_char_boundary(text, 0), 0);
        assert_eq!(next_char_boundary(text, text.len()), text.len());

        // Option+Left/Right walk whole words around punctuation.
        let nginx = prev_word_boundary(text, text.len());
        assert_eq!(&text[nginx..], "nginx");
        let ingress = prev_word_boundary(text, nginx);
        assert_eq!(&text[ingress..ingress + 7], "ingress");
        let after_ingress = next_word_boundary(text, ingress);
        assert_eq!(&text[ingress..after_ingress], "ingress");
        let after_nginx = next_word_boundary(text, after_ingress);
        assert_eq!(&text[after_nginx - 5..after_nginx], "nginx");
    }
}
