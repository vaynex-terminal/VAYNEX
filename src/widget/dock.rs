//! Drag-and-drop docking helpers: where things are on screen.
//!
//! `probe` records the bounds of the element it is stacked on (tabs, the tab strip, pane grids)
//! when drawn, so a drag can work out the drop target without the widgets sending messages.
//! `zones` draws the drop feedback (an insertion line, a highlighted half) at window positions.
//! `screen` finds which of our windows is under the cursor, in that window's coordinates: the
//! window the drag started in keeps the mouse captured, so a drop on another window is only
//! known from the cursor's screen position.

use std::collections::HashMap;
use std::sync::Mutex;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Tree, Widget};
use iced::{Border, Color, Element, Length, Rectangle, Size, mouse, window};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    TabStrip,
    Tab(uuid::Uuid),
    /// A window's pane grid (main window: the active tab's charts).
    Grid(window::Id),
}

static BOUNDS: Mutex<Option<HashMap<Key, Rectangle>>> = Mutex::new(None);

pub fn bounds(key: Key) -> Option<Rectangle> {
    BOUNDS.lock().ok()?.as_ref()?.get(&key).copied()
}

fn record(key: Key, rect: Rectangle) {
    if let Ok(mut map) = BOUNDS.lock() {
        map.get_or_insert_with(HashMap::new).insert(key, rect);
    }
}

pub fn forget(key: Key) {
    if let Ok(mut map) = BOUNDS.lock()
        && let Some(map) = map.as_mut()
    {
        map.remove(&key);
    }
}

/// An invisible layer that records the bounds of the layer below it: `stack![content, probe(key)]`.
pub fn probe<'a, Message: 'a>(key: Key) -> Element<'a, Message> {
    Element::new(Probe { key })
}

struct Probe {
    key: Key,
}

impl<Message, Theme, Renderer: renderer::Renderer> Widget<Message, Theme, Renderer> for Probe {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn draw(
        &self,
        _tree: &Tree,
        _renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        record(self.key, layout.bounds());
    }
}

/// Drop feedback: filled rectangles (window coordinates) with a border.
pub fn zones<'a, Message: 'a>(rects: Vec<(Rectangle, Color)>) -> Element<'a, Message> {
    Element::new(Zones { rects })
}

struct Zones {
    rects: Vec<(Rectangle, Color)>,
}

impl<Message, Theme, Renderer: renderer::Renderer> Widget<Message, Theme, Renderer> for Zones {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        for (rect, color) in &self.rects {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: *rect,
                    border: Border {
                        color: Color { a: 0.9, ..*color },
                        width: if rect.width > 6.0 && rect.height > 6.0 {
                            2.0
                        } else {
                            0.0
                        },
                        radius: 3.0.into(),
                    },
                    ..renderer::Quad::default()
                },
                *color,
            );
        }
    }
}

/// Screen position of the cursor (physical pixels), where the platform tells it.
pub fn cursor() -> Option<(i32, i32)> {
    platform::cursor()
}

/// Our window under the screen point and the point in that window's layout coordinates.
/// `windows` maps our windows to their native handles; `ui_scale` is the app's own zoom.
pub fn locate(
    point: (i32, i32),
    windows: &HashMap<window::Id, u64>,
    ui_scale: f32,
) -> Option<(window::Id, iced::Point)> {
    platform::locate(point, windows, ui_scale)
}

/// Paints these windows now. On Windows the focused window asks for a paint every frame and
/// takes every paint turn, so our other windows (a pop-out, or the main window while a pop-out
/// is focused) would freeze until clicked: their live charts and drop feedback stop.
/// Called every frame with our windows' handles; a background thread paints the ones without
/// focus about 30 times a second (a paint sent from outside the event loop's own handler is
/// delivered, one asked for from inside it waits behind the focused window's).
pub fn keep_painting(handles: impl Iterator<Item = u64>) {
    static WINDOWS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
    static STARTED: std::sync::Once = std::sync::Once::new();
    if let Ok(mut windows) = WINDOWS.lock() {
        windows.clear();
        windows.extend(handles);
    }
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("vaynex-window-paint".into())
            .spawn(|| {
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(33));
                    let windows = WINDOWS.lock().map(|w| w.clone()).unwrap_or_default();
                    if windows.len() > 1 {
                        platform::repaint(windows.into_iter());
                    }
                }
            });
    });
}

/// The screen point in logical pixels, for placing a new window there.
pub fn logical(point: (i32, i32), windows: &HashMap<window::Id, u64>) -> iced::Point {
    platform::logical(point, windows)
}

/// The card that follows the mouse while a tab / chart is dragged, on every screen: a small
/// always-on-top window that never takes the focus (the dragging window keeps the mouse) and
/// lets the mouse through (drop targets are found under it). Shown / moved to the screen point
/// (physical pixels) with this text, hidden at the end of the drag.
pub fn ghost_show(title: &str, hint: &str, at: (i32, i32)) {
    platform::ghost_show(title, hint, at);
}

pub fn ghost_hide() {
    platform::ghost_hide();
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetCursorPos(point: *mut Point) -> i32;
        fn WindowFromPoint(point: Point) -> isize;
        fn GetAncestor(hwnd: isize, flags: u32) -> isize;
        fn ScreenToClient(hwnd: isize, point: *mut Point) -> i32;
        fn GetDpiForWindow(hwnd: isize) -> u32;
        fn RedrawWindow(
            hwnd: isize,
            rect: *const std::ffi::c_void,
            region: isize,
            flags: u32,
        ) -> i32;
        fn GetForegroundWindow() -> isize;
    }

    pub fn repaint(handles: impl Iterator<Item = u64>) {
        // SAFETY: handles of our windows; a stale one is rejected by the OS.
        let foreground = unsafe { GetForegroundWindow() };
        for hwnd in handles
            .map(|hwnd| hwnd as isize)
            .filter(|hwnd| *hwnd != foreground)
        {
            // RDW_INVALIDATE | RDW_UPDATENOW: WM_PAINT is sent before this returns
            unsafe { RedrawWindow(hwnd, std::ptr::null(), 0, 0x0001 | 0x0100) };
        }
    }

    const GA_ROOT: u32 = 2;

    pub fn cursor() -> Option<(i32, i32)> {
        let mut point = Point::default();
        // SAFETY: plain Win32 call writing into a local POINT.
        (unsafe { GetCursorPos(&mut point) } != 0).then_some((point.x, point.y))
    }

    fn dpi_scale(hwnd: isize) -> f32 {
        // SAFETY: returns 0 for an invalid handle.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
    }

    pub fn locate(
        point: (i32, i32),
        windows: &HashMap<window::Id, u64>,
        ui_scale: f32,
    ) -> Option<(window::Id, iced::Point)> {
        let screen = Point {
            x: point.0,
            y: point.1,
        };
        // SAFETY: handles come from the OS and are only compared / passed back to it.
        let root = unsafe { GetAncestor(WindowFromPoint(screen), GA_ROOT) };
        let (id, hwnd) = windows.iter().find(|(_, hwnd)| **hwnd as isize == root)?;
        let mut client = screen;
        // SAFETY: valid handle of one of our windows.
        if unsafe { ScreenToClient(*hwnd as isize, &mut client) } == 0 {
            return None;
        }
        let scale = dpi_scale(*hwnd as isize) * ui_scale.max(0.1);
        Some((
            *id,
            iced::Point::new(client.x as f32 / scale, client.y as f32 / scale),
        ))
    }

    pub fn logical(point: (i32, i32), windows: &HashMap<window::Id, u64>) -> iced::Point {
        let scale = windows
            .values()
            .next()
            .map(|hwnd| dpi_scale(*hwnd as isize))
            .unwrap_or(1.0);
        iced::Point::new(point.0 as f32 / scale, point.1 as f32 / scale)
    }

    // ---- the drag card ------------------------------------------------------------------

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct WndClassEx {
        size: u32,
        style: u32,
        wnd_proc: unsafe extern "system" fn(isize, u32, usize, isize) -> isize,
        cls_extra: i32,
        wnd_extra: i32,
        instance: isize,
        icon: isize,
        cursor: isize,
        background: isize,
        menu_name: *const u16,
        class_name: *const u16,
        icon_small: isize,
    }

    #[repr(C)]
    struct PaintStruct {
        hdc: isize,
        erase: i32,
        paint: Rect,
        restore: i32,
        inc_update: i32,
        reserved: [u8; 32],
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClassExW(class: *const WndClassEx) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class: *const u16,
            title: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: isize,
            menu: isize,
            instance: isize,
            param: *const std::ffi::c_void,
        ) -> isize;
        fn DefWindowProcW(hwnd: isize, msg: u32, w: usize, l: isize) -> isize;
        fn ShowWindowAsync(hwnd: isize, cmd: i32) -> i32;
        fn SetWindowPos(
            hwnd: isize,
            after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn BeginPaint(hwnd: isize, ps: *mut PaintStruct) -> isize;
        fn EndPaint(hwnd: isize, ps: *const PaintStruct) -> i32;
        fn FillRect(hdc: isize, rect: *const Rect, brush: isize) -> i32;
        fn FrameRect(hdc: isize, rect: *const Rect, brush: isize) -> i32;
        fn DrawTextW(hdc: isize, text: *const u16, len: i32, rect: *mut Rect, format: u32) -> i32;
        fn InvalidateRect(hwnd: isize, rect: *const Rect, erase: i32) -> i32;
        fn GetClientRect(hwnd: isize, rect: *mut Rect) -> i32;
        fn SetLayeredWindowAttributes(hwnd: isize, key: u32, alpha: u8, flags: u32) -> i32;
        fn GetDpiForSystem() -> u32;
        fn GetMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
    }

    #[repr(C)]
    struct Msg {
        hwnd: isize,
        message: u32,
        w: usize,
        l: isize,
        time: u32,
        pt: Point,
        private: u32,
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateSolidBrush(color: u32) -> isize;
        fn DeleteObject(object: isize) -> i32;
        fn SetTextColor(hdc: isize, color: u32) -> u32;
        fn SetBkMode(hdc: isize, mode: i32) -> i32;
        fn SelectObject(hdc: isize, object: isize) -> isize;
        fn CreateFontW(
            height: i32,
            width: i32,
            escapement: i32,
            orientation: i32,
            weight: i32,
            italic: u32,
            underline: u32,
            strike: u32,
            charset: u32,
            out_precision: u32,
            clip_precision: u32,
            quality: u32,
            pitch: u32,
            face: *const u16,
        ) -> isize;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> isize;
    }

    static GHOST: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
    static GHOST_TEXT: std::sync::Mutex<(String, String)> =
        std::sync::Mutex::new((String::new(), String::new()));
    static GHOST_SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    const fn rgb(r: u8, g: u8, b: u8) -> u32 {
        r as u32 | ((g as u32) << 8) | ((b as u32) << 16)
    }

    fn scale() -> f32 {
        // SAFETY: no arguments.
        let dpi = unsafe { GetDpiForSystem() };
        if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
    }

    unsafe extern "system" fn ghost_proc(hwnd: isize, msg: u32, w: usize, l: isize) -> isize {
        const WM_PAINT: u32 = 0x000F;
        const WM_NCHITTEST: u32 = 0x0084;
        const WM_MOUSEACTIVATE: u32 = 0x0021;
        match msg {
            // never under the mouse (HTTRANSPARENT), never activated (MA_NOACTIVATE)
            WM_NCHITTEST => -1,
            WM_MOUSEACTIVATE => 3,
            WM_PAINT => {
                let mut ps = PaintStruct {
                    hdc: 0,
                    erase: 0,
                    paint: Rect::default(),
                    restore: 0,
                    inc_update: 0,
                    reserved: [0; 32],
                };
                // SAFETY: the standard paint cycle of our own window.
                unsafe {
                    let hdc = BeginPaint(hwnd, &mut ps);
                    let mut rect = Rect::default();
                    GetClientRect(hwnd, &mut rect);
                    let back = CreateSolidBrush(rgb(30, 32, 40));
                    FillRect(hdc, &rect, back);
                    DeleteObject(back);
                    let accent = CreateSolidBrush(rgb(230, 57, 70));
                    FrameRect(hdc, &rect, accent);
                    let mut inner = Rect {
                        left: rect.left + 1,
                        top: rect.top + 1,
                        right: rect.right - 1,
                        bottom: rect.bottom - 1,
                    };
                    FrameRect(hdc, &inner, accent);
                    DeleteObject(accent);
                    SetBkMode(hdc, 1);
                    let k = scale();
                    let face = wide("Segoe UI");
                    let bold = CreateFontW(
                        -(15.0 * k) as i32,
                        0,
                        0,
                        0,
                        600,
                        0,
                        0,
                        0,
                        1,
                        0,
                        0,
                        5,
                        0,
                        face.as_ptr(),
                    );
                    let small = CreateFontW(
                        -(12.0 * k) as i32,
                        0,
                        0,
                        0,
                        400,
                        0,
                        0,
                        0,
                        1,
                        0,
                        0,
                        5,
                        0,
                        face.as_ptr(),
                    );
                    let (title, hint) = GHOST_TEXT.lock().map(|t| t.clone()).unwrap_or_default();
                    let pad = (10.0 * k) as i32;
                    inner = Rect {
                        left: rect.left + pad,
                        top: rect.top + (5.0 * k) as i32,
                        right: rect.right - pad,
                        bottom: rect.top + (24.0 * k) as i32,
                    };
                    let old = SelectObject(hdc, bold);
                    SetTextColor(hdc, rgb(235, 236, 240));
                    let t = wide(&title);
                    // DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX
                    DrawTextW(hdc, t.as_ptr(), -1, &mut inner, 0x0020 | 0x8000 | 0x0800);
                    SelectObject(hdc, small);
                    SetTextColor(hdc, rgb(160, 165, 178));
                    inner = Rect {
                        left: rect.left + pad,
                        top: rect.top + (25.0 * k) as i32,
                        right: rect.right - pad,
                        bottom: rect.bottom - (4.0 * k) as i32,
                    };
                    let h = wide(&hint);
                    DrawTextW(hdc, h.as_ptr(), -1, &mut inner, 0x0020 | 0x8000 | 0x0800);
                    SelectObject(hdc, old);
                    DeleteObject(bold);
                    DeleteObject(small);
                    EndPaint(hwnd, &ps);
                }
                0
            }
            // SAFETY: default handling of every other message.
            _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
        }
    }

    /// The card window, made once on a thread of its own that runs its message loop (the UI
    /// thread's loop does not reach a window made from the app's update).
    fn ghost_window() -> isize {
        let existing = GHOST.load(std::sync::atomic::Ordering::Relaxed);
        if existing != 0 {
            return existing;
        }
        static STARTED: std::sync::Once = std::sync::Once::new();
        let (tx, rx) = std::sync::mpsc::channel::<isize>();
        STARTED.call_once(move || {
            let _ = std::thread::Builder::new()
                .name("vaynex-drag-card".into())
                .spawn(move || {
                    let hwnd = create_ghost();
                    GHOST.store(hwnd, std::sync::atomic::Ordering::Relaxed);
                    let _ = tx.send(hwnd);
                    if hwnd == 0 {
                        return;
                    }
                    let mut msg = Msg {
                        hwnd: 0,
                        message: 0,
                        w: 0,
                        l: 0,
                        time: 0,
                        pt: Point::default(),
                        private: 0,
                    };
                    // SAFETY: the standard message loop of this thread's window.
                    while unsafe { GetMessageW(&mut msg, 0, 0, 0) } > 0 {
                        unsafe {
                            TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }
                });
        });
        rx.recv_timeout(std::time::Duration::from_millis(500))
            .unwrap_or_else(|_| GHOST.load(std::sync::atomic::Ordering::Relaxed))
    }

    fn create_ghost() -> isize {
        let class = wide("VaynexDragCard");
        // SAFETY: a plain popup window of our own class, created on the UI thread (whose
        // message loop dispatches its messages).
        let hwnd = unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let wc = WndClassEx {
                size: std::mem::size_of::<WndClassEx>() as u32,
                style: 0,
                wnd_proc: ghost_proc,
                cls_extra: 0,
                wnd_extra: 0,
                instance,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: std::ptr::null(),
                class_name: class.as_ptr(),
                icon_small: 0,
            };
            RegisterClassExW(&wc);
            let k = scale();
            // WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT
            let ex = 0x80 | 0x8 | 0x0800_0000 | 0x0008_0000 | 0x20;
            let hwnd = CreateWindowExW(
                ex,
                class.as_ptr(),
                class.as_ptr(),
                0x8000_0000, // WS_POPUP
                0,
                0,
                (250.0 * k) as i32,
                (46.0 * k) as i32,
                0,
                0,
                instance,
                std::ptr::null(),
            );
            if hwnd != 0 {
                SetLayeredWindowAttributes(hwnd, 0, 240, 2);
            }
            hwnd
        };
        hwnd
    }

    pub fn ghost_show(title: &str, hint: &str, at: (i32, i32)) {
        let hwnd = ghost_window();
        if hwnd == 0 {
            return;
        }
        let changed = match GHOST_TEXT.lock() {
            Ok(mut text) if text.0 != title || text.1 != hint => {
                *text = (title.to_owned(), hint.to_owned());
                true
            }
            _ => false,
        };
        let first = !GHOST_SHOWN.swap(true, std::sync::atomic::Ordering::Relaxed);
        // SAFETY: our own window. HWND_TOPMOST; SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW.
        unsafe {
            SetWindowPos(
                hwnd,
                -1,
                at.0,
                at.1,
                0,
                0,
                0x0001 | 0x0010 | 0x0040 | 0x4000,
            );
            if changed || first {
                InvalidateRect(hwnd, std::ptr::null(), 1);
            }
        }
    }

    pub fn ghost_hide() {
        if !GHOST_SHOWN.swap(false, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let hwnd = GHOST.load(std::sync::atomic::Ordering::Relaxed);
        if hwnd != 0 {
            // SAFETY: our own window; SW_HIDE.
            unsafe { ShowWindowAsync(hwnd, 0) };
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    use super::*;

    pub fn cursor() -> Option<(i32, i32)> {
        None
    }

    pub fn repaint(_handles: impl Iterator<Item = u64>) {}

    pub fn locate(
        _point: (i32, i32),
        _windows: &HashMap<window::Id, u64>,
        _ui_scale: f32,
    ) -> Option<(window::Id, iced::Point)> {
        None
    }

    pub fn logical(point: (i32, i32), _windows: &HashMap<window::Id, u64>) -> iced::Point {
        iced::Point::new(point.0 as f32, point.1 as f32)
    }

    pub fn ghost_show(_title: &str, _hint: &str, _at: (i32, i32)) {}

    pub fn ghost_hide() {}
}
