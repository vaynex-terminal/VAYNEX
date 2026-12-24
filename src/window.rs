use std::collections::HashMap;

use data::{ScaleFactor, layout::WindowSpec};
use iced::{Point, Size, Subscription, Task, window};

pub use iced::window::{Id, Position, Settings, close, open};

// Pop-out windows on every system (on Windows too: a chart on a second screen).
pub const MULTI_WINDOW_SUPPORTED: bool = true;

const DEFAULT_SCALE: f32 = 1.0;

#[derive(Debug, Clone, Copy)]
pub struct Window {
    pub id: Id,
    pub position: Option<Point>,
}

impl Window {
    pub fn new(id: Id) -> Self {
        Self { id, position: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowScaleFactor(f32);

impl WindowScaleFactor {
    pub fn new(value: f32) -> Self {
        Self(positive_scale_or_default(value))
    }

    pub fn value(self) -> f32 {
        self.0
    }
}

impl Default for WindowScaleFactor {
    fn default() -> Self {
        Self(DEFAULT_SCALE)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PixelRatio(f32);

impl PixelRatio {
    pub fn from_product(value: f32) -> Self {
        Self(positive_scale_or_default(value))
    }

    pub fn value(self) -> f32 {
        self.0
    }
}

impl Default for PixelRatio {
    fn default() -> Self {
        Self(DEFAULT_SCALE)
    }
}

#[derive(Debug, Default)]
pub struct WindowScaleFactors {
    factors: HashMap<Id, WindowScaleFactor>,
}

impl WindowScaleFactors {
    pub fn new(main_window: Id) -> Self {
        Self {
            factors: HashMap::from([(main_window, WindowScaleFactor::default())]),
        }
    }

    pub fn set(&mut self, window: Id, scale_factor: WindowScaleFactor) {
        self.factors.insert(window, scale_factor);
    }

    pub fn remove(&mut self, window: Id) {
        self.factors.remove(&window);
    }

    pub fn pixel_ratio_for_window(&self, window: Id, ui_scale_factor: ScaleFactor) -> PixelRatio {
        let window_scale_factor = self.factors.get(&window).copied().unwrap_or_default();

        PixelRatio::from_product(f32::from(ui_scale_factor) * window_scale_factor.value())
    }
}

fn positive_scale_or_default(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        DEFAULT_SCALE
    }
}

pub fn default_size() -> Size {
    WindowSpec::default().size()
}

#[derive(Debug, Clone, Copy)]
pub enum Event {
    Opened(window::Id, Option<Point>, Size),
    Moved(window::Id, Point),
    Resized(window::Id, Size),
    Closed(window::Id),
    Rescaled(window::Id, WindowScaleFactor),
    CloseRequested(window::Id),
}

pub fn events() -> Subscription<Event> {
    iced::event::listen_with(filtered_events)
}

fn filtered_events(
    event: iced::Event,
    _status: iced::event::Status,
    window: window::Id,
) -> Option<Event> {
    match &event {
        iced::Event::Window(iced::window::Event::Opened { position, size }) => {
            Some(Event::Opened(window, *position, *size))
        }
        iced::Event::Window(iced::window::Event::Moved(position)) => {
            Some(Event::Moved(window, *position))
        }
        iced::Event::Window(iced::window::Event::Resized(size)) => {
            Some(Event::Resized(window, *size))
        }
        iced::Event::Window(iced::window::Event::Closed) => Some(Event::Closed(window)),
        iced::Event::Window(iced::window::Event::Rescaled(scale_factor)) => Some(Event::Rescaled(
            window,
            WindowScaleFactor::new(*scale_factor),
        )),
        iced::Event::Window(iced::window::Event::CloseRequested) => {
            Some(Event::CloseRequested(window))
        }
        _ => None,
    }
}

pub fn scale_factor<M, F>(window_id: window::Id, message: F) -> Task<M>
where
    F: Fn(window::Id, WindowScaleFactor) -> M + Send + 'static,
    M: Send + 'static,
{
    iced::window::scale_factor(window_id)
        .map(move |value| message(window_id, WindowScaleFactor::new(value)))
}

/// Windows reports special geometry while a window is minimized or maximized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    Normal,
    Minimized,
    Maximized,
}

/// Whether the PC has memory left for the charts of one more tab nobody looks at yet (one with a
/// trade history takes some hundred MB); without it the tab opens when it is clicked.
pub fn memory_to_spare() -> bool {
    #[cfg(target_os = "windows")]
    {
        const NEEDED: u64 = 1 << 30;
        // MEMORYSTATUSEX: its size, the load, then seven sizes; [1] is the free memory
        #[repr(C)]
        struct Status {
            size: u32,
            load: u32,
            bytes: [u64; 7],
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GlobalMemoryStatusEx(status: *mut Status) -> i32;
        }
        let mut status = Status {
            size: std::mem::size_of::<Status>() as u32,
            load: 0,
            bytes: [0; 7],
        };
        // SAFETY: the structure has the layout and the size Windows documents
        unsafe { GlobalMemoryStatusEx(&mut status) == 0 || status.bytes[1] >= NEEDED }
    }
    #[cfg(not(target_os = "windows"))]
    true
}

#[cfg(target_os = "windows")]
pub fn placement(handle: Option<u64>) -> Placement {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn IsIconic(hwnd: isize) -> i32;
        fn IsZoomed(hwnd: isize) -> i32;
    }
    let Some(hwnd) = handle.map(|value| value as isize) else {
        return Placement::Normal;
    };
    // The handle is supplied by iced's window event for one of our own windows.
    unsafe {
        if IsIconic(hwnd) != 0 {
            Placement::Minimized
        } else if IsZoomed(hwnd) != 0 {
            Placement::Maximized
        } else {
            Placement::Normal
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn placement(_: Option<u64>) -> Placement {
    Placement::Normal
}

#[cfg(any(target_os = "windows", test))]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ScreenRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[cfg(any(target_os = "windows", test))]
impl ScreenRect {
    fn visible_title(self, work: Self, title_height: i32, minimum_width: i32) -> bool {
        let width = self.right.min(work.right) - self.left.max(work.left);
        let height = (self.top + title_height).min(work.bottom) - self.top.max(work.top);
        width >= minimum_width && height >= title_height / 2
    }

    fn fit_in(self, work: Self) -> Self {
        let width = (self.right - self.left).min(work.right - work.left);
        let height = (self.bottom - self.top).min(work.bottom - work.top);
        let left = self.left.clamp(work.left, work.right - width);
        let top = self.top.clamp(work.top, work.bottom - height);
        Self {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    }
}

/// Keep a saved title bar reachable when Windows starts on a different monitor setup.
#[cfg(target_os = "windows")]
pub fn recover_window_position(handle: u64) {
    #[repr(C)]
    struct MonitorInfo {
        size: u32,
        monitor: ScreenRect,
        work: ScreenRect,
        flags: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetWindowRect(hwnd: isize, rect: *mut ScreenRect) -> i32;
        fn GetDpiForWindow(hwnd: isize) -> u32;
        fn MonitorFromRect(rect: *const ScreenRect, flags: u32) -> isize;
        fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
        fn SetWindowPos(
            hwnd: isize,
            after: isize,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            flags: u32,
        ) -> i32;
    }

    const NEAREST_MONITOR: u32 = 2;
    const KEEP_Z_ORDER_AND_FOCUS: u32 = 0x0004 | 0x0010;
    if placement(Some(handle)) != Placement::Normal {
        return;
    }
    let hwnd = handle as isize;
    let mut rect = ScreenRect::default();
    let mut info = MonitorInfo {
        size: std::mem::size_of::<MonitorInfo>() as u32,
        monitor: ScreenRect::default(),
        work: ScreenRect::default(),
        flags: 0,
    };
    // All bounds come from Win32 in the same coordinate space. The handle
    // belongs to the window that just reported its creation or scale change.
    unsafe {
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return;
        }
        let dpi = GetDpiForWindow(hwnd).max(96) as i32;
        let title_height = 28 * dpi / 96;
        let title = ScreenRect {
            bottom: (rect.top + title_height).min(rect.bottom),
            ..rect
        };
        let monitor = MonitorFromRect(&title, NEAREST_MONITOR);
        if monitor == 0
            || GetMonitorInfoW(monitor, &mut info) == 0
            || rect.visible_title(info.work, title_height, dpi)
        {
            return;
        }
        let fitted = rect.fit_in(info.work);
        SetWindowPos(
            hwnd,
            0,
            fitted.left,
            fitted.top,
            fitted.right - fitted.left,
            fitted.bottom - fitted.top,
            KEEP_Z_ORDER_AND_FOCUS,
        );
    }
}

#[cfg(not(target_os = "windows"))]
pub fn recover_window_position(_: u64) {}

pub fn valid_geometry(spec: WindowSpec) -> bool {
    spec.width.is_finite()
        && spec.height.is_finite()
        && spec.width >= 800.0
        && spec.height >= 600.0
        && spec.pos_x.is_finite()
        && spec.pos_y.is_finite()
        && spec.pos_x > -30_000.0
        && spec.pos_y > -30_000.0
}

pub fn record_geometry(
    spec: &mut WindowSpec,
    position: Option<Point>,
    size: Option<Size>,
    placement: Placement,
) {
    match placement {
        Placement::Minimized => {}
        Placement::Maximized => spec.maximized = true,
        Placement::Normal => {
            let position = position.unwrap_or_else(|| spec.position());
            let size = size.unwrap_or_else(|| spec.size());
            let candidate = WindowSpec::from((&position, &size));
            if valid_geometry(candidate) {
                *spec = candidate;
            }
        }
    }
}

pub fn restored_position(spec: Option<WindowSpec>) -> Position {
    spec.filter(|spec| valid_geometry(*spec))
        .map_or(Position::Centered, |spec| {
            Position::Specific(spec.position())
        })
}

pub fn restored_size(spec: Option<WindowSpec>) -> Size {
    spec.filter(|spec| valid_geometry(*spec))
        .map_or_else(default_size, |spec| spec.size())
}

#[cfg(target_os = "linux")]
pub fn settings() -> Settings {
    Settings {
        platform_specific: iced::window::settings::PlatformSpecific {
            application_id: "com.vaynex.terminal".into(),
            ..Default::default()
        },
        min_size: Some(Size::new(800.0, 600.0)),
        ..Default::default()
    }
}

#[cfg(target_os = "macos")]
pub fn settings() -> Settings {
    use iced::window;

    Settings {
        platform_specific: window::settings::PlatformSpecific {
            title_hidden: true,
            titlebar_transparent: true,
            fullsize_content_view: true,
        },
        min_size: Some(Size::new(800.0, 600.0)),
        ..Default::default()
    }
}

#[cfg(target_os = "windows")]
pub fn settings() -> Settings {
    Settings {
        icon: Some(
            window::icon::from_rgba(
                include_bytes!("../assets/app-icon/windows-window.rgba").to_vec(),
                64,
                64,
            )
            .expect("embedded Windows window icon must be valid"),
        ),
        min_size: Some(Size::new(800.0, 600.0)),
        // shown once its first frame is painted (`cloak`): Windows paints an empty one white
        visible: false,
        ..Default::default()
    }
}

/// A window with this set is shown for the program (it paints) but not yet on the screen.
#[cfg(target_os = "windows")]
fn set_cloaked(handle: u64, cloaked: bool) {
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(hwnd: isize, attribute: u32, value: *const i32, size: u32) -> i32;
    }
    const DWMWA_CLOAK: u32 = 13;
    let value = i32::from(cloaked);
    // The handle is supplied by iced for one of our own windows; a closed one only fails.
    unsafe {
        DwmSetWindowAttribute(handle as isize, DWMWA_CLOAK, &value, 4);
    }
}

/// Keeps a new window off the screen until `uncloak`, or for three seconds at most.
#[cfg(target_os = "windows")]
pub fn cloak(handle: u64) {
    set_cloaked(handle, true);
    let _ = std::thread::Builder::new()
        .name("window-reveal".into())
        .spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(3));
            set_cloaked(handle, false);
        });
}

#[cfg(target_os = "windows")]
pub fn uncloak(handle: u64) {
    set_cloaked(handle, false);
}

/// Takes a window off the screen at once: while the program saves and ends it paints no more.
#[cfg(target_os = "windows")]
pub fn hide(handle: u64) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn ShowWindow(hwnd: isize, command: i32) -> i32;
    }
    const SW_HIDE: i32 = 0;
    // The handle is supplied by iced for one of our own windows.
    unsafe {
        ShowWindow(handle as isize, SW_HIDE);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn cloak(_: u64) {}
#[cfg(not(target_os = "windows"))]
pub fn uncloak(_: u64) {}
#[cfg(not(target_os = "windows"))]
pub fn hide(_: u64) {}

/// The windows whose content is about to be painted.
pub fn redraws() -> Subscription<Id> {
    iced::event::listen_raw(|event, _, window| {
        matches!(
            event,
            iced::Event::Window(iced::window::Event::RedrawRequested(_))
        )
        .then_some(window)
    })
}

#[cfg(test)]
mod placement_tests {
    use super::*;

    #[test]
    fn disconnected_monitor_and_clipped_title_fit_the_work_area() {
        let work = ScreenRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let detached = ScreenRect {
            left: 2420,
            top: -240,
            right: 3620,
            bottom: 560,
        };
        assert!(!detached.visible_title(work, 28, 96));
        let recovered = detached.fit_in(work);
        assert!(recovered.visible_title(work, 28, 96));
        assert_eq!(
            (
                recovered.left,
                recovered.top,
                recovered.right,
                recovered.bottom
            ),
            (720, 0, 1920, 800)
        );
        let left_monitor = ScreenRect {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1040,
        };
        let reachable = ScreenRect {
            left: -1600,
            top: 140,
            right: -400,
            bottom: 940,
        };
        assert!(reachable.visible_title(left_monitor, 42, 144));
        let oversized = ScreenRect {
            left: -3000,
            top: -200,
            right: 2600,
            bottom: 1500,
        }
        .fit_in(work);
        assert_eq!(
            (
                oversized.left,
                oversized.top,
                oversized.right,
                oversized.bottom
            ),
            (0, 0, 1920, 1040)
        );
    }

    #[test]
    fn minimized_and_maximized_events_keep_the_restore_rectangle() {
        let mut spec = WindowSpec::default();
        let restore = Size::new(1120.0, 760.0);
        let position = Point::new(-240.0, 55.0);
        record_geometry(&mut spec, Some(position), Some(restore), Placement::Normal);
        record_geometry(
            &mut spec,
            Some(Point::new(-8.0, -8.0)),
            Some(Size::new(1920.0, 1040.0)),
            Placement::Maximized,
        );
        assert!(spec.maximized);
        record_geometry(
            &mut spec,
            Some(Point::new(-32000.0, -32000.0)),
            Some(Size::ZERO),
            Placement::Minimized,
        );
        assert!(spec.maximized);
        assert_eq!(spec.size(), restore);
        assert_eq!(spec.position(), position);
        record_geometry(&mut spec, None, Some(restore), Placement::Normal);
        assert!(!spec.maximized);
        assert_eq!(spec.position(), position);
    }

    #[test]
    fn older_layouts_read_as_normal_and_invalid_restore_bounds_are_ignored() {
        let mut spec: WindowSpec =
            serde_json::from_str(r#"{"width":1024,"height":768,"pos_x":20,"pos_y":30}"#).unwrap();
        assert!(!spec.maximized);
        record_geometry(
            &mut spec,
            Some(Point::new(-32000.0, -32000.0)),
            Some(Size::ZERO),
            Placement::Normal,
        );
        assert_eq!(spec.size(), Size::new(1024.0, 768.0));
        assert_eq!(spec.position(), Point::new(20.0, 30.0));
    }
}
