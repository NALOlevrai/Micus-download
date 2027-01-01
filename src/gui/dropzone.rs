//! Drag and drop onto the window. winit's OLE drop target takes files only, and a link dragged from
//! a browser is text, so on Windows we register our own target. Files reach egui as winit sent them
//! (`hovered_files`, `dropped_files`, see `feed`); a dropped link waits for `take_link`.

use eframe::egui::{DroppedFile, Event, HoveredFile, PointerButton, Pos2, RawInput};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

struct State {
    hovered: Vec<PathBuf>,
    files: Vec<PathBuf>,
    link: Option<String>,
    /// A drag out of the window ended: its button release went to Windows, egui has to be told.
    released: bool,
}

static STATE: Mutex<State> = Mutex::new(State { hovered: Vec::new(), files: Vec::new(), link: None, released: false });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// A file dropped from Explorer, as egui-winit hands it over.
#[derive(Debug)]
pub(super) struct Dropped(pub PathBuf);

impl DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

/// Call from `raw_input_hook`: adds the files held over the window and the ones just dropped.
pub fn feed(raw: &mut RawInput) {
    let mut s = state();
    if std::mem::take(&mut s.released) {
        raw.events.push(Event::PointerButton { pos: Pos2::ZERO, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
        raw.events.push(Event::PointerGone);
    }
    raw.hovered_files.extend(s.hovered.iter().map(|p| HoveredFile { path: Some(p.clone()), ..Default::default() }));
    raw.dropped_files.extend(s.files.drain(..).map(|p| Arc::new(Dropped(p)) as _));
}

/// The next frame sees the left button let go.
pub fn release() {
    state().released = true;
}

/// The web link dropped since the last call.
pub fn take_link() -> Option<String> {
    state().link.take()
}

#[cfg(windows)]
pub use ole::install;

#[cfg(windows)]
mod ole {
    use super::state;
    use crate::core::{link, log};
    use eframe::egui;
    use std::{cell::Cell, ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
    use windows::{
        core::{implement, w, Ref},
        Win32::{
            Foundation::{HWND, POINTL},
            System::{
                Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL},
                DataExchange::RegisterClipboardFormatW,
                Memory::{GlobalLock, GlobalSize, GlobalUnlock},
                Ole::{IDropTarget, IDropTarget_Impl, OleInitialize, RegisterDragDrop, ReleaseStgMedium, CF_HDROP, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE},
                SystemServices::MODIFIERKEYS_FLAGS,
            },
            UI::Shell::{DragQueryFileW, HDROP},
        },
    };

    /// Replaces winit's drop target (it is off, see `run`) on the main window with ours.
    pub fn install(cc: &eframe::CreationContext<'_>) {
        use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
        let Ok(handle) = cc.window_handle() else { return };
        let RawWindowHandle::Win32(h) = handle.as_raw() else { return };
        let target = Target::target(cc.egui_ctx.clone());
        // SAFETY: our own live window, on the thread that created it. OLE (what winit used to start) must run here.
        let res = unsafe { OleInitialize(None).and_then(|()| RegisterDragDrop(HWND(h.hwnd.get() as _), &target)) };
        if let Err(e) = res {
            log::line(&format!("drag and drop: {e}"));
        }
    }

    #[implement(IDropTarget)]
    pub(super) struct Target {
        ctx: egui::Context,
        effect: Cell<DROPEFFECT>,
    }

    impl Target {
        pub(super) fn target(ctx: egui::Context) -> IDropTarget {
            Target { ctx, effect: Cell::new(DROPEFFECT_NONE) }.into()
        }

        /// What the drag carries: files, else a web link. Sets the cursor effect to match.
        fn read(&self, data: Ref<IDataObject>, effect: *mut DROPEFFECT) -> (Vec<PathBuf>, Option<String>) {
            let data = data.ok().ok();
            let files = data.map(files_in).unwrap_or_default();
            let link = if files.is_empty() { data.and_then(link_in) } else { None };
            self.effect.set(if files.is_empty() && link.is_none() { DROPEFFECT_NONE } else { DROPEFFECT_COPY });
            self.set(effect);
            (files, link)
        }

        fn set(&self, effect: *mut DROPEFFECT) {
            // SAFETY: OLE passes a valid pointer to the effect it wants us to fill in.
            if let Some(e) = unsafe { effect.as_mut() } {
                *e = self.effect.get();
            }
        }
    }

    #[allow(non_snake_case)]
    impl IDropTarget_Impl for Target_Impl {
        fn DragEnter(&self, data: Ref<IDataObject>, _keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
            state().hovered = self.read(data, effect).0;
            self.ctx.request_repaint();
            Ok(())
        }

        fn DragOver(&self, _keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
            self.set(effect);
            Ok(())
        }

        fn DragLeave(&self) -> windows::core::Result<()> {
            state().hovered.clear();
            self.ctx.request_repaint();
            Ok(())
        }

        fn Drop(&self, data: Ref<IDataObject>, _keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
            let (files, link) = self.read(data, effect);
            let mut s = state();
            s.hovered.clear();
            s.files.extend(files);
            s.link = link;
            self.ctx.request_repaint();
            Ok(())
        }
    }

    /// The `format` of the drag as global memory.
    fn medium(data: &IDataObject, format: u16) -> Option<STGMEDIUM> {
        let fmt = FORMATETC { cfFormat: format, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
        // SAFETY: `fmt` outlives the call; a format the source doesn't have is just an error.
        unsafe { data.GetData(&fmt).ok() }
    }

    /// The paths of a file drag (Explorer).
    fn files_in(data: &IDataObject) -> Vec<PathBuf> {
        let Some(mut m) = medium(data, CF_HDROP.0) else { return Vec::new() };
        // SAFETY: CF_HDROP in an HGLOBAL medium is a DROPFILES block, which `DragQueryFileW` reads.
        let paths = unsafe {
            let drop = HDROP(m.u.hGlobal.0);
            (0..DragQueryFileW(drop, u32::MAX, None))
                .map(|i| {
                    let mut buf = vec![0u16; DragQueryFileW(drop, i, None) as usize + 1];
                    let n = DragQueryFileW(drop, i, Some(&mut buf)) as usize;
                    PathBuf::from(OsString::from_wide(&buf[..n]))
                })
                .collect()
        };
        // SAFETY: `m` came from `GetData` and is released once.
        unsafe { ReleaseStgMedium(&mut m) };
        paths
    }

    /// The web link of a browser drag: its URL format, else its text.
    fn link_in(data: &IDataObject) -> Option<String> {
        // SAFETY: registering a clipboard format by name has no preconditions.
        let url_w = unsafe { RegisterClipboardFormatW(w!("UniformResourceLocatorW")) } as u16;
        [url_w, CF_UNICODETEXT.0].into_iter().find_map(|format| {
            let mut m = medium(data, format)?;
            // SAFETY: both formats are NUL-terminated UTF-16 in global memory; the read stops at its size.
            let text = unsafe {
                let h = m.u.hGlobal;
                let p = GlobalLock(h) as *const u16;
                let text = (!p.is_null()).then(|| {
                    let all = std::slice::from_raw_parts(p, GlobalSize(h) / 2);
                    String::from_utf16_lossy(all.split(|&c| c == 0).next().unwrap_or_default())
                });
                let _ = GlobalUnlock(h);
                ReleaseStgMedium(&mut m);
                text
            };
            let first = text?.lines().next()?.trim().to_string();
            link::is_url(&first).then_some(first)
        })
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::{ole::Target, *};
    use eframe::egui;
    use windows::Win32::{
        Foundation::POINTL,
        System::{
            Ole::{IDropTarget, OleGetClipboard, OleInitialize, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE},
            SystemServices::MODIFIERKEYS_FLAGS,
        },
    };

    /// Enters and drops what is on the clipboard on a target, as OLE would: (cursor effect, files held over it).
    fn drag(target: &IDropTarget) -> (DROPEFFECT, Vec<PathBuf>) {
        let data = unsafe { OleGetClipboard() }.unwrap();
        let (mut effect, pt) = (DROPEFFECT_NONE, POINTL { x: 0, y: 0 });
        unsafe { target.DragEnter(&data, MODIFIERKEYS_FLAGS(0), pt, &mut effect) }.unwrap();
        let held = state().hovered.clone();
        let mut dropped = DROPEFFECT_NONE;
        unsafe { target.Drop(&data, MODIFIERKEYS_FLAGS(0), pt, &mut dropped) }.unwrap();
        assert_eq!(effect, dropped);
        (effect, held)
    }

    /// Needs the clipboard (it overwrites it): `cargo test -- --ignored drops_`.
    #[test]
    #[ignore]
    fn drops_take_files_and_links_but_not_other_text() {
        unsafe { OleInitialize(None) }.unwrap();
        let target: IDropTarget = Target::target(egui::Context::default());
        let mut clip = arboard::Clipboard::new().unwrap();
        for (text, link) in [("https://example.com/watch?v=abc", true), ("two words", false), ("ftp://example.com/a", false)] {
            clip.set_text(text).unwrap();
            let (effect, held) = drag(&target);
            assert_eq!((effect, held.is_empty(), take_link().is_some()), (if link { DROPEFFECT_COPY } else { DROPEFFECT_NONE }, true, link), "{text}");
        }
        // Files, put on the clipboard the way Explorer's Copy does.
        let file = crate::core::sys::test_root().join("micus drop é.txt");
        std::fs::write(&file, "x").unwrap();
        let ps = std::process::Command::new("powershell").args(["-NoProfile", "-Command", "Set-Clipboard -LiteralPath $env:MICUS_FILE"]).env("MICUS_FILE", &file).status().unwrap();
        assert!(ps.success());
        let (effect, held) = drag(&target);
        assert_eq!((effect, held, take_link()), (DROPEFFECT_COPY, vec![file.clone()], None));
        let mut raw = RawInput::default();
        feed(&mut raw);
        assert_eq!(raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect::<Vec<_>>(), vec![file.clone()]);
        assert!(raw.hovered_files.is_empty(), "the highlight ends with the drop");
        let _ = std::fs::remove_file(file);
    }
}
