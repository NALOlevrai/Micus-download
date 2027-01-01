//! Drag the finished song out of the window (Explorer, Discord, a mail). The wave icon left of the file name is the handle: it
//! renders the whole song, in the chosen format, to a temporary file, then Windows drags that file (the shell's own data object
//! and drop source: CF_HDROP and the rest). A render longer than the press leaves the file ready for the next drag.

use super::{check_name, dropzone, theme::*, App, Dialog, TaskKind};
use crate::core::{encode, export, log};
use eframe::egui::{self, vec2, CursorIcon, Sense, Stroke, Ui};
use std::path::{Path, PathBuf};

/// The room the handle takes left of the name.
pub const WIDTH: f32 = 28.0;

#[derive(Default)]
pub struct DragOut {
    /// The last render: (song folder, song version, file). The version alone starts over in each song.
    rendered: Option<(Option<PathBuf>, u64, PathBuf)>,
    /// Drag this file at the end of the frame.
    go: Option<PathBuf>,
    /// Tests: what would have been dragged.
    #[cfg(test)]
    pub dragged: Option<PathBuf>,
}

/// Where the rendered songs wait; emptied at the next start.
pub fn dir() -> PathBuf {
    std::env::temp_dir().join("micus-drag")
}

pub fn clean() {
    let _ = std::fs::remove_dir_all(dir());
}

/// The handle: a small wave. True when a drag starts on it.
pub fn handle(ui: &mut Ui) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(WIDTH - 8.0, BUTTON_H), Sense::drag());
    let enabled = ui.is_enabled();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, "Drag the song out"));
    let p = ui.painter();
    p.rect_filled(r, RADIUS, if resp.hovered() { BUTTON_HOVER } else { BUTTON });
    for (i, h) in [4.0, 9.0, 12.0, 7.0, 4.0].into_iter().enumerate() {
        p.vline(r.center().x + (i as f32 - 2.0) * 3.0, r.center().y - h / 2.0..=r.center().y + h / 2.0, Stroke::new(1.6, TEXT_QUIET));
    }
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
    resp.drag_started()
}

impl App {
    /// A drag began on the handle: the file is dragged at once when the song was already rendered, else once it is.
    pub(super) fn drag_song(&mut self) {
        let Some(d) = self.doc.as_ref().filter(|d| !d.temp) else { return };
        if let Err(msg) = check_name(&d.export.name) {
            self.dialog = Some(Dialog::Error { title: "Can't save".into(), msg });
            return;
        }
        let file = dir().join(format!("{}.{}", d.export.name.trim(), d.export.format));
        let version = d.ed.version();
        if self.drag_out.rendered.as_ref().is_some_and(|(s, v, f)| *s == self.session && *v == version && *f == file && f.is_file()) {
            self.drag_out.go = Some(file);
            return;
        }
        let enc = encode::find(d.export.format).expect("format from the registry");
        let (opts, len, to) = (export::encode_opts(d.ed.project()), d.len(), file.clone());
        self.run_task("Preparing the song", TaskKind::Drag { file }, move |p, ctl| {
            std::fs::create_dir_all(dir())?;
            encode::export(&p, 0..len, enc, &opts, &to, ctl)?;
            Ok(None)
        });
    }

    /// The render is done: still held, it is dragged; let go, it waits for the next drag.
    pub(super) fn drag_rendered(&mut self, file: PathBuf) {
        let Some(d) = &self.doc else { return };
        self.drag_out.rendered = Some((self.session.clone(), d.ed.version(), file.clone()));
        if self.ctx.input(|i| i.pointer.primary_down()) {
            self.drag_out.go = Some(file);
        } else {
            self.set_status("The song is ready: drag it again.");
        }
    }

    /// End of the frame. Windows runs the drag in its own loop: this returns once the file is dropped or the drag given up.
    pub(super) fn start_drag(&mut self, frame: &eframe::Frame) {
        let Some(file) = self.drag_out.go.take() else { return };
        #[cfg(test)]
        if self.is_test() {
            self.drag_out.dragged = Some(file);
            return;
        }
        if let Err(e) = drag(frame, &file) {
            log::line(&format!("drag out: {e}"));
            self.set_status("The song could not be dragged out.");
        }
        dropzone::release();
        self.ctx.request_repaint();
    }
}

#[cfg(windows)]
fn data_object(file: &Path) -> windows::core::Result<windows::Win32::System::Com::IDataObject> {
    use windows::Win32::UI::Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName};
    use windows::core::HSTRING;
    // SAFETY: plain shell calls on the OLE thread (`dropzone::install` started it).
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(file.as_os_str()), None)?;
        item.BindToHandler(None, &BHID_DataObject)
    }
}

#[cfg(windows)]
fn drag(frame: &eframe::Frame, file: &Path) -> windows::core::Result<()> {
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    use windows::Win32::{Foundation::HWND, System::Ole::DROPEFFECT_COPY, UI::Shell::SHDoDragDrop};
    let hwnd = frame.window_handle().ok().and_then(|h| match h.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as _)),
        _ => None,
    });
    let data = data_object(file)?;
    // SAFETY: our window, on its thread; no drop source of our own, the shell's draws the file under the pointer.
    unsafe { SHDoDragDrop(hwnd, &data, None, DROPEFFECT_COPY) }.map(|_| ())
}

#[cfg(not(windows))]
fn drag(_: &eframe::Frame, _: &Path) -> Result<(), &'static str> {
    Err("Windows only")
}

#[cfg(all(test, windows))]
mod tests {
    /// What the drag carries is the file itself, as Explorer reads it.
    #[test]
    fn the_dragged_data_is_the_file() {
        use windows::Win32::System::{Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL}, Ole::{OleInitialize, CF_HDROP}};
        let file = crate::core::sys::test_root().join("micus drag é.wav");
        std::fs::write(&file, b"x").unwrap();
        // SAFETY: this test's own thread.
        unsafe { OleInitialize(None) }.unwrap();
        let data = super::data_object(&file).unwrap();
        let fmt = FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
        assert!(unsafe { data.QueryGetData(&fmt) }.is_ok());
        let _ = std::fs::remove_file(file);
    }
}
