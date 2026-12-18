#![windows_subsystem = "windows"]

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::Write;
use std::iter::once;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use dokohon::appearance::{self, BgFill};
use dokohon::config::{self, Config};
use dokohon::gdi_capture;
use dokohon::gemini::{
    plan_translation_jobs, GeminiTranslator, MockTranslator, TranslationJob, Translator,
    MAX_PARALLEL_TRANSLATIONS,
};
use dokohon::ocr;
use dokohon::text;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, GlobalFree, COLORREF, ERROR_ALREADY_EXISTS, HANDLE, HINSTANCE, HWND, LPARAM,
    LRESULT, POINT, RECT, SIZE, SYSTEMTIME, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection,
    CreateFontW, CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint,
    FillRect, GetDC, GetDIBits, GetStockObject, GetTextExtentExPointW, InvalidateRect, Rectangle,
    ReleaseDC, ScreenToClient, SelectObject, SetBkMode, SetBrushOrgEx, SetDIBits,
    SetStretchBltMode, SetTextColor, StretchBlt, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CALCRECT, DT_LEFT, DT_SINGLELINE, DT_TOP,
    DT_WORDBREAK, FF_DONTCARE, FW_NORMAL, HALFTONE, HBITMAP, HBRUSH, HDC, HFONT, HOLLOW_BRUSH,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, ReleaseCapture, SetCapture, SetFocus, HOT_KEY_MODIFIERS, VK_ESCAPE,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetClientRect, GetCursorPos, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, IsWindowVisible, LoadCursorW, LoadIconW, PeekMessageW,
    PostMessageW, PostQuitMessage, RegisterClassExW, SetForegroundWindow, SetWindowDisplayAffinity,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TrackPopupMenu, TranslateMessage,
    UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HCURSOR, HICON, HWND_TOPMOST,
    IDC_ARROW, IDI_APPLICATION, MF_STRING, MSG, PM_REMOVE, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE,
    SW_SHOW, TPM_RIGHTBUTTON, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WM_APP, WM_CLOSE,
    WM_COMMAND, WM_DESTROY, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_NULL, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WNDCLASSEXW, WNDPROC,
    WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_OVERLAPPED, WS_POPUP,
};

unsafe extern "system" {
    fn GetLocalTime(lpsystemtime: *mut SYSTEMTIME);
}

const CONFIG_TEMPLATE: &str = r#"# dokohon 設定。実際のファイルは %APPDATA%\dokohon\config.toml
# api_key は Google AI Studio で dokohon 専用に発行したキーを貼る（チャット等に貼らないこと）
api_key = ""
model = "gemini-3.5-flash-lite"
hotkey = "Ctrl+PrintScreen"
mock_translate = false
"#;

const WM_BLOCK_CHUNK: u32 = WM_APP + 1;
const WM_BLOCK_DONE: u32 = WM_APP + 2;
const WM_BLOCK_ERR: u32 = WM_APP + 3;
const WM_BLOCK_ALL_FAILED: u32 = WM_APP + 4;
const WM_TRAY_CALLBACK: u32 = WM_APP + 10;
const HOTKEY_ID: i32 = 1;
const TRAY_ICON_ID: u32 = 1;
const TRAY_MENU_QUIT: usize = 1001;
const CF_UNICODETEXT: u32 = 13;
const TEXT_PADDING: i32 = 8;
const PEN_WIDTH: i32 = 2;
const MIN_SELECTION_SIZE: i32 = 8;
const MIN_RESULT_WIDTH: i32 = 200;
const DEFAULT_RESULT_HEIGHT: i32 = 200;
const OVERLAY_ALPHA: u8 = 110;
/// The selection rectangle's line color (#E67E22). The line is drawn
/// into the selection overlay's own per-pixel-alpha surface and
/// presented with the dim in the same UpdateLayeredWindow frame, at
/// full opacity — one window, so the line can neither be dulled by
/// the dim's alpha (a plain LWA_ALPHA window blends everything drawn
/// on it) nor flicker against it (a second line window repainted out
/// of sync with the dim during drags).
fn selection_line_color() -> COLORREF {
    rgb(0xE6, 0x7E, 0x22)
}

/// Packed pixel of the selection surface for the dimmed backdrop.
/// Surface pixels are 32bpp BGRA (this u32 in little-endian byte
/// order): the overlay's backdrop color — the same near-black the
/// class brush used to paint — at OVERLAY_ALPHA.
fn dim_pixel() -> u32 {
    (OVERLAY_ALPHA as u32) << 24 | 0x000A_0A0A
}

/// Packed pixel of the selection line: #E67E22 at full opacity.
fn line_pixel() -> u32 {
    0xFF00_0000 | 0x00E6_7E22
}
/// Font scales tried by the fit rule, largest first (design: floor 50%).
const FIT_SCALES: [i32; 11] = [100, 95, 90, 85, 80, 75, 70, 65, 60, 55, 50];
/// Line pitch as a multiple of the font size (design: 1.5x).
const LINE_PITCH_FACTOR: f64 = 1.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl Rect {
    fn from_corners(a: POINT, b: POINT) -> Rect {
        let left = a.x.min(b.x);
        let top = a.y.min(b.y);
        Rect {
            x: left,
            y: top,
            w: a.x.max(b.x) - left,
            h: a.y.max(b.y) - top,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UiState {
    Normal,
    Dragging,
    ShowingTranslation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HotkeyOutcome {
    BeginSelection,
    CancelSelection,
    DismissTranslation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragOutcome {
    Ignored,
    Started,
    Completed(Option<Rect>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EscapeOutcome {
    CancelSelection,
    DismissTranslation,
    Nothing,
}

/// The selection interaction as an explicit state machine, matching
/// the original dokodemo-honyaku: the hotkey enters selection mode,
/// a mouse drag selects, and the hotkey toggles a shown translation.
///
/// Normal --hotkey--> Dragging (overlay up, no drag in progress yet)
/// Dragging --left down--> drag starts; the rectangle follows the mouse
/// Dragging (dragging) --left up--> ShowingTranslation (selection done),
/// or Normal when the rectangle is too small and is discarded
/// Dragging --hotkey/Esc--> Normal (selection cancelled)
/// ShowingTranslation --hotkey/Esc--> Normal (translation dismissed;
/// that same hotkey press never starts a new selection)
/// Right click during selection is swallowed and changes nothing,
/// as in the original.
#[derive(Clone, Copy)]
struct Interaction {
    state: UiState,
    start: Option<POINT>,
    current: POINT,
    /// Smallest drag (physical px) that counts as a selection. The
    /// app scales the logical MIN_SELECTION_SIZE by the display scale
    /// at startup; unit tests use the unscaled default.
    min_size: i32,
}

impl Default for Interaction {
    fn default() -> Self {
        Self {
            state: UiState::Normal,
            start: None,
            current: POINT { x: 0, y: 0 },
            min_size: MIN_SELECTION_SIZE,
        }
    }
}

impl Interaction {
    fn hotkey(&mut self) -> HotkeyOutcome {
        match self.state {
            UiState::Normal => {
                self.state = UiState::Dragging;
                self.start = None;
                HotkeyOutcome::BeginSelection
            }
            UiState::Dragging => {
                self.state = UiState::Normal;
                self.start = None;
                HotkeyOutcome::CancelSelection
            }
            UiState::ShowingTranslation => {
                self.state = UiState::Normal;
                HotkeyOutcome::DismissTranslation
            }
        }
    }

    /// Left button down starts the drag. Ignored outside selection mode.
    fn left_down(&mut self, cursor: POINT) -> DragOutcome {
        if self.state != UiState::Dragging {
            return DragOutcome::Ignored;
        }
        self.start = Some(cursor);
        self.current = cursor;
        DragOutcome::Started
    }

    /// The rectangle tracks the mouse only while a drag is in progress.
    fn mouse_move(&mut self, cursor: POINT) {
        if self.state == UiState::Dragging && self.start.is_some() {
            self.current = cursor;
        }
    }

    /// Left button up completes the drag: the completed rectangle is
    /// returned when it is big enough, and a too-small selection is
    /// discarded. A left up with no drag in progress is ignored.
    fn left_up(&mut self, cursor: POINT) -> DragOutcome {
        if self.state != UiState::Dragging {
            return DragOutcome::Ignored;
        }
        let Some(start) = self.start.take() else {
            return DragOutcome::Ignored;
        };
        self.current = cursor;
        let rect = Rect::from_corners(start, cursor);
        if rect.w >= self.min_size && rect.h >= self.min_size {
            self.state = UiState::ShowingTranslation;
            DragOutcome::Completed(Some(rect))
        } else {
            self.state = UiState::Normal;
            DragOutcome::Completed(None)
        }
    }

    fn escape(&mut self) -> EscapeOutcome {
        match self.state {
            UiState::Dragging => {
                self.state = UiState::Normal;
                self.start = None;
                EscapeOutcome::CancelSelection
            }
            UiState::ShowingTranslation => {
                self.state = UiState::Normal;
                EscapeOutcome::DismissTranslation
            }
            UiState::Normal => EscapeOutcome::Nothing,
        }
    }

    /// The result window was closed by other means (WM_CLOSE): the
    /// translation counts as dismissed.
    fn result_closed(&mut self) {
        if self.state == UiState::ShowingTranslation {
            self.state = UiState::Normal;
        }
    }
}

struct TransState {
    text: String,
    done: bool,
    error: Option<String>,
    generation: u64,
}

/// One paragraph block's overlay window and its translation state.
/// Coordinates are physical screen pixels. `rect` is the ORIGINAL
/// block rectangle — the fit rule may grow the window beyond it, never
/// this field. `cover` is the rectangle the window actually occupies:
/// `rect` grown vertically by appearance::cover_rect so the repaint
/// also hides glyph parts that stick out of the OCR rectangle, and —
/// when the fit rule expands sideways — grown horizontally beyond
/// `base_cover` (the cover as computed at setup, which the fit rule
/// restores whenever no sideways expansion is in effect). The text
/// layout stays anchored to `rect`'s vertical band; horizontally it
/// wraps inside [`layout_x`, `layout_x + layout_w`), which equals
/// `rect`'s span unless sideways expansion moved the left edge.
#[derive(Clone)]
struct BlockState {
    hwnd: isize,
    rect: Rect,
    cover: Rect,
    base_cover: Rect,
    /// Screen x of the text region's left edge (== rect.x unless the
    /// window expanded leftward).
    layout_x: i32,
    /// Width the text wraps at (== rect.w unless expanded sideways).
    layout_w: i32,
    source: String,
    /// Font size in physical px at 100% scale.
    font_px: i32,
    scale_percent: i32,
    /// HBITMAP handle for gradient background fills, 0 when flat.
    bg_bitmap: isize,
    bg_w: i32,
    bg_h: i32,
    bg_color: COLORREF,
    text_color: COLORREF,
    text: String,
    done: bool,
    failed: bool,
    /// Screen-coordinate rectangles inside this block's span whose
    /// original pixels are icons, not text (a slashed bell between
    /// two words, say): the background repaint would erase them, so
    /// the paint step restores their original pixels over the fill.
    preserve: Vec<Rect>,
}

/// The current session's captured pixels, retained so the fit rule
/// can re-derive a block's background when sideways expansion grows
/// its cover beyond the rectangle sampled at setup. Replaced on every
/// capture (which also dismisses the previous session's blocks).
struct RetainedCapture {
    pixels: Vec<u8>,
    width: i32,
    height: i32,
    /// Screen rectangle the capture came from (its top-left is the
    /// origin capture coordinates are relative to).
    origin: Rect,
}

/// The selection overlay's per-pixel-alpha surface: a 32-bit top-down
/// DIB section the size of the virtual screen, kept selected into a
/// memory DC. Every present rewrites the whole surface and pushes it
/// with UpdateLayeredWindow, so the dim and the drag rectangle always
/// land in the same frame — no second window to fall out of sync.
struct OverlaySurface {
    dc: isize,
    bitmap: isize,
    bits: usize,
    w: i32,
    h: i32,
}

struct AppState {
    cfg: Config,
    config_error: Option<String>,
    ui: Interaction,
    last_rect: Option<Rect>,
    trans: Arc<Mutex<TransState>>,
    blocks: Vec<BlockState>,
    /// On-screen rectangles of the blocks the content filter skipped
    /// in the current session. They have no window and are never
    /// translated, but the fit rule's downward growth must still
    /// treat them as occupied screen: their pixels are the original
    /// content the user asked to leave untouched.
    skipped_rects: Vec<Rect>,
    capture: Option<Arc<RetainedCapture>>,
    host_hwnd: isize,
    selection_hwnd: isize,
    selection_surface: Option<OverlaySurface>,
    result_hwnd: isize,
}

static APP: OnceLock<Mutex<AppState>> = OnceLock::new();
static FONT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn with<R>(f: impl FnOnce(&mut AppState) -> R) -> Option<R> {
    let state = APP.get()?;
    let mut guard = lock(state);
    Some(f(&mut guard))
}

fn set_trans(f: impl FnOnce(&mut TransState)) {
    if let Some(trans) = with(|s| s.trans.clone()) {
        f(&mut lock(&trans));
    }
}

fn trans_text() -> String {
    with(|s| lock(&s.trans).text.clone()).unwrap_or_default()
}

fn is_current_generation(wparam: WPARAM) -> bool {
    with(|s| lock(&s.trans).generation == wparam.0 as u64).unwrap_or(false)
}

fn format_log_line(now: &SYSTEMTIME, message: &str) -> String {
    format!(
        "{:02}:{:02}:{:02} {}",
        now.wHour, now.wMinute, now.wSecond, message
    )
}

fn log(message: &str) {
    let path = config::log_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut now = SYSTEMTIME::default();
    unsafe {
        GetLocalTime(&mut now);
    }
    let line = format_log_line(&now, message);
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(line.as_bytes());
        let _ = file.write_all(b"\n");
    }
}

fn redact(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_string()
    } else {
        text.replace(secret, "***")
    }
}

fn wide_array<const N: usize>(text: &str) -> [u16; N] {
    let mut out = [0u16; N];
    for (slot, unit) in out.iter_mut().zip(text.encode_utf16()) {
        *slot = unit;
    }
    out
}

fn text_units(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(once(0)).collect()
}

fn ensure_config_file() {
    let path = config::config_dir().join("config.toml");
    if path.exists() {
        return;
    }
    match std::fs::write(&path, CONFIG_TEMPLATE) {
        Ok(()) => log(&format!("config.toml created at {}", path.display())),
        Err(e) => log(&format!(
            "could not create config.toml at {}: {e}",
            path.display()
        )),
    }
}

fn rgb(red: u8, green: u8, blue: u8) -> COLORREF {
    COLORREF(red as u32 | (green as u32) << 8 | (blue as u32) << 16)
}

fn lparam_point(lparam: LPARAM) -> POINT {
    POINT {
        x: (lparam.0 as i16) as i32,
        y: ((lparam.0 >> 16) as i16) as i32,
    }
}

fn client_point(hwnd: HWND, lparam: LPARAM) -> POINT {
    let mut point = lparam_point(lparam);
    unsafe {
        let _ = ClientToScreen(Some(&hwnd), &mut point);
    }
    point
}

fn virtual_screen() -> Rect {
    unsafe {
        Rect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            w: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            h: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

/// Whether main() succeeded in declaring per-monitor v2 DPI
/// awareness before any window existed.
static DPI_AWARENESS_OK: AtomicBool = AtomicBool::new(false);

/// The primary display's scaling factor (DPI / 96): 2.0 at 200%.
/// Since the DPI-awareness fix every coordinate in the app is a
/// physical pixel; this factor survives ONLY to size the legacy
/// fixed-pixel UI constants (message window geometry and padding,
/// the drag discard threshold, the selection pen) so their on-screen
/// size matches what DPI virtualization used to make of them.
fn display_scale() -> f64 {
    let dpi = unsafe { GetDpiForSystem() };
    if dpi > 0 {
        dpi as f64 / 96.0
    } else {
        1.0
    }
}

fn scale_px(value: i32, scale: f64) -> i32 {
    (value as f64 * scale).round() as i32
}

/// A legacy logical-px constant expressed in physical px.
fn ui_px(value: i32) -> i32 {
    scale_px(value, display_scale())
}

/// The message window's text padding in physical px.
fn text_padding() -> i32 {
    ui_px(TEXT_PADDING)
}

fn font() -> HFONT {
    let mut ptr = FONT.load(Ordering::Relaxed);
    if ptr.is_null() {
        let created = unsafe {
            CreateFontW(
                -ui_px(16),
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET.0 as u32,
                OUT_DEFAULT_PRECIS.0 as u32,
                CLIP_DEFAULT_PRECIS.0 as u32,
                CLEARTYPE_QUALITY.0 as u32,
                DEFAULT_PITCH.0 as u32 | FF_DONTCARE.0 as u32,
                w!("BIZ UDPGothic"),
            )
        };
        ptr = created.0;
        FONT.store(ptr, Ordering::Relaxed);
    }
    HFONT(ptr)
}

/// A BIZ UDPGothic font at an explicit physical pixel size. Not cached:
/// the caller owns the handle and must DeleteObject it.
unsafe fn font_for(px: i32) -> HFONT {
    CreateFontW(
        -px.max(1),
        0,
        0,
        0,
        FW_NORMAL.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        DEFAULT_PITCH.0 as u32 | FF_DONTCARE.0 as u32,
        w!("BIZ UDPGothic"),
    )
}

/// Keep a window out of screen captures — except in verification builds
/// (feature `verify-capture`), where screenshots must see the overlays.
fn exclude_from_capture(hwnd: HWND) {
    if !cfg!(feature = "verify-capture") {
        unsafe {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        }
    }
}

unsafe fn register_class(
    hinstance: HINSTANCE,
    name: PCWSTR,
    label: &str,
    proc_: WNDPROC,
    brush: HBRUSH,
    cursor: HCURSOR,
) {
    let class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: proc_,
        hInstance: hinstance,
        hIcon: application_icon(),
        hCursor: cursor,
        hbrBackground: brush,
        lpszClassName: name,
        ..Default::default()
    };
    if RegisterClassExW(&class) == 0 {
        log(&format!(
            "registering window class {label} failed: error {}",
            GetLastError().0
        ));
    }
}

fn tray_icon_data(host: HWND, icon: HICON) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: host,
        uID: TRAY_ICON_ID,
        uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
        uCallbackMessage: WM_TRAY_CALLBACK,
        hIcon: icon,
        szTip: wide_array::<128>("dokohon"),
        ..Default::default()
    }
}

unsafe fn application_icon() -> HICON {
    // Resource id 1 is the application icon embedded by build.rs from
    // assets/dokohon.ico. Fall back to the generic application icon if
    // the resource cannot be loaded for any reason.
    if let Ok(instance) = GetModuleHandleW(None) {
        // MAKEINTRESOURCE(1)
        let instance: HINSTANCE = instance.into();
        if let Ok(icon) = LoadIconW(instance, PCWSTR(1 as *const u16)) {
            return icon;
        }
    }
    LoadIconW(None, IDI_APPLICATION).unwrap_or(HICON(std::ptr::null_mut()))
}

unsafe fn show_tray_menu(host: HWND) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    let _ = AppendMenuW(menu, MF_STRING, TRAY_MENU_QUIT, w!("終了"));
    let mut point = POINT { x: 0, y: 0 };
    let _ = GetCursorPos(&mut point);
    let _ = SetForegroundWindow(host);
    let _ = TrackPopupMenu(
        menu,
        TPM_RIGHTBUTTON,
        point.x,
        point.y,
        0,
        Some(&host),
        None,
    );
    let _ = DestroyMenu(menu);
    let _ = PostMessageW(Some(&host), WM_NULL, WPARAM(0), LPARAM(0));
}

unsafe fn quit(host: HWND) {
    let _ = Shell_NotifyIconW(NIM_DELETE, &tray_icon_data(host, application_icon()));
    let _ = DestroyWindow(host);
}

/// Discard hotkey presses that arrived while capture+OCR blocked this
/// (UI) thread. WM_HOTKEY is a posted message, so a press made during
/// the synchronous processing sits in the queue; delivered the moment
/// the loop resumes, it would meet the state already at
/// ShowingTranslation and instantly toggle off a translation the user
/// has not even seen. Presses made after the drain dispatch normally.
/// Returns how many were discarded. UI thread only.
fn drain_pending_hotkey_presses() -> usize {
    let mut drained = 0;
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, WM_HOTKEY, WM_HOTKEY, PM_REMOVE).as_bool() {
            // The only hotkey this thread ever registers is HOTKEY_ID.
            if msg.wParam.0 == HOTKEY_ID as usize {
                drained += 1;
            }
        }
    }
    drained
}

/// Startup notification for a hotkey that could not be registered.
/// Without it the failure is invisible: the tray icon looks normal
/// while the app never reacts to its only invocation.
fn hotkey_registration_failure_message(hotkey: &str) -> String {
    format!(
        "ホットキー（{hotkey}）を登録できませんでした。他のアプリが既に使用している可能性があります。dokohon はこのホットキーに反応しません。"
    )
}

fn handle_hotkey() {
    let Some(outcome) = with(|s| s.ui.hotkey()) else {
        return;
    };
    match outcome {
        HotkeyOutcome::BeginSelection => unsafe { show_selection_overlay() },
        HotkeyOutcome::CancelSelection => unsafe {
            let _ = ReleaseCapture();
            hide_selection_overlay()
        },
        HotkeyOutcome::DismissTranslation => dismiss_translation_ui(),
    }
}

unsafe fn hide_selection_overlay() {
    let Some(raw) = with(|s| s.selection_hwnd) else {
        return;
    };
    let overlay = HWND(raw as *mut c_void);
    if !overlay.is_invalid() {
        let _ = ShowWindow(overlay, SW_HIDE);
    }
}

unsafe fn hide_result_window() {
    let Some(raw) = with(|s| s.result_hwnd) else {
        return;
    };
    let hwnd = HWND(raw as *mut c_void);
    if !hwnd.is_invalid() {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

unsafe fn show_selection_overlay() {
    let Some(raw) = with(|s| s.selection_hwnd) else {
        return;
    };
    let overlay = HWND(raw as *mut c_void);
    if overlay.is_invalid() {
        log("selection overlay is unavailable (its window could not be created)");
        return;
    }
    let screen = virtual_screen();
    unsafe {
        let _ = SetWindowPos(
            overlay,
            Some(&HWND_TOPMOST),
            screen.x,
            screen.y,
            screen.w,
            screen.h,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        );
        exclude_from_capture(overlay);
        if ensure_selection_surface(screen.w, screen.h) {
            present_selection_overlay();
        }
        let _ = ShowWindow(overlay, SW_SHOW);
        let _ = SetForegroundWindow(overlay);
        let _ = SetFocus(Some(&overlay));
    }
}

/// Create the overlay surface for a `w` x `h` virtual screen, or
/// recreate it when the size changed. On failure the previous surface
/// (if any) is kept and false is returned.
unsafe fn ensure_selection_surface(w: i32, h: i32) -> bool {
    let current = with(|s| s.selection_surface.as_ref().map(|sf| (sf.w, sf.h))).flatten();
    if current == Some((w, h)) {
        return true;
    }
    let dc = CreateCompatibleDC(None);
    if dc.is_invalid() {
        log("selection surface DC creation failed");
        return false;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: 40,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let bitmap = match CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0)
    {
        Ok(bitmap) if !bitmap.is_invalid() && !bits.is_null() => bitmap,
        _ => {
            let _ = DeleteDC(dc);
            log("selection surface DIB creation failed");
            return false;
        }
    };
    let _ = SelectObject(dc, bitmap);
    let old = with(|s| {
        s.selection_surface.replace(OverlaySurface {
            dc: dc.0 as isize,
            bitmap: bitmap.0 as isize,
            bits: bits as usize,
            w,
            h,
        })
    })
    .flatten();
    if let Some(old) = old {
        // Deleting the DC first unselects the old bitmap from it, so
        // the bitmap itself can then be deleted safely.
        let _ = DeleteDC(HDC(old.dc as *mut c_void));
        let _ = DeleteObject(HBITMAP(old.bitmap as *mut c_void));
    }
    true
}

/// Fill the whole selection surface with the dim pixel.
fn fill_dim(bits: *mut u32, count: usize) {
    unsafe {
        std::slice::from_raw_parts_mut(bits, count).fill(dim_pixel());
    }
}

/// Normalize the drag rectangle's bounding box after GDI drew the
/// rectangle into the surface DC: GDI writes the pen's RGB but does
/// not maintain the DIB's alpha byte, so pixels whose RGB is exactly
/// the line color become the fully opaque line pixel and every other
/// pixel in the box is reset to the exact dim pixel. GDI solid-pen
/// drawing is not antialiased, so line pixels match exactly; outside
/// the box nothing was drawn and the dim fill stands untouched.
fn normalize_rect_alpha(bits: &mut [u32], w: i32, h: i32, bbox: Rect) {
    let line_rgb = line_pixel() & 0x00FF_FFFF;
    let x0 = bbox.x.max(0);
    let y0 = bbox.y.max(0);
    let x1 = (bbox.x + bbox.w).min(w);
    let y1 = (bbox.y + bbox.h).min(h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for y in y0..y1 {
        let row = (y * w) as usize;
        for x in x0..x1 {
            let pixel = &mut bits[row + x as usize];
            *pixel = if *pixel & 0x00FF_FFFF == line_rgb {
                line_pixel()
            } else {
                dim_pixel()
            };
        }
    }
}

/// Rewrite the selection surface (dim everywhere, plus the drag
/// rectangle while dragging) and present it in one
/// UpdateLayeredWindow call, so a frame never shows the dim and the
/// line out of sync.
unsafe fn present_selection_overlay() {
    let Some(raw) = with(|s| s.selection_hwnd) else {
        return;
    };
    let overlay = HWND(raw as *mut c_void);
    if overlay.is_invalid() {
        return;
    }
    let Some((dc_raw, bits_raw, w, h, dragging, start, current)) = with(|s| {
        s.selection_surface.as_ref().map(|sf| {
            (
                sf.dc,
                sf.bits,
                sf.w,
                sf.h,
                s.ui.state == UiState::Dragging,
                s.ui.start,
                s.ui.current,
            )
        })
    })
    .flatten() else {
        return;
    };
    let dc = HDC(dc_raw as *mut c_void);
    let count = (w * h) as usize;
    fill_dim(bits_raw as *mut u32, count);
    if dragging {
        if let Some(start) = start {
            let mut a = start;
            let mut b = current;
            let _ = ScreenToClient(Some(&overlay), &mut a);
            let _ = ScreenToClient(Some(&overlay), &mut b);
            let rect = Rect::from_corners(a, b);
            let pen = CreatePen(PS_SOLID, ui_px(PEN_WIDTH), selection_line_color());
            let previous_pen = SelectObject(dc, pen);
            let previous_brush = SelectObject(dc, GetStockObject(HOLLOW_BRUSH));
            let _ = Rectangle(dc, rect.x, rect.y, rect.x + rect.w, rect.y + rect.h);
            SelectObject(dc, previous_brush);
            SelectObject(dc, previous_pen);
            let _ = DeleteObject(pen);
            let pw = ui_px(PEN_WIDTH);
            let bits = std::slice::from_raw_parts_mut(bits_raw as *mut u32, count);
            normalize_rect_alpha(
                bits,
                w,
                h,
                Rect {
                    x: rect.x - pw,
                    y: rect.y - pw,
                    w: rect.w + pw * 2,
                    h: rect.h + pw * 2,
                },
            );
        }
    }
    let screen = virtual_screen();
    let position = POINT {
        x: screen.x,
        y: screen.y,
    };
    let size = SIZE { cx: w, cy: h };
    let source = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = UpdateLayeredWindow(
        overlay,
        HDC::default(),
        Some(&position),
        Some(&size),
        dc,
        Some(&source),
        COLORREF(0),
        Some(&blend),
        ULW_ALPHA,
    );
}

/// The height a wrapped text actually occupies: full line pitch
/// between lines, but the last line needs only its glyph height —
/// there is no following line to leave pitch room for. Measuring
/// with a full pitch for the last line too would overstate the
/// height by half a line and make the fit rule shrink (or grow) for
/// text that in fact fits the block exactly.
fn text_height(line_count: usize, px: i32, pitch: i32) -> i32 {
    if line_count == 0 {
        0
    } else {
        (line_count as i32 - 1) * pitch + px
    }
}

/// Tighten the fit rule's sideways-expansion bounds by the blocks
/// sharing `rect`'s rows: on each side, the nearest obstacle edge on
/// that side (the right edge of a block ending at or before `rect`
/// starts, the left edge of a block starting at or after `rect` ends).
/// An obstacle that overlaps `rect` horizontally counts on BOTH
/// sides — its edges land inside `rect`, so the budgets measured
/// from the cover come out negative and the expansion stage declines
/// (negative rooms are clamped by `expansion_side`): original pixels
/// interleaved with the block's own rectangle leave no safe sideways
/// room at all. Obstacles in other rows do not count. The result
/// never widens the hard bounds: a neighbour's repaint — above all a
/// block the content filter skipped, whose pixels are original
/// screen content — must stay uncovered, exactly as the downward
/// stage already guarantees.
fn sideways_obstacle_bounds(
    rect: Rect,
    obstacles: &[Rect],
    hard_left: i32,
    hard_right: i32,
) -> (i32, i32) {
    let mut left = hard_left;
    let mut right = hard_right;
    for o in obstacles {
        if o.y >= rect.y + rect.h || rect.y >= o.y + o.h {
            continue;
        }
        if o.x + o.w <= rect.x {
            left = left.max(o.x + o.w);
        } else if o.x >= rect.x + rect.w {
            right = right.min(o.x);
        } else {
            left = left.max(o.x + o.w);
            right = right.min(o.x);
        }
    }
    (left, right)
}

/// The top edge of the nearest block below `rects[i]` whose horizontal
/// range overlaps it — the fit rule's collision limit for block i.
fn next_block_top(rects: &[Rect], i: usize) -> Option<i32> {
    let me = rects.get(i)?;
    rects
        .iter()
        .enumerate()
        .filter(|(j, r)| *j != i && r.y > me.y && r.x < me.x + me.w && me.x < r.x + r.w)
        .map(|(_, r)| r.y)
        .min()
}

/// Average RGB of a BGRA pixel buffer (used as the fallback fill color
/// for gradient blocks whose bitmap could not be created).
fn average_bgra_rgb(pixels: &[u8]) -> [u8; 3] {
    let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
    for chunk in pixels.chunks_exact(4) {
        b += chunk[0] as u64;
        g += chunk[1] as u64;
        r += chunk[2] as u64;
        n += 1;
    }
    if n == 0 {
        return [0, 0, 0];
    }
    [
        ((r + n / 2) / n) as u8,
        ((g + n / 2) / n) as u8,
        ((b + n / 2) / n) as u8,
    ]
}

fn capture_and_translate(rect: Rect) {
    // Invalidate the previous session before anything else: its workers
    // must never pass the generation check against this session's blocks,
    // neither during capture/OCR nor in the interval between the new
    // blocks being installed and start_block_translations running.
    set_trans(|t| t.generation += 1);
    dismiss_blocks();
    with(|s| s.last_rect = Some(rect));
    std::thread::sleep(Duration::from_millis(30));

    // The selection rectangle arrives in physical screen pixels (the
    // process is per-monitor DPI aware, so the drag, the windows and
    // the capture all share that one space — no conversion anywhere).
    let captured = match gdi_capture::capture_rect(rect.x, rect.y, rect.w, rect.h) {
        Ok(captured) => captured,
        Err(e) => {
            log(&format!("capture failed: {e}"));
            return show_message(format!("キャプチャに失敗しました: {e}"));
        }
    };
    // Retain the pixels for the fit rule: sideways expansion needs to
    // re-derive a background for a cover wider than the setup one.
    with(|s| {
        s.capture = Some(Arc::new(RetainedCapture {
            pixels: captured.pixels.clone(),
            width: captured.width,
            height: captured.height,
            origin: rect,
        }))
    });
    let lines = match ocr::recognize_lines_en(&captured.bmp) {
        Ok(lines) => lines,
        Err(e) => {
            log(&format!("ocr failed: {e}"));
            return show_message(format!("OCRに失敗しました: {e}"));
        }
    };
    // Icon cleanup at intake: OCR has no icon concept, so toolbar
    // logos and button glyphs come back as "words" ("A", "'t") that
    // stretch their line's rectangle across the real icons beside
    // the text — which the repaint then erases — and poison the
    // line's text-color vote. Drop the words the pixel evidence
    // convicts before any geometry is derived from them.
    let (lines, dropped_icon_words) =
        appearance::drop_icon_words(&captured.pixels, captured.width, captured.height, lines);
    // Capture and OCR ran synchronously on this thread: a hotkey press
    // made during them is still queued and would be delivered as soon
    // as the message loop resumes — toggling off the translation that
    // is about to be shown. Discard those; presses from here on act
    // normally.
    let drained = drain_pending_hotkey_presses();
    if drained > 0 {
        log(&format!(
            "discarded {drained} hotkey press(es) made during capture/OCR"
        ));
    }
    let blocks = appearance::group_lines(&lines);
    // Grouping is geometry-only: a colored line whose geometry keeps
    // it inside a paragraph block (a blue heading close under/over
    // white body text, a link-colored line) would share the block's
    // single voted text color and lose its own. Split blocks wherever
    // consecutive lines change ink color materially, so each run
    // votes its own color.
    let blocks = appearance::split_blocks_by_line_color(
        &captured.pixels,
        captured.width,
        captured.height,
        &lines,
        blocks,
    );
    // Content filter: not every OCR block is text worth translating.
    // Digit/symbol-only chunks (resource counters, "58/100"),
    // roman-numeral tier labels and blocks that already contain
    // Japanese are left completely untouched — no window, no API
    // call — so selecting a whole game screen translates only the
    // real text on it. The full list stays in `all_blocks` and keeps
    // bounding the kept blocks' covers below: a skipped block's
    // pixels are original screen content that must stay visible, so
    // no neighbour's repaint or growth may cover them either.
    let all_blocks = blocks;
    let keep: Vec<bool> = all_blocks
        .iter()
        .map(|b| text::is_translatable_text(&b.text))
        .collect();
    let kept_indices: Vec<usize> = keep
        .iter()
        .enumerate()
        .filter(|(_, k)| **k)
        .map(|(i, _)| i)
        .collect();
    let mut skipped_rects: Vec<Rect> = all_blocks
        .iter()
        .zip(&keep)
        .filter(|(_, k)| !**k)
        .map(|(b, _)| Rect {
            x: rect.x + b.x,
            y: rect.y + b.y,
            w: b.w,
            h: b.h,
        })
        .collect();
    if !skipped_rects.is_empty() {
        log(&format!(
            "skipped {} block(s) that are not translatable text",
            skipped_rects.len()
        ));
    }
    // Words the intake cleanup convicted as icons (a toolbar logo
    // read as "A") are known icon territory: their rectangles join
    // the skipped set so cover extension and fit growth stop at
    // them like at any other obstacle.
    if !dropped_icon_words.is_empty() {
        log(&format!(
            "dropped {} icon word(s) at OCR intake; keeping their pixels uncovered",
            dropped_icon_words.len()
        ));
        skipped_rects.extend(dropped_icon_words.iter().map(|w| Rect {
            x: rect.x + w.x,
            y: rect.y + w.y,
            w: w.w,
            h: w.h,
        }));
    }
    let blocks: Vec<appearance::Block> = kept_indices
        .iter()
        .map(|&i| all_blocks[i].clone())
        .collect();
    if blocks.is_empty() {
        log("no translatable text found in the selection");
        return show_message("テキストが見つかりませんでした".to_string());
    }
    // Same config-error semantics as the old single-window flow: a parse
    // error is surfaced before any window is created.
    let Some(config_error) = with(|s| {
        s.config_error
            .clone()
            .filter(|_| !s.cfg.mock_translate && s.cfg.api_key.is_empty())
    }) else {
        return;
    };
    if let Some(e) = config_error {
        return show_message(format!("config.toml の解析に失敗しました: {e}"));
    }
    log(&format!(
        "{} blocks from {} OCR lines",
        blocks.len(),
        lines.len()
    ));

    // Build the block states: appearance from the captured pixels.
    // Block rectangles are capture-image offsets from the selection's
    // origin; on screen they sit at selection origin + offset, still
    // in physical pixels.
    let mut states: Vec<BlockState> = Vec::new();
    let mut sampled_colors: Vec<[u8; 3]> = Vec::new();
    let mut sampled_bgs: Vec<[u8; 3]> = Vec::new();
    // Every OCR word rectangle in the capture: non-word ink is
    // measured against these (an icon's pixels are the ones no
    // word owns).
    let all_words: Vec<ocr::OcrWord> = lines.iter().flat_map(|l| l.words.iter().cloned()).collect();
    // Icon clusters found beside the kept blocks, in screen
    // coordinates: original content the fit rule must not grow
    // over, appended to `skipped_rects` once the states are built.
    let mut icon_obstacles: Vec<Rect> = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        // The background cover: the block rect grown by cover_rect so
        // glyph tops that overshoot the OCR rectangles are repainted
        // too. Neighbours in reading order bound the growth — taken
        // from `all_blocks`, so blocks the content filter skipped
        // bound the growth exactly as before and stay uncovered.
        let orig = kept_indices[index];
        let prev_bottom = orig
            .checked_sub(1)
            .map(|p| all_blocks[p].y + all_blocks[p].h);
        let next_top = all_blocks.get(orig + 1).map(|n| n.y);
        let cover = appearance::cover_rect(
            block,
            prev_bottom,
            next_top,
            captured.width,
            captured.height,
        );
        // Sideways: glyphs the OCR word rectangles lost entirely
        // (measured on synthetic diacritics: whole trailing words
        // without rectangles) can stick out past the block's sides.
        // Follow the actual ink, capped by the nearest block that
        // overlaps this block's rows on each side.
        let left_limit = all_blocks
            .iter()
            .enumerate()
            .filter(|(j, o)| {
                *j != orig && o.y < block.y + block.h && block.y < o.y + o.h && o.x + o.w <= block.x
            })
            .map(|(_, o)| o.x + o.w)
            .max();
        let right_limit = all_blocks
            .iter()
            .enumerate()
            .filter(|(j, o)| {
                *j != orig
                    && o.y < block.y + block.h
                    && block.y < o.y + o.h
                    && o.x >= block.x + block.w
            })
            .map(|(_, o)| o.x)
            .min();
        // Icons sharing this block's row band: ink no word owns.
        // Clusters inside the span become preserved strips (the
        // repaint restores their original pixels); clusters beside
        // the block become obstacles that bound the sideways cover
        // extension below and the fit rule's growth later — the
        // same protection skipped blocks already had. The
        // background is sampled from the unextended cover for this;
        // the appearance vote below re-samples on the final cover.
        let pre = appearance::analyze_cover(
            &captured.pixels,
            captured.width,
            captured.height,
            block,
            &cover,
        );
        let (strips, obstacles) = appearance::non_word_ink_clusters(
            &captured.pixels,
            captured.width,
            captured.height,
            block,
            &pre.bg,
            &cover,
            appearance::bg_average(&pre.bg),
            &all_words,
            &all_blocks,
        );
        let preserve: Vec<Rect> = strips
            .iter()
            .map(|s| Rect {
                x: rect.x + s.x,
                y: rect.y + s.y,
                w: s.w,
                h: s.h,
            })
            .collect();
        icon_obstacles.extend(obstacles.iter().map(|o| Rect {
            x: rect.x + o.x,
            y: rect.y + o.y,
            w: o.w,
            h: o.h,
        }));
        let mut left_limit = left_limit;
        let mut right_limit = right_limit;
        for o in &obstacles {
            if o.x + o.w <= block.x {
                left_limit = Some(left_limit.map_or(o.x + o.w, |l| l.max(o.x + o.w)));
            } else if o.x >= block.x + block.w {
                right_limit = Some(right_limit.map_or(o.x, |r| r.min(o.x)));
            }
        }
        let cover = appearance::extend_cover_to_ink(
            &captured.pixels,
            captured.width,
            captured.height,
            block,
            &cover,
            left_limit,
            right_limit,
        );
        let sampled = appearance::analyze_cover(
            &captured.pixels,
            captured.width,
            captured.height,
            block,
            &cover,
        );
        sampled_colors.push(sampled.text_color);
        sampled_bgs.push(appearance::bg_average(&sampled.bg));
        let on_screen = Rect {
            x: rect.x + block.x,
            y: rect.y + block.y,
            w: block.w,
            h: block.h,
        };
        let cover_on_screen = Rect {
            x: rect.x + cover.x,
            y: rect.y + cover.y,
            w: cover.w,
            h: cover.h,
        };
        let (bg_bitmap, bg_color) = match &sampled.bg {
            BgFill::Flat(color) => (0, rgb(color[0], color[1], color[2])),
            BgFill::Gradient(fill) => {
                let average = average_bgra_rgb(fill);
                let bitmap = unsafe { create_gradient_bitmap(fill, cover.w, cover.h) }.unwrap_or(0);
                (bitmap, rgb(average[0], average[1], average[2]))
            }
        };
        states.push(BlockState {
            hwnd: 0,
            rect: on_screen,
            cover: cover_on_screen,
            base_cover: cover_on_screen,
            layout_x: on_screen.x,
            layout_w: on_screen.w,
            source: block.text.clone(),
            font_px: appearance::font_px_for(block.line_height),
            scale_percent: 100,
            bg_bitmap,
            bg_w: cover.w,
            bg_h: cover.h,
            bg_color,
            text_color: rgb(
                sampled.text_color[0],
                sampled.text_color[1],
                sampled.text_color[2],
            ),
            text: String::new(),
            done: false,
            failed: false,
            preserve,
        });
    }

    // List-like selections (app sidebars, channel lists, menus)
    // render their rows at one shared size and text color instead of
    // each row's own sampled values, which read as ragged jitter on
    // a list. Document-like selections get no plan and keep the
    // per-block reproduction exactly as before.
    if let Some(plan) = appearance::plan_list_unification(&blocks, &sampled_colors, &sampled_bgs) {
        let unified = plan.members.iter().filter(|m| **m).count();
        for (state, member) in states.iter_mut().zip(&plan.members) {
            if *member {
                state.font_px = plan.font_px;
                state.text_color = rgb(plan.text_color[0], plan.text_color[1], plan.text_color[2]);
            }
        }
        log(&format!(
            "list-like selection: unified {unified} rows at {}px, color {:?}",
            plan.font_px, plan.text_color
        ));
    }

    // Show the windows background-first: the English disappears under
    // the repainted background, then translations stream in.
    unsafe {
        // Create the windows bottom-block first. All block windows are
        // in the topmost band, where the last-shown window sits highest,
        // so the finished Z order has each block ABOVE the blocks below
        // it. A block that grows downward (fit rule stage 3) then paints
        // its overflow over the next block's window instead of being
        // covered by it: the design's "full text wins" only holds if the
        // overflow is actually visible.
        for (index, state) in states.iter_mut().enumerate().rev() {
            match create_block_window(state.cover) {
                Ok(hwnd) => {
                    state.hwnd = hwnd.0 as isize;
                    let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, index as isize);
                    exclude_from_capture(hwnd);
                    let _ = ShowWindow(hwnd, SW_SHOW);
                }
                Err(e) => {
                    state.failed = true;
                    log(&format!("block {index} window creation failed: {e}"));
                }
            }
        }
    }
    if !icon_obstacles.is_empty() {
        log(&format!(
            "found {} icon cluster(s) beside the text; keeping them uncovered",
            icon_obstacles.len()
        ));
        skipped_rects.extend(icon_obstacles.iter().copied());
    }
    let first_hwnd = states.iter().find(|b| b.hwnd != 0).map(|b| b.hwnd);
    with(|s| {
        s.blocks = states;
        s.skipped_rects = skipped_rects;
    });
    if let Some(raw) = first_hwnd {
        let hwnd = HWND(raw as *mut c_void);
        unsafe {
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(&hwnd));
        }
    }
    start_block_translations();
}

fn show_message(text: String) {
    set_trans(|t| {
        t.text = text;
        t.done = true;
        t.error = None;
        t.generation += 1;
    });
    unsafe { show_result() };
}

/// Mutate one block's state, but only while `generation` is still the
/// current session (a newer selection owns the blocks otherwise).
/// Lock order is always APP -> trans, as everywhere else.
fn with_block(generation: u64, index: usize, f: impl FnOnce(&mut BlockState)) {
    with(|s| {
        if lock(&s.trans).generation != generation {
            return;
        }
        if let Some(block) = s.blocks.get_mut(index) {
            f(block);
        }
    });
}

fn publish_block_chunk(
    host: &HWND,
    trans: &Arc<Mutex<TransState>>,
    generation: u64,
    index: usize,
    full: &str,
) {
    if lock(trans).generation != generation {
        return;
    }
    let full = full.to_string();
    with_block(generation, index, |block| block.text = full);
    unsafe {
        let _ = PostMessageW(
            Some(host),
            WM_BLOCK_CHUNK,
            WPARAM(generation as usize),
            LPARAM(index as isize),
        );
    }
}

/// Translate every block in AppState.blocks. Workers pull jobs from
/// a shared counter: a job is one block on its own request, or a
/// batch of consecutive small blocks sharing one request (see
/// gemini::plan_translation_jobs). Every block still resolves
/// individually — a block's failure is local to that block, and only
/// when ALL blocks fail does the host get WM_BLOCK_ALL_FAILED (the
/// error text travels in trans.error).
fn start_block_translations() {
    let Some((trans, generation, mock, api_key, model, host_raw, sources)) = with(|s| {
        let mut t = lock(&s.trans);
        t.generation += 1;
        t.error = None;
        (
            s.trans.clone(),
            t.generation,
            s.cfg.mock_translate,
            s.cfg.api_key.clone(),
            s.cfg.model.clone(),
            s.host_hwnd,
            s.blocks
                .iter()
                .map(|b| b.source.clone())
                .collect::<Vec<_>>(),
        )
    }) else {
        return;
    };
    let total = sources.len();
    if total == 0 {
        return;
    }
    log(&format!("translation start: {total} blocks"));

    let translator: Arc<dyn Translator + Send + Sync> = if mock {
        Arc::new(MockTranslator)
    } else {
        Arc::new(GeminiTranslator::new(api_key.clone(), model))
    };
    let jobs = plan_translation_jobs(&sources);
    let batch_count = jobs
        .iter()
        .filter(|j| matches!(j, TranslationJob::Batch(_)))
        .count();
    if batch_count > 0 {
        log(&format!(
            "planned {} jobs for {total} blocks ({batch_count} batches)",
            jobs.len()
        ));
    }
    let workers = Arc::new(TranslationWorkers {
        trans,
        generation,
        translator,
        sources: Arc::new(sources),
        jobs,
        host_raw,
        api_key,
        total_blocks: total,
        next_job: AtomicUsize::new(0),
        resolved: AtomicUsize::new(0),
        failed_count: AtomicUsize::new(0),
        first_error: Mutex::new(String::new()),
    });
    for _ in 0..workers.jobs.len().min(MAX_PARALLEL_TRANSLATIONS) {
        let workers = workers.clone();
        std::thread::spawn(move || workers.run());
    }
}

/// One translation session's shared worker state. Every field is
/// either immutable after setup or atomic / locked, so the worker
/// threads share a single Arc of this.
struct TranslationWorkers {
    trans: Arc<Mutex<TransState>>,
    generation: u64,
    translator: Arc<dyn Translator + Send + Sync>,
    sources: Arc<Vec<String>>,
    jobs: Vec<TranslationJob>,
    host_raw: isize,
    api_key: String,
    total_blocks: usize,
    next_job: AtomicUsize,
    resolved: AtomicUsize,
    failed_count: AtomicUsize,
    first_error: Mutex<String>,
}

impl TranslationWorkers {
    fn host(&self) -> HWND {
        // HWND is not Send: rebuild it from the raw handle wherever
        // it is needed.
        HWND(self.host_raw as *mut c_void)
    }

    fn run(&self) {
        loop {
            if lock(&self.trans).generation != self.generation {
                return; // a newer session owns the UI now
            }
            let job_index = self.next_job.fetch_add(1, Ordering::SeqCst);
            let Some(job) = self.jobs.get(job_index) else {
                return;
            };
            self.run_job(job);
        }
    }

    fn run_job(&self, job: &TranslationJob) {
        match job {
            TranslationJob::Single(index) => {
                let outcome = self.translate_single(*index);
                self.log_outcome(*index, &outcome);
                self.resolve(&outcome);
            }
            TranslationJob::Batch(indices) => self.run_batch(indices),
        }
    }

    /// A block whose window could not be created counts as failed
    /// without an API call (its `failed` flag was set at setup; the
    /// generation half of the check keeps this session from touching
    /// a newer session's blocks).
    fn creation_failed(&self, index: usize) -> bool {
        with(|s| {
            lock(&s.trans).generation != self.generation
                || s.blocks.get(index).map(|b| b.failed).unwrap_or(true)
        })
        .unwrap_or(true)
    }

    /// The per-block path: stream one block's translation, publishing
    /// chunks as they arrive, and post the block's DONE/ERR. A
    /// creation-failed block returns its error without any of that.
    fn translate_single(&self, index: usize) -> Result<String, String> {
        if self.creation_failed(index) {
            return Err("block window creation failed".to_string());
        }
        let host = self.host();
        let mut full = String::new();
        let result = self
            .translator
            .translate_stream(&self.sources[index], &mut |delta| {
                full.push_str(delta);
                publish_block_chunk(&host, &self.trans, self.generation, index, &full);
            });
        match &result {
            Ok(_) => with_block(self.generation, index, |block| block.done = true),
            Err(_) => with_block(self.generation, index, |block| block.failed = true),
        }
        let message = if result.is_ok() {
            WM_BLOCK_DONE
        } else {
            WM_BLOCK_ERR
        };
        unsafe {
            let _ = PostMessageW(
                Some(&host),
                message,
                WPARAM(self.generation as usize),
                LPARAM(index as isize),
            );
        }
        result
    }

    /// One batch of small blocks on a single request. The batch's
    /// translations are published together when the request returns;
    /// if the request fails or its response cannot be split back,
    /// every block retries on its own request, where the usual
    /// per-block failure isolation applies.
    fn run_batch(&self, indices: &[usize]) {
        // Creation-failed blocks resolve on their own first; they are
        // never sent in the batch request.
        let mut viable: Vec<usize> = Vec::new();
        for &index in indices {
            if self.creation_failed(index) {
                let outcome = Err("block window creation failed".to_string());
                self.log_outcome(index, &outcome);
                self.resolve(&outcome);
            } else {
                viable.push(index);
            }
        }
        if viable.len() < 2 {
            for &index in &viable {
                let outcome = self.translate_single(index);
                self.log_outcome(index, &outcome);
                self.resolve(&outcome);
            }
            return;
        }
        let texts: Vec<&str> = viable.iter().map(|&i| self.sources[i].as_str()).collect();
        let chars: usize = texts.iter().map(|t| t.chars().count()).sum();
        log(&format!(
            "batch request: {} blocks, {chars} chars",
            viable.len()
        ));
        let batch_result = self.translator.translate_batch(&texts);
        if lock(&self.trans).generation != self.generation {
            // A newer session owns the UI now; every publish below
            // would be discarded by the generation checks anyway, and
            // the newer session has its own counters to resolve.
            return;
        }
        match batch_result {
            Ok(translations) if translations.len() == viable.len() => {
                let host = self.host();
                for (&index, translated) in viable.iter().zip(translations.iter()) {
                    publish_block_chunk(&host, &self.trans, self.generation, index, translated);
                    with_block(self.generation, index, |block| block.done = true);
                    unsafe {
                        let _ = PostMessageW(
                            Some(&host),
                            WM_BLOCK_DONE,
                            WPARAM(self.generation as usize),
                            LPARAM(index as isize),
                        );
                    }
                    let outcome = Ok(translated.clone());
                    self.log_outcome(index, &outcome);
                    self.resolve(&outcome);
                }
            }
            Ok(translations) => {
                // A translator that answers with the wrong number of
                // translations breaks the batch contract; treat it
                // like any other batch failure rather than letting
                // the zip silently drop blocks (which would leave
                // them unresolved and hang the session's completion).
                log(&format!(
                    "batch request returned {} translations for {} blocks, falling back to per-block requests",
                    translations.len(),
                    viable.len()
                ));
                self.fallback_to_singles(&viable);
            }
            Err(e) => {
                log(&format!(
                    "batch request failed, falling back to per-block requests: {}",
                    redact(&e, &self.api_key)
                ));
                self.fallback_to_singles(&viable);
            }
        }
    }

    /// Retry a failed batch's blocks on their own requests, in
    /// parallel: batching must not make the failure path slower than
    /// the unbatched flow was. This worker waits for the retries, but
    /// they do not queue up behind each other.
    fn fallback_to_singles(&self, indices: &[usize]) {
        std::thread::scope(|scope| {
            for &index in indices {
                scope.spawn(move || {
                    let outcome = self.translate_single(index);
                    self.log_outcome(index, &outcome);
                    self.resolve(&outcome);
                });
            }
        });
    }

    fn log_outcome(&self, index: usize, outcome: &Result<String, String>) {
        match outcome {
            Ok(translated) => log(&format!(
                "block {index} translation ok: {} chars",
                redact(translated, &self.api_key).chars().count()
            )),
            Err(e) => log(&format!(
                "block {index} translation err: {}",
                redact(e, &self.api_key)
            )),
        }
    }

    /// Count one block's resolution. Failures are counted BEFORE the
    /// resolved counter so the last resolver sees the final failure
    /// count; when every block has resolved and every one failed, the
    /// host is told to show the error (the first error's text).
    fn resolve(&self, outcome: &Result<String, String>) {
        if let Err(e) = outcome {
            self.failed_count.fetch_add(1, Ordering::SeqCst);
            let mut slot = lock(&self.first_error);
            if slot.is_empty() {
                *slot = e.clone();
            }
        }
        if self.resolved.fetch_add(1, Ordering::SeqCst) + 1 == self.total_blocks {
            let failed = self.failed_count.load(Ordering::SeqCst);
            log(&format!(
                "translation session done: {} ok, {} failed",
                self.total_blocks - failed,
                failed
            ));
            if failed == self.total_blocks && lock(&self.trans).generation == self.generation {
                let error = lock(&self.first_error).clone();
                set_trans(|t| t.error = Some(error));
                let host = self.host();
                unsafe {
                    let _ = PostMessageW(
                        Some(&host),
                        WM_BLOCK_ALL_FAILED,
                        WPARAM(self.generation as usize),
                        LPARAM(0),
                    );
                }
            }
        }
    }
}

/// Hide one block's window (its translation failed; the original
/// English shows again underneath).
fn hide_block_window(index: usize) {
    let Some(raw) = with(|s| s.blocks.get(index).map(|b| b.hwnd)).flatten() else {
        return;
    };
    let hwnd = HWND(raw as *mut c_void);
    if !hwnd.is_invalid() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

/// Every block failed: surface the first error in the message window.
fn show_all_failed() {
    let Some(error) = with(|s| lock(&s.trans).error.clone()) else {
        return;
    };
    let message = match &error {
        Some(e) if !e.is_empty() => format!("翻訳に失敗しました: {e}"),
        _ => "翻訳に失敗しました".to_string(),
    };
    show_message(message);
}

/// Destroy all block windows and their gradient bitmaps, and forget
/// the blocks. UI thread only (window destruction).
fn dismiss_blocks() {
    let old = with(|s| {
        s.skipped_rects.clear();
        std::mem::take(&mut s.blocks)
    })
    .unwrap_or_default();
    for block in old {
        unsafe {
            if block.hwnd != 0 {
                let hwnd = HWND(block.hwnd as *mut c_void);
                if !hwnd.is_invalid() {
                    let _ = DestroyWindow(hwnd);
                }
            }
            if block.bg_bitmap != 0 {
                let _ = DeleteObject(HBITMAP(block.bg_bitmap as *mut c_void));
            }
        }
    }
}

/// Dismiss everything translation-related: the message window and all
/// block windows.
fn dismiss_translation_ui() {
    unsafe { hide_result_window() };
    dismiss_blocks();
}

unsafe fn show_result() {
    let Some((raw, last)) = with(|s| (s.result_hwnd, s.last_rect)) else {
        return;
    };
    let hwnd = HWND(raw as *mut c_void);
    if hwnd.is_invalid() {
        return;
    }
    let screen = virtual_screen();
    let rect = last.unwrap_or(Rect {
        x: screen.x + (screen.w - ui_px(600)) / 2,
        y: screen.y + (screen.h - ui_px(DEFAULT_RESULT_HEIGHT)) / 2,
        w: ui_px(600),
        h: ui_px(DEFAULT_RESULT_HEIGHT),
    });
    let width = rect.w.max(ui_px(MIN_RESULT_WIDTH)).min(screen.w);
    let left = rect.x.clamp(screen.x, screen.x + screen.w - width);
    let _ = SetWindowPos(
        hwnd,
        None,
        left,
        rect.y,
        width,
        rect.h.max(1),
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
    exclude_from_capture(hwnd);
    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = SetForegroundWindow(hwnd);
    let _ = SetFocus(Some(&hwnd));
    fit_result(hwnd);
}

unsafe fn measure_text_height(hwnd: HWND, text: &mut [u16], width: i32) -> i32 {
    let hdc = GetDC(Some(&hwnd));
    if hdc.is_invalid() {
        return 0;
    }
    let previous = SelectObject(hdc, font());
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: (width - 2 * text_padding()).max(1),
        bottom: 0,
    };
    let _ = DrawTextW(
        hdc,
        text,
        &mut rect,
        DT_WORDBREAK | DT_CALCRECT | DT_LEFT | DT_TOP,
    );
    SelectObject(hdc, previous);
    ReleaseDC(Some(&hwnd), hdc);
    rect.bottom
}

fn result_height(needed: i32, selection_h: i32) -> i32 {
    needed.max(selection_h)
}

unsafe fn fit_result(hwnd: HWND) {
    let mut client = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if GetClientRect(Some(&hwnd), &mut client).is_err() {
        return;
    }
    let width = client.right - client.left;
    let height = client.bottom - client.top;
    if width <= 0 {
        return;
    }
    let needed =
        measure_text_height(hwnd, &mut text_units(&trans_text()), width) + 2 * text_padding();
    let selection_h = with(|s| s.last_rect.map(|r| r.h))
        .flatten()
        .unwrap_or_else(|| ui_px(DEFAULT_RESULT_HEIGHT));
    let screen = virtual_screen();
    let mut window = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let _ = GetWindowRect(Some(&hwnd), &mut window);
    let top = window.top.min(screen.y + screen.h - needed).max(screen.y);
    let fitted = result_height(needed, selection_h);
    if fitted != height || top != window.top {
        let _ = SetWindowPos(
            hwnd,
            None,
            window.left,
            top,
            width,
            fitted,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    let _ = InvalidateRect(Some(&hwnd), None, true);
}

unsafe fn paint_result(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if !hdc.is_invalid() {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let _ = GetClientRect(Some(&hwnd), &mut rect);
        let background = CreateSolidBrush(rgb(24, 24, 24));
        FillRect(hdc, &rect, background);
        let _ = DeleteObject(background);
        rect.left += text_padding();
        rect.top += text_padding();
        rect.right -= text_padding();
        rect.bottom -= text_padding();
        SetTextColor(hdc, rgb(240, 240, 240));
        SetBkMode(hdc, TRANSPARENT);
        let previous = SelectObject(hdc, font());
        let _ = DrawTextW(
            hdc,
            &mut text_units(&trans_text()),
            &mut rect,
            DT_WORDBREAK | DT_LEFT | DT_TOP,
        );
        SelectObject(hdc, previous);
    }
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn copy_to_clipboard(hwnd: HWND, text: &str) -> Result<(), String> {
    OpenClipboard(Some(&hwnd)).map_err(|e| format!("OpenClipboard failed: {e}"))?;
    let outcome = set_clipboard_text(text);
    let _ = CloseClipboard();
    outcome
}

unsafe fn set_clipboard_text(text: &str) -> Result<(), String> {
    EmptyClipboard().map_err(|e| format!("EmptyClipboard failed: {e}"))?;
    let units = text_units(text);
    let handle = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2)
        .map_err(|e| format!("GlobalAlloc failed: {e}"))?;
    let dst = GlobalLock(handle);
    if dst.is_null() {
        let _ = GlobalFree(handle);
        return Err("GlobalLock failed".to_string());
    }
    std::ptr::copy_nonoverlapping(units.as_ptr(), dst.cast::<u16>(), units.len());
    let _ = GlobalUnlock(handle);
    if let Err(e) = SetClipboardData(CF_UNICODETEXT, HANDLE(handle.0)) {
        let _ = GlobalFree(handle);
        return Err(format!("SetClipboardData failed: {e}"));
    }
    Ok(())
}

/// Create an HBITMAP holding a gradient fill buffer (top-down BGRA,
/// capture resolution). Returns the raw handle as isize, or None.
unsafe fn create_gradient_bitmap(pixels_bgra: &[u8], w: i32, h: i32) -> Option<isize> {
    if w <= 0 || h <= 0 || pixels_bgra.len() != (w * h * 4) as usize {
        return None;
    }
    let hdc = GetDC(None);
    if hdc.is_invalid() {
        return None;
    }
    let bitmap = CreateCompatibleBitmap(hdc, w, h);
    if bitmap.is_invalid() {
        ReleaseDC(None, hdc);
        return None;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: 40,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let copied = SetDIBits(
        hdc,
        bitmap,
        0,
        h as u32,
        pixels_bgra.as_ptr().cast::<c_void>(),
        &info,
        DIB_RGB_COLORS,
    );
    ReleaseDC(None, hdc);
    if copied == 0 {
        let _ = DeleteObject(bitmap);
        return None;
    }
    Some(bitmap.0 as isize)
}

unsafe fn create_block_window(rect: Rect) -> Result<HWND, String> {
    let hinstance: HINSTANCE = match GetModuleHandleW(None) {
        Ok(module) => module.into(),
        Err(e) => return Err(e.to_string()),
    };
    CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        w!("DokohonBlock"),
        w!("dokohon"),
        WS_POPUP,
        rect.x,
        rect.y,
        rect.w.max(1),
        rect.h.max(1),
        None,
        None,
        Some(&hinstance),
        None,
    )
    .map_err(|e| e.to_string())
}

/// Wrap `text` into lines that fit `width` under the font currently
/// selected into `hdc`. Explicit newlines force a break. Sizing uses
/// GetTextExtentExPointW; a surrogate pair is never split.
unsafe fn wrap_lines(hdc: HDC, text: &str, width: i32) -> Vec<String> {
    let mut lines = Vec::new();
    for segment in text.split('\n') {
        let units: Vec<u16> = segment.encode_utf16().collect();
        if units.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut start = 0usize;
        while start < units.len() {
            let remaining = &units[start..];
            let mut fit: i32 = 0;
            let mut size = SIZE::default();
            let ok = GetTextExtentExPointW(
                hdc,
                PCWSTR(remaining.as_ptr()),
                remaining.len() as i32,
                width.max(1),
                Some(&mut fit),
                None,
                &mut size,
            );
            let mut take = if ok.as_bool() && fit > 0 {
                (fit as usize).min(remaining.len())
            } else {
                1
            };
            // Never split a surrogate pair across lines.
            if take < remaining.len() && (0xD800..0xDC00).contains(&remaining[take - 1]) {
                take += 1;
            }
            lines.push(String::from_utf16_lossy(&remaining[..take]));
            start += take;
            while start < units.len() && units[start] == 0x20 {
                start += 1;
            }
        }
    }
    lines
}

/// One fit decision for a block window, in screen pixels: the font
/// scale, the cover the window should occupy (== base_cover unless
/// the sideways stage grew it horizontally), the text region's left
/// edge and wrap width, and the text height settled on, measured on
/// the original rect (the window adds the cover's vertical growth).
struct FitOutcome {
    scale: i32,
    cover: Rect,
    layout_x: i32,
    layout_w: i32,
    height: i32,
}

/// Recompute one block window's fit from its current text, following
/// the design's staged fit rule:
/// 1. shrink the font (down to the 50% floor) until the text fits
///    the block's own height at the original width — no growth;
/// 2. still overflowing at the floor scale: expand the window
///    SIDEWAYS toward the roomier side and rewrap at the wider width;
/// 3. width maxed and still overflowing: grow downward under the old
///    choose_fit rule (full text wins) as the final safety net.
unsafe fn fit_block(index: usize) {
    let Some((hwnd_raw, rect, base_cover, font_px, text, capture)) = with(|s| {
        s.blocks.get(index).map(|b| {
            (
                b.hwnd,
                b.rect,
                b.base_cover,
                b.font_px,
                b.text.clone(),
                s.capture.clone(),
            )
        })
    })
    .flatten() else {
        return;
    };
    let hwnd = HWND(hwnd_raw as *mut c_void);
    if hwnd.is_invalid() || !IsWindowVisible(hwnd).as_bool() || text.is_empty() {
        return;
    }
    // The text wraps at the ORIGINAL block's width (its layout anchor)
    // unless the sideways stage widens it.
    let width = rect.w;
    if width <= 0 {
        return;
    }
    let hdc = GetDC(Some(&hwnd));
    if hdc.is_invalid() {
        return;
    }
    let mut measured: Vec<(i32, i32)> = Vec::new();
    for scale in FIT_SCALES {
        let px = (font_px * scale / 100).max(8);
        let font = font_for(px);
        let previous = SelectObject(hdc, font);
        let lines = wrap_lines(hdc, &text, width);
        SelectObject(hdc, previous);
        let _ = DeleteObject(font);
        let pitch = (px as f64 * LINE_PITCH_FACTOR).round() as i32;
        measured.push((scale, text_height(lines.len(), px, pitch)));
    }

    let mut outcome: Option<FitOutcome> = None;
    // Stage 1: shrink within the original height and width.
    if let Some(scale) = appearance::scale_fitting_height(&measured, rect.h) {
        outcome = Some(FitOutcome {
            scale,
            cover: base_cover,
            layout_x: rect.x,
            layout_w: rect.w,
            height: rect.h,
        });
    }
    // Stage 2: sideways expansion at the floor scale.
    if outcome.is_none() {
        if let Some(cap) = &capture {
            let floor_scale = FIT_SCALES[FIT_SCALES.len() - 1];
            let floor_px = (font_px * floor_scale / 100).max(8);
            let floor_pitch = (floor_px as f64 * LINE_PITCH_FACTOR).round() as i32;
            // Expansion stays inside the captured image (its pixels
            // are the only background source) and inside the virtual
            // screen (a window cannot live outside it). It also stops
            // at the blocks the content filter skipped in the same
            // rows: their pixels are original content that must stay
            // visible, exactly as the downward stage below already
            // guarantees. (Live blocks are not bounds here — sideways
            // interplay between translation windows is the fit rule's
            // long-standing behaviour, and bounding by them pushed
            // small blocks into worse downward spills in testing.)
            let screen = virtual_screen();
            let hard_left = cap.origin.x.max(screen.x);
            let hard_right = (cap.origin.x + cap.width).min(screen.x + screen.w);
            let obstacles: Vec<Rect> = with(|s| s.skipped_rects.clone()).unwrap_or_default();
            let (bound_left, bound_right) =
                sideways_obstacle_bounds(rect, &obstacles, hard_left, hard_right);
            // The budget is measured from the cover's edges: the
            // growth is applied to the cover, so the cover is what
            // must stay inside the bounds.
            if let Some((expand_left, room)) = appearance::expansion_side(
                base_cover.x - bound_left,
                bound_right - (base_cover.x + base_cover.w),
            ) {
                let font = font_for(floor_px);
                let previous = SelectObject(hdc, font);
                let mut wide_measured: Vec<(i32, i32)> = Vec::new();
                for w in appearance::candidate_widths(rect.w, room) {
                    let lines = wrap_lines(hdc, &text, w);
                    wide_measured.push((w, text_height(lines.len(), floor_px, floor_pitch)));
                }
                SelectObject(hdc, previous);
                let _ = DeleteObject(font);
                if let Some(wide_w) = appearance::choose_wide_width(&wide_measured, rect.h) {
                    let extra = wide_w - rect.w;
                    let (cover, layout_x) = if expand_left {
                        (
                            Rect {
                                x: base_cover.x - extra,
                                w: base_cover.w + extra,
                                ..base_cover
                            },
                            rect.x - extra,
                        )
                    } else {
                        (
                            Rect {
                                w: base_cover.w + extra,
                                ..base_cover
                            },
                            rect.x,
                        )
                    };
                    outcome = Some(FitOutcome {
                        scale: floor_scale,
                        cover,
                        layout_x,
                        layout_w: wide_w,
                        height: rect.h,
                    });
                }
            }
        }
    }
    ReleaseDC(Some(&hwnd), hdc);

    // Stage 3: downward growth, the pre-existing rule, unchanged.
    let outcome = match outcome {
        Some(outcome) => outcome,
        None => {
            let next_top = with(|s| {
                let live: Vec<(usize, Rect)> = s
                    .blocks
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| !b.failed)
                    .map(|(i, b)| (i, b.rect))
                    .collect();
                let position = live.iter().position(|(i, _)| *i == index)?;
                let mut rects: Vec<Rect> = live.iter().map(|(_, r)| *r).collect();
                // Skipped blocks have no window, but their pixels
                // are original content: they bound growth exactly
                // like a live block below. Appended last so the
                // live blocks' positions stay valid.
                rects.extend(s.skipped_rects.iter().copied());
                next_block_top(&rects, position)
            })
            .flatten();
            let (scale, height) = appearance::choose_fit(&measured, rect.y, rect.h, next_top);
            FitOutcome {
                scale,
                cover: base_cover,
                layout_x: rect.x,
                layout_w: rect.w,
                height,
            }
        }
    };
    apply_fit(index, hwnd, rect, &outcome, capture.as_ref());
}

/// Apply a fit decision to a block: scale, layout region, window
/// geometry, and — when the cover changes (sideways expansion starts
/// or ends) — a background re-derived for the new cover from the
/// retained capture pixels, sampled exactly like the setup cover.
unsafe fn apply_fit(
    index: usize,
    hwnd: HWND,
    rect: Rect,
    outcome: &FitOutcome,
    capture: Option<&Arc<RetainedCapture>>,
) {
    let mut new_bg: Option<(isize, COLORREF)> = None;
    let cover_now = with(|s| s.blocks.get(index).map(|b| b.cover)).flatten();
    if cover_now != Some(outcome.cover) {
        if let Some(cap) = capture {
            let to_capture = |r: Rect| appearance::Block {
                x: r.x - cap.origin.x,
                y: r.y - cap.origin.y,
                w: r.w,
                h: r.h,
                text: String::new(),
                line_height: 0,
            };
            let sampled = appearance::analyze_cover(
                &cap.pixels,
                cap.width,
                cap.height,
                &to_capture(rect),
                &to_capture(outcome.cover),
            );
            new_bg = Some(match &sampled.bg {
                BgFill::Flat(color) => (0, rgb(color[0], color[1], color[2])),
                BgFill::Gradient(fill) => {
                    let average = average_bgra_rgb(fill);
                    let bitmap =
                        create_gradient_bitmap(fill, outcome.cover.w, outcome.cover.h).unwrap_or(0);
                    (bitmap, rgb(average[0], average[1], average[2]))
                }
            });
        }
    }
    let mut applied_cover = outcome.cover;
    let mut applied_layout = (outcome.layout_x, outcome.layout_w);
    let mut old_bitmap = 0isize;
    with(|s| {
        if let Some(block) = s.blocks.get_mut(index) {
            block.scale_percent = outcome.scale;
            if block.cover != outcome.cover {
                match new_bg {
                    Some((bitmap, color)) => {
                        old_bitmap = block.bg_bitmap;
                        block.cover = outcome.cover;
                        block.bg_bitmap = bitmap;
                        block.bg_w = outcome.cover.w;
                        block.bg_h = outcome.cover.h;
                        block.bg_color = color;
                    }
                    // No capture to sample from: keep the current
                    // cover and layout rather than growing the
                    // window over an unpainted background.
                    None => {
                        applied_cover = block.cover;
                        applied_layout = (block.rect.x, block.rect.w);
                    }
                }
            }
            block.layout_x = applied_layout.0;
            block.layout_w = applied_layout.1;
        }
    });
    if old_bitmap != 0 {
        let _ = DeleteObject(HBITMAP(old_bitmap as *mut c_void));
    }
    // The fit rule's height is measured on the original rect; the
    // window additionally carries the cover's growth above and below.
    let window_height = outcome.height + (applied_cover.h - rect.h);
    let mut current = RECT::default();
    let _ = GetWindowRect(hwnd, &mut current);
    if current.left != applied_cover.x
        || current.top != applied_cover.y
        || current.right - current.left != applied_cover.w
        || current.bottom - current.top != window_height
    {
        let _ = SetWindowPos(
            hwnd,
            None,
            applied_cover.x,
            applied_cover.y,
            applied_cover.w,
            window_height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    let _ = InvalidateRect(Some(&hwnd), None, true);
}

/// Blit a block's background bitmap into the window, scaled to the
/// client size. Bitmap and window are both physical pixels of the
/// cover rect, so this is normally 1:1 (a sideways-grown cover gets a
/// fresh bitmap at its own size); it stretches vertically only when
/// the fit rule's downward stage has grown the window beyond the
/// cover height.
///
/// The stretch mode MUST be HALFTONE here. The default BLACKONWHITE
/// mode combines the pixels it eliminates with Boolean AND; on a
/// smooth gradient that clears differing low bits channel by channel
/// and leaves dark, saturated diagonal streaks along the bit-carry
/// contours (the sample-4 defect). HALFTONE averages the eliminated
/// pixels instead, which keeps a gradient smooth.
unsafe fn blit_background(
    hdc: HDC,
    bitmap: HBITMAP,
    bg_w: i32,
    bg_h: i32,
    width: i32,
    height: i32,
) {
    let memory_dc = CreateCompatibleDC(hdc);
    if memory_dc.is_invalid() {
        return;
    }
    let previous = SelectObject(memory_dc, bitmap);
    let _ = SetStretchBltMode(hdc, HALFTONE);
    let _ = SetBrushOrgEx(hdc, 0, 0, None);
    let _ = StretchBlt(
        hdc, 0, 0, width, height, memory_dc, 0, 0, bg_w, bg_h, SRCCOPY,
    );
    SelectObject(memory_dc, previous);
    let _ = DeleteDC(memory_dc);
}

/// Repaint one preserved icon strip inside a block window from the
/// retained capture's original pixels. `strip` and `cover` are
/// screen coordinates; the strip is clipped to the window (the
/// block's current cover) and to the capture before blitting 1:1.
unsafe fn blit_preserved_strip(hdc: HDC, cap: &RetainedCapture, strip: Rect, cover: Rect) {
    let x0 = strip.x.max(cover.x).max(cap.origin.x);
    let y0 = strip.y.max(cover.y).max(cap.origin.y);
    let x1 = (strip.x + strip.w)
        .min(cover.x + cover.w)
        .min(cap.origin.x + cap.width);
    let y1 = (strip.y + strip.h)
        .min(cover.y + cover.h)
        .min(cap.origin.y + cap.height);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let (sw, sh) = (x1 - x0, y1 - y0);
    let (cx, cy) = (x0 - cap.origin.x, y0 - cap.origin.y);
    let row_bytes = (sw * 4) as usize;
    let mut buf = vec![0u8; row_bytes * sh as usize];
    for row in 0..sh {
        let src = (((cy + row) * cap.width + cx) * 4) as usize;
        buf[row as usize * row_bytes..(row as usize + 1) * row_bytes]
            .copy_from_slice(&cap.pixels[src..src + row_bytes]);
    }
    let Some(bitmap) = create_gradient_bitmap(&buf, sw, sh) else {
        return;
    };
    let memory_dc = CreateCompatibleDC(hdc);
    if !memory_dc.is_invalid() {
        let previous = SelectObject(memory_dc, HBITMAP(bitmap as *mut c_void));
        let _ = StretchBlt(
            hdc,
            x0 - cover.x,
            y0 - cover.y,
            sw,
            sh,
            memory_dc,
            0,
            0,
            sw,
            sh,
            SRCCOPY,
        );
        SelectObject(memory_dc, previous);
        let _ = DeleteDC(memory_dc);
    }
    let _ = DeleteObject(HBITMAP(bitmap as *mut c_void));
}

unsafe fn paint_block(hwnd: HWND) {
    let index = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as usize;
    let Some(block) = with(|s| s.blocks.get(index).cloned()).flatten() else {
        return;
    };
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        let _ = EndPaint(hwnd, &ps);
        return;
    }
    let mut client = RECT::default();
    let _ = GetClientRect(Some(&hwnd), &mut client);
    let (width, height) = (client.right - client.left, client.bottom - client.top);
    if block.bg_bitmap != 0 {
        blit_background(
            hdc,
            HBITMAP(block.bg_bitmap as *mut c_void),
            block.bg_w,
            block.bg_h,
            width,
            height,
        );
    } else {
        let brush = CreateSolidBrush(block.bg_color);
        FillRect(hdc, &client, brush);
        let _ = DeleteObject(brush);
    }
    // The text is laid out inside the block's layout region: anchored
    // to the original rect's vertical band, wrapping at the layout
    // width — the rect's width unless the fit rule expanded the
    // window sideways. The region's origin inside the window is its
    // offset from the cover's origin.
    let text_left = block.layout_x - block.cover.x;
    let text_top = block.rect.y - block.cover.y;
    let text_width = block.layout_w;
    if !block.text.is_empty() && text_width > 0 {
        let px = (block.font_px * block.scale_percent / 100).max(8);
        let font = font_for(px);
        let previous = SelectObject(hdc, font);
        SetTextColor(hdc, block.text_color);
        SetBkMode(hdc, TRANSPARENT);
        let pitch = (px as f64 * LINE_PITCH_FACTOR).round() as i32;
        for (line_index, line) in wrap_lines(hdc, &block.text, text_width).iter().enumerate() {
            let mut rect = RECT {
                left: text_left,
                top: text_top + line_index as i32 * pitch,
                right: text_left + text_width,
                bottom: text_top + line_index as i32 * pitch + pitch,
            };
            let _ = DrawTextW(
                hdc,
                &mut text_units(line),
                &mut rect,
                DT_LEFT | DT_TOP | DT_SINGLELINE,
            );
        }
        SelectObject(hdc, previous);
        let _ = DeleteObject(font);
    }
    // Icon strips inside the span are restored LAST, over any
    // translation glyphs that reach them: the icon must survive
    // pixel-intact, and a glyph stroke hidden behind a small
    // icon costs less than text painted across the icon's face.
    if !block.preserve.is_empty() {
        if let Some(cap) = with(|s| s.capture.clone()).flatten() {
            for strip in &block.preserve {
                unsafe { blit_preserved_strip(hdc, &cap, *strip, block.cover) };
            }
        }
    }
    let _ = EndPaint(hwnd, &ps);
}

unsafe extern "system" fn block_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint_block(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let index = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as usize;
            let text = with(|s| s.blocks.get(index).map(|b| b.text.clone()))
                .flatten()
                .unwrap_or_default();
            if !text.is_empty() {
                if let Err(e) = copy_to_clipboard(hwnd, &text) {
                    log(&format!("clipboard copy failed: {e}"));
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 as u32 == VK_ESCAPE.0 as u32 => {
            let outcome = with(|s| s.ui.escape());
            if outcome == Some(EscapeOutcome::DismissTranslation) {
                dismiss_translation_ui();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            with(|s| s.ui.result_closed());
            dismiss_translation_ui();
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn host_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            handle_hotkey();
            LRESULT(0)
        }
        WM_BLOCK_CHUNK => {
            if is_current_generation(wparam) {
                fit_block(lparam.0 as usize);
            }
            LRESULT(0)
        }
        WM_BLOCK_DONE => {
            if is_current_generation(wparam) {
                fit_block(lparam.0 as usize);
            }
            LRESULT(0)
        }
        WM_BLOCK_ERR => {
            if is_current_generation(wparam) {
                hide_block_window(lparam.0 as usize);
            }
            LRESULT(0)
        }
        WM_BLOCK_ALL_FAILED => {
            if is_current_generation(wparam) {
                show_all_failed();
            }
            LRESULT(0)
        }
        WM_TRAY_CALLBACK => {
            if lparam.0 as u32 == WM_RBUTTONUP {
                show_tray_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            if wparam.0 & 0xFFFF == TRAY_MENU_QUIT {
                quit(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn selection_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_LBUTTONDOWN => {
            let point = client_point(hwnd, lparam);
            let outcome = with(|s| s.ui.left_down(point));
            if outcome == Some(DragOutcome::Started) {
                let _ = SetCapture(hwnd);
                present_selection_overlay();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let moved = with(|s| {
                if s.ui.state != UiState::Dragging || s.ui.start.is_none() {
                    return false;
                }
                s.ui.mouse_move(client_point(hwnd, lparam));
                true
            })
            .unwrap_or(false);
            if moved {
                present_selection_overlay();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let point = client_point(hwnd, lparam);
            let outcome = with(|s| s.ui.left_up(point));
            if let Some(DragOutcome::Completed(rect)) = outcome {
                let _ = ReleaseCapture();
                let _ = ShowWindow(hwnd, SW_HIDE);
                if let Some(rect) = rect {
                    capture_and_translate(rect);
                }
            }
            LRESULT(0)
        }
        // Swallowed, as in the original dokodemo-honyaku: a right click
        // during selection has no effect.
        WM_RBUTTONDOWN => LRESULT(0),
        WM_KEYDOWN if wparam.0 as u32 == VK_ESCAPE.0 as u32 => {
            let outcome = with(|s| s.ui.escape());
            if outcome == Some(EscapeOutcome::CancelSelection) {
                let _ = ReleaseCapture();
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            with(|s| s.ui.escape());
            let _ = ReleaseCapture();
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_PAINT => {
            // Nothing to paint: the overlay's content is the
            // per-pixel-alpha surface presented through
            // UpdateLayeredWindow.
            let mut ps = PAINTSTRUCT::default();
            let _hdc = BeginPaint(hwnd, &mut ps);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn result_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint_result(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Err(e) = copy_to_clipboard(hwnd, &trans_text()) {
                log(&format!("clipboard copy failed: {e}"));
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 as u32 == VK_ESCAPE.0 as u32 => {
            let outcome = with(|s| s.ui.escape());
            if outcome == Some(EscapeOutcome::DismissTranslation) {
                dismiss_translation_ui();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            with(|s| s.ui.result_closed());
            dismiss_translation_ui();
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn run() {
    match CreateMutexW(None, true, w!("dokohon-single-instance")) {
        Ok(_) if GetLastError() == ERROR_ALREADY_EXISTS => std::process::exit(0),
        Ok(_) => {}
        Err(e) => log(&format!("single-instance mutex error: {e}")),
    }

    log("startup");

    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    ensure_config_file();
    let (cfg, config_error) = Config::load_report();
    if let Some(err) = &config_error {
        log(&format!("config parse error: {err}"));
    }

    let screen = virtual_screen();
    log(&format!(
        "virtual screen {},{} {}x{} (physical); display scale {:.2}; per-monitor v2 awareness: {}",
        screen.x,
        screen.y,
        screen.w,
        screen.h,
        display_scale(),
        if DPI_AWARENESS_OK.load(Ordering::Relaxed) {
            "set"
        } else {
            "FAILED"
        }
    ));

    let hinstance: HINSTANCE = match GetModuleHandleW(None) {
        Ok(module) => module.into(),
        Err(e) => return log(&format!("GetModuleHandleW failed: {e}")),
    };
    let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or(HCURSOR(std::ptr::null_mut()));
    let overlay_brush = CreateSolidBrush(rgb(10, 10, 10));
    register_class(
        hinstance,
        w!("DokohonHost"),
        "DokohonHost",
        Some(host_wndproc),
        HBRUSH(std::ptr::null_mut()),
        cursor,
    );
    register_class(
        hinstance,
        w!("DokohonSelection"),
        "DokohonSelection",
        Some(selection_wndproc),
        overlay_brush,
        cursor,
    );
    register_class(
        hinstance,
        w!("DokohonResult"),
        "DokohonResult",
        Some(result_wndproc),
        HBRUSH(std::ptr::null_mut()),
        cursor,
    );
    register_class(
        hinstance,
        w!("DokohonBlock"),
        "DokohonBlock",
        Some(block_wndproc),
        HBRUSH(std::ptr::null_mut()),
        cursor,
    );

    let host = match CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("DokohonHost"),
        w!("dokohon"),
        WS_OVERLAPPED,
        0,
        0,
        0,
        0,
        None,
        None,
        Some(&hinstance),
        None,
    ) {
        Ok(hwnd) => hwnd,
        Err(e) => return log(&format!("host window creation failed: {e}")),
    };
    let selection = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW,
        w!("DokohonSelection"),
        w!("dokohon"),
        WS_POPUP,
        screen.x,
        screen.y,
        screen.w,
        screen.h,
        None,
        None,
        Some(&hinstance),
        None,
    );
    let result = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        w!("DokohonResult"),
        w!("dokohon"),
        WS_POPUP,
        screen.x,
        screen.y,
        1,
        1,
        None,
        None,
        Some(&hinstance),
        None,
    );
    if let Err(e) = &selection {
        log(&format!("selection overlay creation failed: {e}"));
    }
    if let Err(e) = &result {
        log(&format!("result overlay creation failed: {e}"));
    }

    APP.set(Mutex::new(AppState {
        cfg,
        config_error,
        ui: Interaction::default(),
        last_rect: None,
        trans: Arc::new(Mutex::new(TransState {
            text: String::new(),
            done: true,
            error: None,
            generation: 0,
        })),
        blocks: Vec::new(),
        skipped_rects: Vec::new(),
        capture: None,
        host_hwnd: host.0 as isize,
        selection_hwnd: selection.as_ref().map(|h| h.0 as isize).unwrap_or(0),
        selection_surface: None,
        result_hwnd: result.as_ref().map(|h| h.0 as isize).unwrap_or(0),
    }))
    .ok();

    // The drag discard threshold in physical px: the same on-screen
    // size the logical constant had under DPI virtualization.
    with(|s| s.ui.min_size = ui_px(MIN_SELECTION_SIZE));

    let hotkey = with(|s| s.cfg.hotkey.clone()).unwrap_or_default();
    match config::parse_hotkey(&hotkey) {
        Ok((modifiers, vk)) => {
            match RegisterHotKey(Some(&host), HOTKEY_ID, HOT_KEY_MODIFIERS(modifiers), vk) {
                Ok(()) => log(&format!("hotkey {hotkey} registered")),
                Err(e) => {
                    log(&format!("hotkey {hotkey} could not be registered: {e}"));
                    show_message(hotkey_registration_failure_message(&hotkey));
                }
            }
        }
        Err(e) => log(&format!("hotkey config error: {e}")),
    }

    let icon = application_icon();
    if !Shell_NotifyIconW(NIM_ADD, &tray_icon_data(host, icon)).as_bool() {
        log(&format!(
            "tray icon could not be added: error {}",
            GetLastError().0
        ));
    }

    let mut message = MSG::default();
    while GetMessageW(&mut message, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&message);
        DispatchMessageW(&message);
    }
    log("exit");
}

fn main() {
    // Declare per-monitor v2 DPI awareness FIRST, before any window
    // or DC exists in this process: afterwards every API in the app
    // speaks physical pixels, so the selection, the capture, the OCR
    // rectangles and the block windows all share one coordinate space
    // and text renders at native resolution instead of being bitmap-
    // scaled by the DWM. (An app manifest would be the other way;
    // this project has no manifest machinery, and the API call is
    // equivalent when it precedes all window creation, as here.)
    let awareness =
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    DPI_AWARENESS_OK.store(awareness.is_ok(), Ordering::Relaxed);
    unsafe { run() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(x: i32, y: i32) -> POINT {
        POINT { x, y }
    }

    #[test]
    fn hotkey_failure_message_names_the_hotkey_and_the_consequence() {
        let message = hotkey_registration_failure_message("Ctrl+PrintScreen");
        assert!(message.contains("Ctrl+PrintScreen"));
        assert!(message.contains("登録できませんでした"));
        assert!(message.contains("反応しません"));
    }

    #[test]
    fn drain_pending_hotkey_presses_discards_queued_presses() {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW;
        unsafe {
            // Force this thread's message queue into existence and
            // empty it, so the counts below are exact. (Test threads
            // are per-test, so no other test shares this queue.)
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {}
            let thread = GetCurrentThreadId();
            for _ in 0..2 {
                let _ =
                    PostThreadMessageW(thread, WM_HOTKEY, WPARAM(HOTKEY_ID as usize), LPARAM(0));
            }
        }
        assert_eq!(drain_pending_hotkey_presses(), 2);
        assert_eq!(drain_pending_hotkey_presses(), 0);
    }

    #[test]
    fn selection_line_color_is_exact() {
        assert_eq!(selection_line_color(), rgb(0xE6, 0x7E, 0x22));
    }

    #[test]
    fn surface_pixels_pack_color_and_alpha() {
        // BGRA packing: the low 24 bits are R<<16 | G<<8 | B and the
        // top byte is the per-pixel alpha UpdateLayeredWindow uses.
        assert_eq!(line_pixel() & 0x00FF_FFFF, 0x00E6_7E22);
        assert_eq!(line_pixel() >> 24, 0xFF);
        assert_eq!(dim_pixel() & 0x00FF_FFFF, 0x000A_0A0A);
        assert_eq!(dim_pixel() >> 24, OVERLAY_ALPHA as u32);
    }

    #[test]
    fn fill_dim_covers_the_surface() {
        let mut bits = vec![0u32; 6];
        fill_dim(bits.as_mut_ptr(), bits.len());
        assert!(bits.iter().all(|&p| p == dim_pixel()));
    }

    #[test]
    fn normalize_rect_alpha_promotes_only_line_pixels_in_the_box() {
        // 6x4 surface, all dim. Simulate GDI having drawn line RGB
        // (alpha byte still at the dim value) at (2,1) and (3,1), a
        // stray non-line pixel inside the box at (4,1), and a
        // line-colored pixel OUTSIDE the box at (2,3).
        let (w, h) = (6, 4);
        let mut bits = vec![dim_pixel(); (w * h) as usize];
        let gdi_line = (dim_pixel() & 0xFF00_0000) | 0x00E6_7E22;
        bits[(1 * w + 2) as usize] = gdi_line;
        bits[(1 * w + 3) as usize] = gdi_line;
        bits[(1 * w + 4) as usize] = 0x1234_5678;
        bits[(3 * w + 2) as usize] = gdi_line;
        normalize_rect_alpha(
            &mut bits,
            w,
            h,
            Rect {
                x: 1,
                y: 0,
                w: 4,
                h: 3,
            },
        );
        assert_eq!(bits[(1 * w + 2) as usize], line_pixel());
        assert_eq!(bits[(1 * w + 3) as usize], line_pixel());
        assert_eq!(bits[(1 * w + 4) as usize], dim_pixel());
        // Outside the box the buffer is left exactly as it was.
        assert_eq!(bits[(3 * w + 2) as usize], gdi_line);
        assert_eq!(bits[0], dim_pixel());
    }

    #[test]
    fn rect_from_corners_normalizes_either_drag_direction() {
        let a = point(100, 200);
        let b = point(40, 50);
        assert_eq!(
            Rect::from_corners(a, b),
            Rect {
                x: 40,
                y: 50,
                w: 60,
                h: 150
            }
        );
        assert_eq!(Rect::from_corners(b, a), Rect::from_corners(a, b));
    }

    #[test]
    fn rect_from_equal_corners_is_empty() {
        let a = point(7, 9);
        assert_eq!(
            Rect::from_corners(a, a),
            Rect {
                x: 7,
                y: 9,
                w: 0,
                h: 0
            }
        );
    }

    #[test]
    fn lparam_point_decodes_signed_client_coordinates() {
        let lparam = LPARAM(((-3i16) as u16 as isize) | (((-5i16) as u16 as isize) << 16));
        assert_eq!(lparam_point(lparam).x, -3);
        assert_eq!(lparam_point(lparam).y, -5);
        let lparam = LPARAM(120 | (300 << 16));
        assert_eq!(lparam_point(lparam).x, 120);
        assert_eq!(lparam_point(lparam).y, 300);
    }

    #[test]
    fn wide_array_is_zero_padded() {
        let tip = wide_array::<8>("dokohon");
        assert_eq!(&tip[..8], &[0x64, 0x6F, 0x6B, 0x6F, 0x68, 0x6F, 0x6E, 0]);
    }

    #[test]
    fn text_units_are_null_terminated() {
        assert_eq!(text_units("hi"), vec![0x68, 0x69, 0]);
        assert_eq!(text_units(""), vec![0]);
    }

    #[test]
    fn redact_removes_the_secret_only() {
        assert_eq!(redact("key abc key", "abc"), "key *** key");
        assert_eq!(redact("abc", ""), "abc");
        assert_eq!(redact("nothing", "abc"), "nothing");
    }

    #[test]
    fn log_line_has_time_prefix() {
        let now = SYSTEMTIME {
            wHour: 3,
            wMinute: 4,
            wSecond: 5,
            ..Default::default()
        };
        assert_eq!(format_log_line(&now, "hello"), "03:04:05 hello");
    }

    #[test]
    fn scale_px_converts_logical_constants_to_physical() {
        assert_eq!(scale_px(8, 1.0), 8);
        assert_eq!(scale_px(8, 2.0), 16);
        assert_eq!(scale_px(200, 2.0), 400);
        assert_eq!(scale_px(16, 1.5), 24);
        assert_eq!(scale_px(7, 1.5), 11);
        assert_eq!(scale_px(0, 2.0), 0);
    }

    #[test]
    fn interaction_min_size_is_configurable() {
        // At 200% display scaling the app sets min_size to 16 physical
        // px (the old 8 logical px on screen): a 12-physical-px drag
        // is discarded, a 20-physical-px drag completes.
        let mut ui = Interaction {
            min_size: 16,
            ..Interaction::default()
        };
        ui.hotkey();
        ui.left_down(point(100, 100));
        assert_eq!(ui.left_up(point(112, 120)), DragOutcome::Completed(None));
        assert_eq!(ui.state, UiState::Normal);
        ui.hotkey();
        ui.left_down(point(100, 100));
        assert!(matches!(
            ui.left_up(point(120, 120)),
            DragOutcome::Completed(Some(_))
        ));
    }

    #[test]
    fn text_height_charges_full_pitch_only_between_lines() {
        // px 40, pitch 60 (1.5x): one line is just its glyph height,
        // so a one-line block fits its own height at full scale.
        assert_eq!(text_height(0, 40, 60), 0);
        assert_eq!(text_height(1, 40, 60), 40);
        assert_eq!(text_height(2, 40, 60), 100);
        assert_eq!(text_height(3, 40, 60), 160);
    }

    #[test]
    fn next_block_top_finds_the_nearest_overlapping_block_below() {
        let rects = [
            Rect {
                x: 0,
                y: 0,
                w: 100,
                h: 20,
            },
            Rect {
                x: 10,
                y: 80,
                w: 100,
                h: 20,
            },
            Rect {
                x: 10,
                y: 50,
                w: 100,
                h: 20,
            },
        ];
        assert_eq!(next_block_top(&rects, 0), Some(50));
        assert_eq!(next_block_top(&rects, 2), Some(80));
        assert_eq!(next_block_top(&rects, 1), None);
    }

    #[test]
    fn next_block_top_ignores_disjoint_and_above_blocks() {
        let rects = [
            Rect {
                x: 0,
                y: 100,
                w: 100,
                h: 20,
            },
            Rect {
                x: 300,
                y: 200,
                w: 100,
                h: 20,
            },
            Rect {
                x: 0,
                y: 0,
                w: 100,
                h: 20,
            },
        ];
        // Block 1 is below but horizontally disjoint; block 2 is above.
        assert_eq!(next_block_top(&rects, 0), None);
        assert_eq!(next_block_top(&rects, 9), None);
    }

    #[test]
    fn sideways_bounds_stop_at_the_nearest_neighbour_in_the_same_rows() {
        let me = Rect {
            x: 500,
            y: 100,
            w: 150,
            h: 30,
        };
        let obstacles = [
            // Same rows, ends before `me` starts: bounds the left.
            Rect {
                x: 300,
                y: 100,
                w: 113,
                h: 38,
            },
            // Same rows but farther left: not the nearest, no effect.
            Rect {
                x: 0,
                y: 100,
                w: 100,
                h: 30,
            },
            // Same rows, starts after `me` ends: bounds the right.
            Rect {
                x: 800,
                y: 105,
                w: 200,
                h: 30,
            },
        ];
        assert_eq!(
            sideways_obstacle_bounds(me, &obstacles, 0, 2000),
            (413, 800)
        );
    }

    #[test]
    fn sideways_bounds_ignore_other_rows() {
        let me = Rect {
            x: 500,
            y: 100,
            w: 150,
            h: 30,
        };
        let obstacles = [
            // Different rows entirely.
            Rect {
                x: 300,
                y: 300,
                w: 113,
                h: 38,
            },
        ];
        assert_eq!(
            sideways_obstacle_bounds(me, &obstacles, 10, 2000),
            (10, 2000)
        );
        assert_eq!(sideways_obstacle_bounds(me, &[], 10, 2000), (10, 2000));
    }

    #[test]
    fn sideways_bounds_treat_touching_edges_as_zero_room() {
        // Adjacent table cells share an edge exactly: the obstacle's
        // right edge == rect.x leaves no room on that side (the
        // bound IS the block's own edge), and likewise on the right.
        let me = Rect {
            x: 500,
            y: 100,
            w: 150,
            h: 30,
        };
        let left_touch = [Rect {
            x: 300,
            y: 100,
            w: 200,
            h: 30,
        }];
        assert_eq!(
            sideways_obstacle_bounds(me, &left_touch, 0, 2000),
            (500, 2000)
        );
        let right_touch = [Rect {
            x: 650,
            y: 100,
            w: 100,
            h: 30,
        }];
        assert_eq!(
            sideways_obstacle_bounds(me, &right_touch, 0, 2000),
            (0, 650)
        );
    }

    #[test]
    fn sideways_bounds_block_both_sides_for_an_overlapping_obstacle() {
        // An obstacle interleaved with the block's own rectangle
        // (bounding boxes of neighbouring blocks can overlap even
        // when their lines cannot) leaves no safe sideways room:
        // both bounds land inside the rect, so the budgets measured
        // from the cover come out negative and expansion declines.
        let me = Rect {
            x: 500,
            y: 100,
            w: 150,
            h: 30,
        };
        let obstacles = [Rect {
            x: 550,
            y: 100,
            w: 200,
            h: 30,
        }];
        assert_eq!(
            sideways_obstacle_bounds(me, &obstacles, 0, 2000),
            (750, 550)
        );
    }

    #[test]
    fn result_height_grows_for_long_text_and_shrinks_back_to_the_selection() {
        assert_eq!(result_height(300, 100), 300);
        assert_eq!(result_height(50, 100), 100);
    }

    #[test]
    fn config_template_parses_to_the_defaults() {
        assert_eq!(
            Config::from_toml_str(CONFIG_TEMPLATE).unwrap(),
            Config::default()
        );
    }

    #[test]
    fn hotkey_in_normal_enters_selection_mode_without_a_drag() {
        let mut ui = Interaction::default();
        let outcome = ui.hotkey();
        assert_eq!(outcome, HotkeyOutcome::BeginSelection);
        assert_eq!(ui.state, UiState::Dragging);
        assert_eq!(ui.start, None);
    }

    #[test]
    fn hotkey_in_selection_mode_cancels_before_and_during_a_drag() {
        let mut ui = Interaction::default();
        ui.hotkey();
        assert_eq!(ui.hotkey(), HotkeyOutcome::CancelSelection);
        assert_eq!(ui.state, UiState::Normal);
        ui.hotkey();
        ui.left_down(point(100, 100));
        assert_eq!(ui.hotkey(), HotkeyOutcome::CancelSelection);
        assert_eq!(ui.state, UiState::Normal);
        assert_eq!(ui.start, None);
    }

    #[test]
    fn hotkey_in_showing_translation_dismisses_without_beginning_a_selection() {
        let mut ui = Interaction::default();
        ui.hotkey();
        ui.left_down(point(100, 100));
        assert!(matches!(
            ui.left_up(point(300, 250)),
            DragOutcome::Completed(Some(_))
        ));
        assert_eq!(ui.state, UiState::ShowingTranslation);
        let outcome = ui.hotkey();
        assert_eq!(outcome, HotkeyOutcome::DismissTranslation);
        assert_eq!(ui.state, UiState::Normal);
        assert_eq!(ui.start, None);
    }

    #[test]
    fn left_down_starts_a_drag_only_in_selection_mode() {
        let mut ui = Interaction::default();
        assert_eq!(ui.left_down(point(100, 100)), DragOutcome::Ignored);
        assert_eq!(ui.state, UiState::Normal);
        ui.hotkey();
        assert_eq!(ui.left_down(point(100, 100)), DragOutcome::Started);
        assert_eq!(ui.state, UiState::Dragging);
        assert_eq!(ui.start, Some(point(100, 100)));
        assert_eq!((ui.current.x, ui.current.y), (100, 100));
    }

    #[test]
    fn left_up_completes_the_drag_with_the_dragged_rectangle() {
        let mut ui = Interaction::default();
        ui.hotkey();
        ui.left_down(point(100, 100));
        ui.mouse_move(point(200, 180));
        let outcome = ui.left_up(point(300, 250));
        assert_eq!(
            outcome,
            DragOutcome::Completed(Some(Rect {
                x: 100,
                y: 100,
                w: 200,
                h: 150
            }))
        );
        assert_eq!(ui.state, UiState::ShowingTranslation);
    }

    #[test]
    fn left_up_normalizes_a_drag_up_and_to_the_left() {
        let mut ui = Interaction::default();
        ui.hotkey();
        ui.left_down(point(300, 250));
        let outcome = ui.left_up(point(100, 100));
        assert_eq!(
            outcome,
            DragOutcome::Completed(Some(Rect {
                x: 100,
                y: 100,
                w: 200,
                h: 150
            }))
        );
    }

    #[test]
    fn left_up_discards_a_too_small_drag_and_returns_to_normal() {
        let mut ui = Interaction::default();
        ui.hotkey();
        ui.left_down(point(100, 100));
        assert_eq!(ui.left_up(point(105, 120)), DragOutcome::Completed(None));
        assert_eq!(ui.state, UiState::Normal);
        ui.hotkey();
        ui.left_down(point(100, 100));
        assert_eq!(ui.left_up(point(120, 105)), DragOutcome::Completed(None));
        assert_eq!(ui.state, UiState::Normal);
    }

    #[test]
    fn left_up_accepts_exactly_the_minimum_size() {
        let mut ui = Interaction::default();
        ui.hotkey();
        ui.left_down(point(100, 100));
        let outcome = ui.left_up(point(100 + MIN_SELECTION_SIZE, 100 + MIN_SELECTION_SIZE));
        assert_eq!(
            outcome,
            DragOutcome::Completed(Some(Rect {
                x: 100,
                y: 100,
                w: MIN_SELECTION_SIZE,
                h: MIN_SELECTION_SIZE
            }))
        );
        assert_eq!(ui.state, UiState::ShowingTranslation);
    }

    #[test]
    fn left_up_without_a_drag_in_progress_is_ignored() {
        let mut ui = Interaction::default();
        assert_eq!(ui.left_up(point(300, 250)), DragOutcome::Ignored);
        assert_eq!(ui.state, UiState::Normal);
        ui.hotkey();
        assert_eq!(ui.left_up(point(300, 250)), DragOutcome::Ignored);
        assert_eq!(ui.state, UiState::Dragging);
        ui.left_down(point(100, 100));
        ui.left_up(point(300, 250));
        assert_eq!(ui.left_up(point(400, 400)), DragOutcome::Ignored);
        assert_eq!(ui.state, UiState::ShowingTranslation);
    }

    #[test]
    fn mouse_move_tracks_only_while_a_drag_is_in_progress() {
        let mut ui = Interaction::default();
        ui.mouse_move(point(50, 50));
        assert_eq!((ui.current.x, ui.current.y), (0, 0));
        ui.hotkey();
        ui.mouse_move(point(50, 50));
        assert_eq!((ui.current.x, ui.current.y), (0, 0));
        ui.left_down(point(100, 100));
        ui.mouse_move(point(160, 140));
        assert_eq!((ui.current.x, ui.current.y), (160, 140));
        ui.left_up(point(300, 250));
        ui.mouse_move(point(10, 10));
        assert_eq!((ui.current.x, ui.current.y), (300, 250));
    }

    #[test]
    fn escape_cancels_selection_dismisses_translation_and_ignores_normal() {
        let mut ui = Interaction::default();
        assert_eq!(ui.escape(), EscapeOutcome::Nothing);
        ui.hotkey();
        assert_eq!(ui.escape(), EscapeOutcome::CancelSelection);
        assert_eq!(ui.state, UiState::Normal);
        ui.hotkey();
        ui.left_down(point(100, 100));
        assert_eq!(ui.escape(), EscapeOutcome::CancelSelection);
        assert_eq!(ui.state, UiState::Normal);
        assert_eq!(ui.start, None);
        ui.hotkey();
        ui.left_down(point(100, 100));
        ui.left_up(point(300, 250));
        assert_eq!(ui.escape(), EscapeOutcome::DismissTranslation);
        assert_eq!(ui.state, UiState::Normal);
    }

    #[test]
    fn result_closed_dismisses_only_the_translation_state() {
        let mut ui = Interaction::default();
        ui.result_closed();
        assert_eq!(ui.state, UiState::Normal);
        ui.hotkey();
        ui.result_closed();
        assert_eq!(ui.state, UiState::Dragging);
        ui.left_down(point(100, 100));
        ui.left_up(point(300, 250));
        ui.result_closed();
        assert_eq!(ui.state, UiState::Normal);
    }

    #[test]
    fn full_drag_sequence_returns_to_normal() {
        let mut ui = Interaction::default();
        assert_eq!(ui.hotkey(), HotkeyOutcome::BeginSelection);
        assert_eq!(ui.left_down(point(190, 140)), DragOutcome::Started);
        ui.mouse_move(point(500, 300));
        ui.mouse_move(point(910, 320));
        let outcome = ui.left_up(point(910, 320));
        assert_eq!(
            outcome,
            DragOutcome::Completed(Some(Rect {
                x: 190,
                y: 140,
                w: 720,
                h: 180
            }))
        );
        assert_eq!(ui.state, UiState::ShowingTranslation);
        assert_eq!(ui.hotkey(), HotkeyOutcome::DismissTranslation);
        assert_eq!(ui.state, UiState::Normal);
        assert_eq!(ui.hotkey(), HotkeyOutcome::BeginSelection);
    }

    #[test]
    fn gradient_background_blit_stays_smooth() {
        // Regression test for the sample-4 streaks: the background
        // bitmap (capture resolution) is blitted into a half-size
        // surface. With GDI's default BLACKONWHITE stretch mode the
        // eliminated pixels are AND-combined and a smooth gradient
        // comes out streaked (channel deviations over 100 from the
        // local average); the production helper's HALFTONE mode must
        // keep every pixel close to its neighbours.
        unsafe {
            let (w, h) = (256, 64);
            let mut fill = vec![0u8; (w * h * 4) as usize];
            for y in 0..h {
                for x in 0..w {
                    let i = ((y * w + x) * 4) as usize;
                    fill[i] = (90 + x * 80 / w + y * 40 / h) as u8;
                    fill[i + 1] = (60 + y * 60 / h) as u8;
                    fill[i + 2] = (50 + x * 40 / w + y * 80 / h) as u8;
                    fill[i + 3] = 255;
                }
            }
            let handle = create_gradient_bitmap(&fill, w, h).expect("gradient bitmap");
            let bitmap = HBITMAP(handle as *mut c_void);
            let screen = GetDC(None);
            let dst_dc = CreateCompatibleDC(screen);
            let dst = CreateCompatibleBitmap(screen, w / 2, h / 2);
            let _prev = SelectObject(dst_dc, dst);
            blit_background(dst_dc, bitmap, w, h, w / 2, h / 2);
            let (dw, dh) = (w / 2, h / 2);
            let mut out = vec![0u8; (dw * dh * 4) as usize];
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: 40,
                    biWidth: dw,
                    biHeight: -dh,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let got = GetDIBits(
                screen,
                dst,
                0,
                dh as u32,
                Some(out.as_mut_ptr().cast::<c_void>()),
                &mut info,
                DIB_RGB_COLORS,
            );
            assert!(got != 0, "GetDIBits failed");
            let _ = DeleteObject(dst);
            let _ = DeleteDC(dst_dc);
            let _ = DeleteObject(bitmap);
            ReleaseDC(None, screen);

            let px =
                |x: i32, y: i32, c: usize| -> i32 { out[((y * dw + x) * 4) as usize + c] as i32 };
            let mut max_dev = 0;
            for y in 1..dh - 1 {
                for x in 1..dw - 1 {
                    for c in 0..3 {
                        let avg =
                            (px(x - 1, y, c) + px(x + 1, y, c) + px(x, y - 1, c) + px(x, y + 1, c))
                                / 4;
                        max_dev = max_dev.max((px(x, y, c) - avg).abs());
                    }
                }
            }
            assert!(
                max_dev <= 8,
                "blitted gradient is streaked: max deviation {max_dev}"
            );
        }
    }
}
