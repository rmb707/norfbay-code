//! Native outbound file drag-and-drop so local files shown in NB Code can be dragged
//! straight into external apps (Discord, Mail, Finder, browsers, Slack, etc.).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_PREVIEW_BYTES: usize = 512 * 1024;

static OUTBOUND_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn is_active() -> bool {
    OUTBOUND_DRAG_ACTIVE.load(Ordering::Acquire)
}

#[cfg(test)]
pub(crate) fn set_active_for_test(active: bool) {
    OUTBOUND_DRAG_ACTIVE.store(active, Ordering::Release);
}

fn emit_drag_out_end(window: &tauri::WebviewWindow) {
    let _ = window.eval("window.dispatchEvent(new CustomEvent('nb-native-drag-out-end'));");
}

fn percent_decode_uri_path(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = ((bytes[i + 1] as char).to_digit(16), (bytes[i + 2] as char).to_digit(16))
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn user_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let raw = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    #[cfg(not(windows))]
    let raw = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    raw.filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Rejects sensitive credential stores, private keys, browser cookie jars, and `.env` secrets.
pub fn is_protected_secret_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let lower = raw.to_ascii_lowercase().replace('\\', "/");
    let norm = format!("/{}/", lower.trim_matches('/'));

    for dir in ["/.ssh/", "/.aws/", "/.gnupg/", "/.kube/", "/library/keychains/", "/.nb-code/access-key.json/"] {
        if norm.contains(dir) {
            return true;
        }
    }

    let file_name = path.file_name().and_then(|n| n.to_str()).map(|n| n.to_ascii_lowercase()).unwrap_or_default();

    if file_name == "access-key.json" {
        return true;
    }
    if norm.contains("/browser-profiles/") && file_name == "cookies.json" {
        return true;
    }
    if matches!(file_name.as_str(), "id_rsa" | "id_ed25519" | "id_ecdsa" | "id_dsa") {
        return true;
    }
    if file_name == ".env"
        || (file_name.starts_with(".env.") && !matches!(file_name.as_str(), ".env.example" | ".env.sample" | ".env.template"))
    {
        return true;
    }

    let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "pem" | "p12" | "key" | "pfx" | "jks")
}

/// Normalizes and validates a requested local file path before starting a native OS drag.
pub fn validate_drag_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("No file was given.".into());
    }

    let stripped = if let Some(rest) = trimmed.strip_prefix("file://") {
        let decoded = percent_decode_uri_path(rest);
        if let Some(after_host) = decoded.strip_prefix("localhost/") {
            format!("/{after_host}")
        } else if let Some(win_drive) = decoded.strip_prefix('/')
            && win_drive.len() >= 2
            && win_drive.as_bytes()[0].is_ascii_alphabetic()
            && win_drive.as_bytes()[1] == b':'
        {
            // Handle Windows file:///C:/... URIs by dropping the leading slash before the drive letter.
            win_drive.to_string()
        } else {
            decoded
        }
    } else {
        trimmed.to_string()
    };

    let expanded = if let Some(rest) = stripped.strip_prefix("~/").or_else(|| stripped.strip_prefix("~\\")) {
        match user_home_dir() {
            Some(home) => home.join(rest),
            None => PathBuf::from(&stripped),
        }
    } else {
        PathBuf::from(&stripped)
    };

    let canon = std::fs::canonicalize(&expanded).map_err(|_| "That file could not be found.".to_string())?;
    if !canon.is_file() {
        return Err("Only files can be dragged.".into());
    }
    if is_protected_secret_path(&canon) {
        return Err("That file can't be dragged from here.".into());
    }
    Ok(canon)
}

/// Strips Windows `\\?\` / `\\?\UNC\` verbatim prefixes so external apps accept `CF_HDROP` paths.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn strip_verbatim_prefix(raw: &str) -> String {
    if raw.len() >= 8 && raw[..8].eq_ignore_ascii_case(r"\\?\UNC\") {
        format!(r"\\{}", &raw[8..])
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.to_string()
    }
}

/// Decodes a base64 PNG preview capped at `MAX_PREVIEW_BYTES`. Malformed or oversized data is ignored cleanly.
pub fn decode_preview_png(raw: Option<&str>) -> Option<Vec<u8>> {
    let input = raw?.trim();
    if input.is_empty() {
        return None;
    }
    let body = input.strip_prefix("data:image/png;base64,").or_else(|| input.strip_prefix("data:image/png;BASE64,")).unwrap_or(input);

    let mut out = Vec::with_capacity((body.len() / 4).saturating_mul(3).min(MAX_PREVIEW_BYTES));
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    let mut seen_pad = false;

    for b in body.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            seen_pad = true;
            continue;
        }
        if seen_pad {
            return None;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            if out.len() >= MAX_PREVIEW_BYTES {
                return None;
            }
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }

    (!out.is_empty()).then_some(out)
}

#[tauri::command]
pub fn start_file_drag(window: tauri::WebviewWindow, path: String, preview_png_base64: Option<String>) -> Result<(), String> {
    let canon = validate_drag_path(&path)?;
    let preview_png = decode_preview_png(preview_png_base64.as_deref());
    OUTBOUND_DRAG_ACTIVE.store(true, Ordering::Release);
    if let Err(err) = platform::begin_drag(window.clone(), canon, preview_png) {
        OUTBOUND_DRAG_ACTIVE.store(false, Ordering::Release);
        emit_drag_out_end(&window);
        return Err(err);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{OUTBOUND_DRAG_ACTIVE, emit_drag_out_end};
    use objc2::rc::Retained;
    use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{
        NSApplication, NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession, NSDraggingSource, NSEvent,
        NSEventModifierFlags, NSEventType, NSImage, NSPasteboardWriting, NSView, NSWindow, NSWorkspace,
    };
    use objc2_foundation::{NSArray, NSData, NSPoint, NSRect, NSSize, NSString, NSURL};
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    const MAX_LOCAL_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
    static NEXT_DRAG_ID: AtomicU64 = AtomicU64::new(1);

    struct DragSourceIvars {
        id: u64,
        window: tauri::WebviewWindow,
    }

    define_class!(
        // SAFETY: NSObject has no subclassing invariants and DragSourceIvars contains safe Rust types.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "NBCodeDragSource"]
        #[ivars = DragSourceIvars]
        struct NBCodeDragSource;

        unsafe impl NSObjectProtocol for NBCodeDragSource {}

        unsafe impl NSDraggingSource for NBCodeDragSource {
            #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
            fn source_operation_mask(&self, _session: &NSDraggingSession, context: NSDraggingContext) -> NSDragOperation {
                if context == NSDraggingContext::OutsideApplication { NSDragOperation::Copy } else { NSDragOperation::None }
            }

            #[unsafe(method(draggingSession:endedAtPoint:operation:))]
            fn ended_at_point(&self, _session: &NSDraggingSession, _screen_point: NSPoint, _operation: NSDragOperation) {
                OUTBOUND_DRAG_ACTIVE.store(false, Ordering::Release);
                emit_drag_out_end(&self.ivars().window);
                let finished_id = self.ivars().id;
                let win = self.ivars().window.clone();
                // Drop the retained source on the next main-loop tick so `&self` has returned first.
                let _ = win.run_on_main_thread(move || {
                    ACTIVE_SOURCE.with(|slot| {
                        let mut guard = slot.borrow_mut();
                        if guard.as_ref().is_some_and(|(id, _)| *id == finished_id) {
                            *guard = None;
                        }
                    });
                });
            }
        }
    );

    thread_local! {
        static ACTIVE_SOURCE: RefCell<Option<(u64, Retained<NBCodeDragSource>)>> = const { RefCell::new(None) };
    }

    fn fit_preview_size(size: NSSize) -> NSSize {
        let (w, h) = (size.width, size.height);
        if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
            return NSSize::new(64.0, 64.0);
        }
        let max_dim = w.max(h);
        let target_max = max_dim.clamp(32.0, 112.0);
        let scale = target_max / max_dim;
        NSSize::new((w * scale).max(1.0), (h * scale).max(1.0))
    }

    fn is_previewable_image(path: &Path) -> bool {
        let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
        matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tiff" | "tif" | "heic")
            && std::fs::metadata(path).is_ok_and(|m| m.len() <= MAX_LOCAL_IMAGE_BYTES)
    }

    fn build_drag_image(path: &Path, ns_path: &NSString, preview_png: Option<&[u8]>) -> Retained<NSImage> {
        if let Some(bytes) = preview_png {
            let data = NSData::with_bytes(bytes);
            if let Some(img) = NSImage::initWithData(NSImage::alloc(), &data) {
                img.setSize(fit_preview_size(img.size()));
                return img;
            }
        }
        if is_previewable_image(path)
            && let Some(img) = NSImage::initWithContentsOfFile(NSImage::alloc(), ns_path)
        {
            img.setSize(fit_preview_size(img.size()));
            return img;
        }
        let icon = NSWorkspace::sharedWorkspace().iconForFile(ns_path);
        icon.setSize(NSSize::new(64.0, 64.0));
        icon
    }

    fn resolve_drag_event(mtm: MainThreadMarker, ns_window: &NSWindow) -> Option<Retained<NSEvent>> {
        let app = NSApplication::sharedApplication(mtm);
        if let Some(current) = app.currentEvent() {
            let kind = current.r#type();
            if (kind == NSEventType::LeftMouseDown || kind == NSEventType::LeftMouseDragged)
                && current.windowNumber() == ns_window.windowNumber()
            {
                return Some(current);
            }
        }
        if NSEvent::pressedMouseButtons() & 1 == 0 {
            return None;
        }
        let screen_point = NSEvent::mouseLocation();
        let win_point = ns_window.convertPointFromScreen(screen_point);
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            NSEventType::LeftMouseDragged,
            win_point,
            NSEventModifierFlags::empty(),
            0.0,
            ns_window.windowNumber(),
            None,
            0,
            1,
            1.0,
        )
    }

    pub fn begin_drag(window: tauri::WebviewWindow, path: PathBuf, preview_png: Option<Vec<u8>>) -> Result<(), String> {
        let win_for_cb = window.clone();
        window
            .with_webview(move |wv| {
                let Some(mtm) = MainThreadMarker::new() else {
                    OUTBOUND_DRAG_ACTIVE.store(false, Ordering::Release);
                    emit_drag_out_end(&win_for_cb);
                    return;
                };
                // SAFETY: Tauri executes `with_webview` on the main thread with valid NSView and NSWindow pointers.
                let (Some(view), Some(ns_window)) =
                    (unsafe { wv.inner().cast::<NSView>().as_ref() }, unsafe { wv.ns_window().cast::<NSWindow>().as_ref() })
                else {
                    OUTBOUND_DRAG_ACTIVE.store(false, Ordering::Release);
                    emit_drag_out_end(&win_for_cb);
                    return;
                };

                let Some(event) = resolve_drag_event(mtm, ns_window) else {
                    OUTBOUND_DRAG_ACTIVE.store(false, Ordering::Release);
                    emit_drag_out_end(&win_for_cb);
                    return;
                };

                let path_str = path.to_string_lossy();
                let ns_path = NSString::from_str(&path_str);
                let ns_url = NSURL::fileURLWithPath(&ns_path);
                let drag_image = build_drag_image(&path, &ns_path, preview_png.as_deref());

                let writer: &ProtocolObject<dyn NSPasteboardWriting> = ProtocolObject::from_ref(&*ns_url);
                let item = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), writer);
                let loc_in_view = view.convertPoint_fromView(event.locationInWindow(), None);
                let img_size = drag_image.size();
                let frame =
                    NSRect::new(NSPoint::new(loc_in_view.x - img_size.width / 2.0, loc_in_view.y - img_size.height / 2.0), img_size);
                // SAFETY: `drag_image` is a valid NSImage instance passed as the dragging item's contents.
                unsafe {
                    item.setDraggingFrame_contents(frame, Some(&drag_image));
                }

                let drag_id = NEXT_DRAG_ID.fetch_add(1, Ordering::Relaxed);
                let allocated = NBCodeDragSource::alloc(mtm).set_ivars(DragSourceIvars { id: drag_id, window: win_for_cb.clone() });
                // SAFETY: `init` of NSObject.
                let source: Retained<NBCodeDragSource> = unsafe { msg_send![super(allocated), init] };

                ACTIVE_SOURCE.with(|slot| {
                    *slot.borrow_mut() = Some((drag_id, source.clone()));
                });

                let items = NSArray::from_retained_slice(&[item]);
                let source_proto: &ProtocolObject<dyn NSDraggingSource> = ProtocolObject::from_ref(&*source);
                let session = view.beginDraggingSessionWithItems_event_source(&items, &event, source_proto);
                session.setAnimatesToStartingPositionsOnCancelOrFail(true);
            })
            .map_err(|e| format!("Could not start file drag: {e}"))
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{OUTBOUND_DRAG_ACTIVE, emit_drag_out_end};
    use gtk::gdk;
    use gtk::glib::SignalHandlerId;
    use gtk::prelude::*;
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::atomic::Ordering;

    fn file_uri(path: &Path) -> String {
        let mut out = String::from("file://");
        for byte in path.to_string_lossy().as_bytes() {
            let b = *byte;
            if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }

    pub fn begin_drag(window: tauri::WebviewWindow, path: PathBuf, _preview_png: Option<Vec<u8>>) -> Result<(), String> {
        let win_for_cb = window.clone();
        window
            .with_webview(move |wv| {
                let widget: gtk::Widget = wv.inner().upcast();
                let uri = file_uri(&path);
                let targets = gtk::TargetList::new(&[gtk::TargetEntry::new("text/uri-list", gtk::TargetFlags::OTHER_APP, 0)]);

                let ids: Rc<RefCell<(Option<SignalHandlerId>, Option<SignalHandlerId>)>> = Rc::new(RefCell::new((None, None)));

                let data_id = widget.connect_drag_data_get(move |_, _, selection, _, _| {
                    selection.set_uris(&[uri.as_str()]);
                });

                let ids_end = ids.clone();
                let win_end = win_for_cb.clone();
                let end_id = widget.connect_drag_end(move |w, _| {
                    OUTBOUND_DRAG_ACTIVE.store(false, Ordering::Release);
                    emit_drag_out_end(&win_end);
                    let (d, e) = {
                        let mut guard = ids_end.borrow_mut();
                        (guard.0.take(), guard.1.take())
                    };
                    if let Some(id) = d {
                        w.disconnect(id);
                    }
                    if let Some(id) = e {
                        w.disconnect(id);
                    }
                });

                *ids.borrow_mut() = (Some(data_id), Some(end_id));

                let started = widget.drag_begin_with_coordinates(&targets, gdk::DragAction::COPY, 1, None, -1, -1);
                if started.is_none() {
                    OUTBOUND_DRAG_ACTIVE.store(false, Ordering::Release);
                    emit_drag_out_end(&win_for_cb);
                    let (d, e) = {
                        let mut guard = ids.borrow_mut();
                        (guard.0.take(), guard.1.take())
                    };
                    if let Some(id) = d {
                        widget.disconnect(id);
                    }
                    if let Some(id) = e {
                        widget.disconnect(id);
                    }
                }
            })
            .map_err(|e| format!("Could not start file drag: {e}"))
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::{OUTBOUND_DRAG_ACTIVE, emit_drag_out_end};
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows_sys::Win32::Foundation::{
        DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL,
        E_OUTOFMEMORY, E_POINTER, GlobalFree, HGLOBAL, POINT, S_FALSE, S_OK,
    };
    use windows_sys::Win32::System::Com::{DATADIR_GET, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL};
    use windows_sys::Win32::System::Memory::{GHND, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows_sys::Win32::System::Ole::{CF_HDROP, DROPEFFECT_COPY, DROPEFFECT_NONE, DoDragDrop, OleInitialize, OleUninitialize};
    use windows_sys::Win32::System::SystemServices::MK_LBUTTON;
    use windows_sys::Win32::UI::Shell::{DROPFILES, SHCreateStdEnumFmtEtc};
    use windows_sys::core::{BOOL, GUID, HRESULT};

    const IID_IUNKNOWN: GUID = GUID::from_u128(0x0000_0000_0000_0000_c000_0000_0000_0046);
    const IID_IDATAOBJECT: GUID = GUID::from_u128(0x0000_010e_0000_0000_c000_0000_0000_0046);
    const IID_IDROPSOURCE: GUID = GUID::from_u128(0x0000_0121_0000_0000_c000_0000_0000_0046);

    fn guid_eq(a: &GUID, b: &GUID) -> bool {
        a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
    }

    fn alloc_hdrop(path: &Path) -> Option<HGLOBAL> {
        let cleaned = super::strip_verbatim_prefix(&path.to_string_lossy());
        let mut wide: Vec<u16> = std::ffi::OsStr::new(&cleaned).encode_wide().collect();
        wide.push(0);
        wide.push(0);
        let header_len = std::mem::size_of::<DROPFILES>();
        let total = header_len + wide.len() * std::mem::size_of::<u16>();
        // SAFETY: Allocates zero-initialized moveable global memory for CF_HDROP.
        unsafe {
            let hmem = GlobalAlloc(GHND, total);
            if hmem.is_null() {
                return None;
            }
            let ptr = GlobalLock(hmem);
            if ptr.is_null() {
                GlobalFree(hmem);
                return None;
            }
            let df = DROPFILES { pFiles: header_len as u32, pt: POINT { x: 0, y: 0 }, fNC: 0, fWide: 1 };
            std::ptr::write(ptr.cast::<DROPFILES>(), df);
            let dst = ptr.cast::<u8>().add(header_len).cast::<u16>();
            std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
            GlobalUnlock(hmem);
            Some(hmem)
        }
    }

    #[repr(C)]
    struct DropSourceVtbl {
        query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        query_continue_drag: unsafe extern "system" fn(*mut c_void, BOOL, u32) -> HRESULT,
        give_feedback: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
    }

    #[repr(C)]
    struct SimpleDropSource {
        vtbl: *const DropSourceVtbl,
        refs: AtomicU32,
    }

    static DROP_SOURCE_VTBL: DropSourceVtbl = DropSourceVtbl {
        query_interface: ds_query_interface,
        add_ref: ds_add_ref,
        release: ds_release,
        query_continue_drag: ds_query_continue_drag,
        give_feedback: ds_give_feedback,
    };

    unsafe extern "system" fn ds_query_interface(this: *mut c_void, riid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        unsafe {
            *out = std::ptr::null_mut();
            if riid.is_null() {
                return E_INVALIDARG;
            }
            if guid_eq(&*riid, &IID_IUNKNOWN) || guid_eq(&*riid, &IID_IDROPSOURCE) {
                *out = this;
                ds_add_ref(this);
                S_OK
            } else {
                E_NOINTERFACE
            }
        }
    }

    unsafe extern "system" fn ds_add_ref(this: *mut c_void) -> u32 {
        unsafe { (*this.cast::<SimpleDropSource>()).refs.fetch_add(1, Ordering::Relaxed) + 1 }
    }

    unsafe extern "system" fn ds_release(this: *mut c_void) -> u32 {
        unsafe {
            let prev = (*this.cast::<SimpleDropSource>()).refs.fetch_sub(1, Ordering::AcqRel);
            if prev == 1 {
                drop(Box::from_raw(this.cast::<SimpleDropSource>()));
            }
            prev - 1
        }
    }

    unsafe extern "system" fn ds_query_continue_drag(_this: *mut c_void, escape_pressed: BOOL, key_state: u32) -> HRESULT {
        if escape_pressed != 0 {
            DRAGDROP_S_CANCEL
        } else if (key_state & MK_LBUTTON) == 0 {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    unsafe extern "system" fn ds_give_feedback(_this: *mut c_void, _effect: u32) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }

    #[repr(C)]
    struct DataObjectVtbl {
        query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        get_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
        get_data_here: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
        query_get_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC) -> HRESULT,
        get_canonical_format_etc: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut FORMATETC) -> HRESULT,
        set_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *const STGMEDIUM, BOOL) -> HRESULT,
        enum_format_etc: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT,
        d_advise: unsafe extern "system" fn(*mut c_void, *const FORMATETC, u32, *mut c_void, *mut u32) -> HRESULT,
        d_unadvise: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
        enum_d_advise: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    }

    #[repr(C)]
    struct FileDataObject {
        vtbl: *const DataObjectVtbl,
        refs: AtomicU32,
        path: PathBuf,
    }

    static DATA_OBJECT_VTBL: DataObjectVtbl = DataObjectVtbl {
        query_interface: do_query_interface,
        add_ref: do_add_ref,
        release: do_release,
        get_data: do_get_data,
        get_data_here: do_not_impl_medium,
        query_get_data: do_query_get_data,
        get_canonical_format_etc: do_not_impl_fmt,
        set_data: do_not_impl_set,
        enum_format_etc: do_enum_format_etc,
        d_advise: do_not_impl_advise,
        d_unadvise: do_not_impl_unadvise,
        enum_d_advise: do_not_impl_enum_advise,
    };

    fn is_hdrop_format(fmt: *const FORMATETC) -> bool {
        if fmt.is_null() {
            return false;
        }
        unsafe {
            let f = &*fmt;
            f.cfFormat == CF_HDROP && (f.tymed & (TYMED_HGLOBAL as u32)) != 0 && (f.dwAspect & DVASPECT_CONTENT) != 0
        }
    }

    unsafe extern "system" fn do_query_interface(this: *mut c_void, riid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        unsafe {
            *out = std::ptr::null_mut();
            if riid.is_null() {
                return E_INVALIDARG;
            }
            if guid_eq(&*riid, &IID_IUNKNOWN) || guid_eq(&*riid, &IID_IDATAOBJECT) {
                *out = this;
                do_add_ref(this);
                S_OK
            } else {
                E_NOINTERFACE
            }
        }
    }

    unsafe extern "system" fn do_add_ref(this: *mut c_void) -> u32 {
        unsafe { (*this.cast::<FileDataObject>()).refs.fetch_add(1, Ordering::Relaxed) + 1 }
    }

    unsafe extern "system" fn do_release(this: *mut c_void) -> u32 {
        unsafe {
            let prev = (*this.cast::<FileDataObject>()).refs.fetch_sub(1, Ordering::AcqRel);
            if prev == 1 {
                drop(Box::from_raw(this.cast::<FileDataObject>()));
            }
            prev - 1
        }
    }

    unsafe extern "system" fn do_query_get_data(_this: *mut c_void, fmt: *const FORMATETC) -> HRESULT {
        if is_hdrop_format(fmt) { S_OK } else { DV_E_FORMATETC }
    }

    unsafe extern "system" fn do_get_data(this: *mut c_void, fmt: *const FORMATETC, medium: *mut STGMEDIUM) -> HRESULT {
        if medium.is_null() {
            return E_POINTER;
        }
        if !is_hdrop_format(fmt) {
            return DV_E_FORMATETC;
        }
        unsafe {
            let Some(hmem) = alloc_hdrop(&(*this.cast::<FileDataObject>()).path) else {
                return E_OUTOFMEMORY;
            };
            *medium = STGMEDIUM { tymed: TYMED_HGLOBAL as u32, u: STGMEDIUM_0 { hGlobal: hmem }, pUnkForRelease: std::ptr::null_mut() };
            S_OK
        }
    }

    unsafe extern "system" fn do_not_impl_medium(_: *mut c_void, _: *const FORMATETC, _: *mut STGMEDIUM) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "system" fn do_not_impl_fmt(_: *mut c_void, _: *const FORMATETC, _: *mut FORMATETC) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "system" fn do_not_impl_set(_: *mut c_void, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "system" fn do_enum_format_etc(_: *mut c_void, direction: u32, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        unsafe { *out = std::ptr::null_mut() };
        if direction != DATADIR_GET as u32 {
            return E_NOTIMPL;
        }
        let fmt = FORMATETC {
            cfFormat: CF_HDROP,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT,
            lindex: -1,
            tymed: TYMED_HGLOBAL as u32,
        };
        unsafe { SHCreateStdEnumFmtEtc(1, &fmt, out) }
    }
    unsafe extern "system" fn do_not_impl_advise(_: *mut c_void, _: *const FORMATETC, _: u32, _: *mut c_void, _: *mut u32) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "system" fn do_not_impl_unadvise(_: *mut c_void, _: u32) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "system" fn do_not_impl_enum_advise(_: *mut c_void, out: *mut *mut c_void) -> HRESULT {
        if !out.is_null() {
            unsafe { *out = std::ptr::null_mut() };
        }
        E_NOTIMPL
    }

    pub fn begin_drag(window: tauri::WebviewWindow, path: PathBuf, _preview_png: Option<Vec<u8>>) -> Result<(), String> {
        let win_for_cb = window.clone();
        window
            .with_webview(move |_wv| {
                unsafe {
                    let ole_hr = OleInitialize(std::ptr::null());
                    let data_obj =
                        Box::into_raw(Box::new(FileDataObject { vtbl: &DATA_OBJECT_VTBL, refs: AtomicU32::new(1), path })).cast::<c_void>();
                    let drop_src =
                        Box::into_raw(Box::new(SimpleDropSource { vtbl: &DROP_SOURCE_VTBL, refs: AtomicU32::new(1) })).cast::<c_void>();
                    let mut effect: u32 = DROPEFFECT_NONE;
                    let _ = DoDragDrop(data_obj, drop_src, DROPEFFECT_COPY, &mut effect);
                    do_release(data_obj);
                    ds_release(drop_src);
                    if ole_hr == S_OK || ole_hr == S_FALSE {
                        OleUninitialize();
                    }
                }
                OUTBOUND_DRAG_ACTIVE.store(false, Ordering::Release);
                emit_drag_out_end(&win_for_cb);
            })
            .map_err(|e| format!("Could not start file drag: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nb-drag-out-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn validates_regular_file_and_rejects_missing_or_directory() {
        let dir = temp_dir("valid");
        let clip = dir.join("my video.mp4");
        fs::write(&clip, b"fake mp4").unwrap();

        let canon = validate_drag_path(&clip.to_string_lossy()).unwrap();
        assert_eq!(canon, fs::canonicalize(&clip).unwrap());

        let file_uri = format!("file://{}", clip.to_string_lossy().replace(' ', "%20"));
        assert_eq!(validate_drag_path(&file_uri).unwrap(), canon);

        assert_eq!(validate_drag_path("").unwrap_err(), "No file was given.");
        assert_eq!(validate_drag_path(&dir.join("missing.mp4").to_string_lossy()).unwrap_err(), "That file could not be found.");
        assert_eq!(validate_drag_path(&dir.to_string_lossy()).unwrap_err(), "Only files can be dragged.");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocks_secret_stores_and_private_keys_but_allows_env_examples() {
        let dir = temp_dir("secrets");
        let blocked_paths = [
            dir.join(".ssh/id_rsa"),
            dir.join(".ssh/config"),
            dir.join(".aws/credentials"),
            dir.join(".gnupg/secring.gpg"),
            dir.join(".kube/config"),
            dir.join("Library/Keychains/login.keychain-db"),
            dir.join(".nb-code/access-key.json"),
            dir.join("browser-profiles/default/cookies.json"),
            dir.join("keys/id_ed25519"),
            dir.join("keys/cert.pem"),
            dir.join("keys/store.p12"),
            dir.join("keys/server.key"),
            dir.join("app/.env"),
            dir.join("app/.env.local"),
            dir.join("app/.env.production"),
        ];
        for path in &blocked_paths {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"secret").unwrap();
            assert_eq!(
                validate_drag_path(&path.to_string_lossy()).unwrap_err(),
                "That file can't be dragged from here.",
                "expected blocked: {}",
                path.display()
            );
        }

        for allowed in [".env.example", ".env.sample", ".env.template", "demo.mp4", "report.html"] {
            let path = dir.join("app").join(allowed);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"ok").unwrap();
            assert!(validate_drag_path(&path.to_string_lossy()).is_ok(), "expected allowed: {}", path.display());
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn decodes_preview_png_and_enforces_size_cap() {
        assert_eq!(decode_preview_png(Some("SGVsbG8=")), Some(b"Hello".to_vec()));
        assert_eq!(decode_preview_png(Some("data:image/png;base64,SGVsbG8=")), Some(b"Hello".to_vec()));
        assert_eq!(decode_preview_png(Some("")), None);
        assert_eq!(decode_preview_png(Some("not*valid!base64")), None);
        let huge = "A".repeat((MAX_PREVIEW_BYTES / 3 + 10) * 4);
        assert_eq!(decode_preview_png(Some(&huge)), None);
    }

    #[test]
    fn strips_windows_verbatim_path_prefixes() {
        assert_eq!(strip_verbatim_prefix(r"\\?\C:\Users\owner\clip.mp4"), r"C:\Users\owner\clip.mp4");
        assert_eq!(strip_verbatim_prefix(r"\\?\UNC\server\share\clip.mp4"), r"\\server\share\clip.mp4");
        assert_eq!(strip_verbatim_prefix(r"\\?\unc\server\share\clip.mp4"), r"\\server\share\clip.mp4");
        assert_eq!(strip_verbatim_prefix(r"C:\Users\owner\clip.mp4"), r"C:\Users\owner\clip.mp4");
        assert_eq!(strip_verbatim_prefix("/tmp/clip.mp4"), "/tmp/clip.mp4");
    }
}
