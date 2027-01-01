//! The editor window (eframe/egui): songs panel, editor, transport, export bar, task strip,
//! dialogs and settings. All audio work goes through `core`; playback through `player`.

mod audio;
mod bank_ui;
mod bubble;
#[cfg(feature = "dev")]
mod dev;
mod dragout;
mod dropzone;
#[cfg(feature = "dev")]
mod drive;
mod find;
mod fx_rows;
mod hush;
mod inputs;
mod instruments;
mod keep;
mod keys;
pub(crate) mod lat;
mod link_win;
mod menus;
mod live;
mod monitor;
mod note_rec;
#[cfg(feature = "dev")]
mod dev_script;
mod player;
mod recorder;
mod settings_win;
mod song_ops;
mod sample_drop;
mod search;
mod sound_panel;
pub(crate) mod songs_panel;
mod sfx;
mod theme;
mod tracks;
#[cfg(test)]
mod uitest;
mod wave;
mod window;

use crate::core::{
    decode, detect,
    edit::{self, map_position, Change, Clip, Edit},
    editor::Editor,
    effects::{self, chain, Effect},
    encode, export, link, log,
    model::{Project, Source},
    pack,
    record::{self, Take},
    session::{self, UiState},
    settings::{Settings, WindowGeom},
    songs, sys,
    task::{Task, TaskCtl},
    tools::{self, Tool},
    Error,
};
use eframe::egui::{self, pos2, vec2, Align, Align2, Button, Color32, FontId, Frame, Layout, Margin, Panel, Rect, RichText, Sense, Stroke, Ui};
use link_win::LinkWin;
use player::{PlayState, Player};
use settings_win::{SettingsWin, Tab};
use std::{
    collections::HashSet,
    ffi::OsString,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use theme::*;
use tracks::TrackEvent;
use wave::{fmt_frames, selected_blocks, View, Wave};

/// What an autosave saved: the project's version and the window state.
type SaveState = (u64, UiState);

enum Mode {
    Normal,
    #[cfg(feature = "dev")]
    Perf { frames: u32, cpu: Vec<f32>, wall: Vec<f32>, last: Option<Instant> },
    #[cfg(feature = "dev")]
    Drive(Box<drive::Drive>),
    /// GUI tests (uitest): their own songs folder, no settings file, a silent player;
    /// `record` feeds a generated take of that many seconds instead of a microphone.
    #[cfg(test)]
    Test { songs: PathBuf, restore: bool },
}

/// Opens the window. `args` are the command-line arguments after the program name.
pub fn run(args: &[OsString]) -> i32 {
    // The dev drives report their own failures.
    if cfg!(feature = "dev") && args.first().is_some_and(|a| a.to_string_lossy().starts_with("--dev")) {
        return open_window(args);
    }
    guarded(|| open_window(args), || message_box(&failure("stopped because of an error")))
}

fn open_window(args: &[OsString]) -> i32 {
    let file = args.first().map(PathBuf::from);
    // Dev builds read the `--dev-*` flags (see dev.rs); a normal build takes the first argument as a file.
    #[cfg(feature = "dev")]
    let (mode, file) = match dev::parse(args) {
        Err(code) => return code,
        Ok(Some(parsed)) => parsed,
        Ok(None) => (Mode::Normal, file),
    };
    #[cfg(not(feature = "dev"))]
    let mode = Mode::Normal;
    let normal = matches!(mode, Mode::Normal);
    // A second window would restore and garbage-collect the first one's session: refuse to start.
    if normal && sys::another_instance_running() {
        message_box("Micus is already open. Use the open window.");
        return 0;
    }
    let settings = if normal { Settings::load() } else { Settings::default() };
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(concat!("Micus ", env!("CARGO_PKG_VERSION")))
        .with_inner_size(window::SIZE)
        .with_min_inner_size([760.0, 440.0])
        // Ours on Windows (see dropzone): winit's takes files only.
        .with_drag_and_drop(cfg!(not(windows)))
        // Empty icon = eframe sets none, so the .ico from the exe resource wins (see set_window_icon).
        .with_icon(egui::IconData::default());
    if normal && let Some(w) = &settings.window {
        if w.width >= 760 && w.height >= 440 {
            viewport = viewport.with_inner_size([w.width as f32, w.height as f32]);
        }
        if window::on_screen(w.x, w.y) {
            viewport = viewport.with_position([w.x as f32, w.y as f32]);
        }
        viewport = viewport.with_maximized(w.maximized);
    }
    // Dev drives open far off-screen so they don't pop over the user's work (not minimized:
    // eframe skips the UI then). The real-drop run needs to be seen by a mouse.
    #[cfg(feature = "dev")]
    if dev::off_screen(&mode) {
        viewport = viewport.with_position([-20_000.0, -20_000.0]);
    }
    let options = eframe::NativeOptions {
        viewport,
        // Ctrl+X/C/V reach the app shortcuts as plain keys (see keys::clipboard_events_for_text_fields).
        clipboard_shortcuts: false,
        ..Default::default()
    };
    let run = eframe::run_native(
        "Micus",
        options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
            #[cfg(windows)]
            {
                window::set_window_icon(cc);
                dropzone::install(cc);
            }
            Ok(Box::new(App::new(cc.egui_ctx.clone(), settings, mode, file)))
        }),
    );
    if let Err(e) = run {
        eprintln!("eframe: {e}");
        log::line(&format!("eframe: {e}"));
        if normal {
            message_box(&failure("could not start"));
        }
        return 1;
    }
    sys::cleanup_temp();
    #[cfg(feature = "dev")]
    return dev::exit_code();
    #[cfg(not(feature = "dev"))]
    0
}

fn failure(what: &str) -> String {
    format!("Micus {what}: the details are in {}", sys::app_dir().join("micus.log").display())
}

/// Calls `tell` when a panic gets out of `run`, the only kind that ends the app: one caught on the way (live synth, tasks) stays silent.
fn guarded(run: impl FnOnce() -> i32, tell: impl FnOnce()) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|_| {
        tell();
        101
    })
}

fn message_box(text: &str) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MessageBoxW};
        let w = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        MessageBoxW(std::ptr::null_mut(), w(text).as_ptr(), w("Micus").as_ptr(), MB_ICONINFORMATION);
    }
    #[cfg(not(windows))]
    eprintln!("{text}");
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Back,
    Forward,
    BlockStart,
    BlockEnd,
}

#[derive(Clone, Debug, PartialEq)]
enum Action {
    Open,
    OpenPath(PathBuf),
    /// Ctrl+V with a web link, or a link dropped from the browser.
    ImportLink(String),
    /// The whole song, to the file named in the bottom bar.
    Save,
    /// The time range or the blocks selected, to that file.
    SaveSelection,
    PickFolder,
    PlayPause,
    Stop,
    Loop,
    /// Starts or stops recording.
    Record,
    Escape,
    Cut,
    Copy,
    Paste,
    Delete,
    Trim,
    SelectAll,
    Undo,
    Redo,
    /// Cuts the block under the playhead (the selected track's, or every track's with no selection).
    Split,
    /// Arrow keys: the playhead steps 4 screen pixels (back, forward), or jumps to a block edge (start, end).
    Playhead(Step),
    Effect(&'static str),
    FindSilences,
    FindClicks,
    /// Delete the selected silences / repair the selected clicks.
    ApplyFind,
    Settings,
    /// Settings, Tools tab: pick another ffmpeg.exe.
    BrowseFfmpeg,
    /// The list of sounds: choose the file the selected track's sound plays.
    ChooseSample,
    About,
    /// Right-click menus: a new empty track at this index, a copy of this track, this track gone.
    AddTrack(usize),
    DuplicateTrack(usize),
    DeleteTrack(usize),
    /// A block whose file is missing is taken out (track, block).
    RemoveBlock(usize, usize),
    /// The songs panel: type this song's new name.
    StartRename(PathBuf),
    OpenLog,
    /// A new blank song (Ctrl+N).
    NewSong,
    /// The songs panel: open this song folder, rename it (folder, new name), send it to the Recycle Bin,
    /// export it as a .micus file, show it (or an export) in Explorer.
    SwitchSong(PathBuf),
    RenameSong(PathBuf, String),
    DeleteSong(PathBuf),
    ExportPack(PathBuf),
    ShowInFolder(PathBuf),
    /// Pick again the file of the missing source with this id.
    Locate(u64),
    /// Ctrl+F: the search field ready.
    SearchSounds,
    /// The Sons tab without a key: Settings, API keys.
    KeysSettings,
}

impl Action {
    fn from_id(id: &str) -> Option<Action> {
        use Action::*;
        Some(match id {
            "new_song" => NewSong,
            "open" => Open,
            "save" => Save,
            "save_selection" => SaveSelection,
            "play_pause" => PlayPause,
            "escape" => Escape,
            "cut" => Cut,
            "copy" => Copy,
            "paste" => Paste,
            "delete" => Delete,
            "select_all" => SelectAll,
            "undo" => Undo,
            "redo" => Redo,
            "split" => Split,
            "trim" => Trim,
            "loop" => Loop,
            "record" => Record,
            "find_silences" => FindSilences,
            "find_clicks" => FindClicks,
            "search_sounds" => SearchSounds,
            "playhead_back" => Playhead(Step::Back),
            "playhead_forward" => Playhead(Step::Forward),
            "block_start" => Playhead(Step::BlockStart),
            "block_end" => Playhead(Step::BlockEnd),
            other => Effect(effects::CLEAN_UP.into_iter().find(|k| other.strip_prefix("effect.") == Some(k))?),
        })
    }

    fn id(&self) -> Option<String> {
        use Action::*;
        Some(
            match self {
                NewSong => "new_song",
                Open => "open",
                Save => "save",
                SaveSelection => "save_selection",
                PlayPause => "play_pause",
                Escape => "escape",
                Cut => "cut",
                Copy => "copy",
                Paste => "paste",
                Delete => "delete",
                SelectAll => "select_all",
                Undo => "undo",
                Redo => "redo",
                Split => "split",
                Trim => "trim",
                Loop => "loop",
                Record => "record",
                FindSilences => "find_silences",
                FindClicks => "find_clicks",
                SearchSounds => "search_sounds",
                Playhead(Step::Back) => "playhead_back",
                Playhead(Step::Forward) => "playhead_forward",
                Playhead(Step::BlockStart) => "block_start",
                Playhead(Step::BlockEnd) => "block_end",
                Effect(k) => return Some(format!("effect.{k}")),
                _ => return None,
            }
            .to_string(),
        )
    }
}

enum Dialog {
    Error { title: String, msg: String },
    Effect { effect: &'static dyn Effect, values: Vec<f32> },
    /// `notices`: the third-party notices are shown.
    About { notices: bool },
    /// The tools prompt; `then` runs once they are downloaded.
    Tools { missing: Vec<Tool>, then: Then },
    Notice { title: String, msg: String },
    /// Close was asked while a file is being written.
    StopSaving,
    /// Close was asked and the song could not be written.
    AutosaveFailed,
}

/// Files going into the song (see `App::insert_at`): kept whole, to run again once ffmpeg is there.
#[derive(Clone)]
struct Insert {
    paths: Vec<PathBuf>,
    into: Option<u64>,
    at: u64,
    name: Option<String>,
    level: bool,
}

/// The buttons of an empty song.
#[derive(Clone, Copy)]
enum Start {
    Record,
    Play,
    Open,
}

/// The three ways to start, in the middle of the empty timeline; they go as soon as the song has a track.
fn empty_buttons(ui: &mut Ui, area: egui::Rect) -> Option<Start> {
    let size = egui::vec2(((area.width() - 64.0) / 3.0).min(176.0), 104.0);
    let mut clicked = None;
    let buttons = [(Start::Record, "Record"), (Start::Play, "Play an instrument"), (Start::Open, "Open a sound")];
    for (i, (start, label)) in buttons.into_iter().enumerate() {
        let r = egui::Rect::from_center_size(area.center() + egui::vec2((i as f32 - 1.0) * (size.x + 16.0), 0.0), size);
        let resp = ui.interact(r, ui.make_persistent_id(("start", i)), egui::Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        let p = ui.painter();
        p.rect(r, theme::RADIUS, if resp.hovered() { theme::BUTTON_HOVER } else { theme::BUTTON }, egui::Stroke::new(1.0, theme::BORDER_STRONG), egui::StrokeKind::Inside);
        let (c, s) = (r.center() - egui::vec2(0.0, 16.0), egui::Stroke::new(2.0, theme::TEXT));
        match start {
            Start::Record => {
                p.circle_filled(c, 11.0, theme::CLIP);
            }
            // Three piano keys.
            Start::Play => {
                let keys = egui::Rect::from_center_size(c, egui::vec2(30.0, 24.0));
                p.rect_stroke(keys, 2, s, egui::StrokeKind::Middle);
                for x in [keys.left() + 10.0, keys.right() - 10.0] {
                    p.vline(x, keys.center().y..=keys.bottom(), s);
                    p.rect_filled(egui::Rect::from_center_size(egui::pos2(x, keys.top() + 7.0), egui::vec2(6.0, 14.0)), 0, theme::TEXT);
                }
            }
            // A folder.
            Start::Open => {
                let o = |x: f32, y: f32| c + egui::vec2(x, y);
                p.add(egui::Shape::closed_line(vec![o(-15.0, -11.0), o(-4.0, -11.0), o(0.0, -6.0), o(15.0, -6.0), o(15.0, 11.0), o(-15.0, 11.0)], s));
            }
        }
        p.text(r.center() + egui::vec2(0.0, 28.0), egui::Align2::CENTER_CENTER, label, theme::semibold(13.0), theme::TEXT);
        if resp.clicked() {
            clicked = Some(start);
        }
    }
    clicked
}

/// What continues after the tools are downloaded.
enum Then {
    Open(PathBuf),
    Insert(Insert),
    Link(String),
    /// Settings, Tools tab.
    Nothing,
    /// A job that only says this when it is done (a song exported from the panel).
    Status(String),
}

enum TaskKind {
    Edit,
    /// A file going in at the playhead: a video asks for ffmpeg if it is missing.
    Insert(Insert),
    /// `part`: only the selection.
    Save { target: PathBuf, part: bool },
    /// The song rendering to be dragged out.
    Drag { file: PathBuf },
    /// A finished take going into the project: its files go once the session has it.
    Take(Take),
    /// A finished take of notes: its recovery file goes once the session has it.
    Notes(crate::core::instrument::take::Finished),
}

/// What the opening task is reading.
enum Opening {
    File(PathBuf),
    /// A take that becomes a new project.
    Take(Take),
}

struct ExportBar {
    name: String,
    folder: PathBuf,
    format: &'static str,
    /// The user chose the format: it no longer follows the sources.
    picked: bool,
    menu_open: bool,
    /// Targets the user agreed to replace this session, with what went in (the whole song or a selection): the other one asks again.
    confirmed: HashSet<(PathBuf, bool)>,
    /// A save was asked onto this existing file: REPLACE shows until the name changes. `true`: it saves the selection.
    armed: Option<(PathBuf, bool)>,
}

impl ExportBar {
    fn target(&self) -> PathBuf {
        self.folder.join(format!("{}.{}", self.name.trim(), self.format))
    }
}

struct Doc {
    ed: Editor,
    name: String,
    wave: Wave,
    export: ExportBar,
    play_origin: u64,
    /// The selected blocks when playback was started: it plays them, whatever is clicked meanwhile.
    play_sel: Option<Range<u64>>,
    looping: bool,
    task: Option<(TaskKind, Instant)>,
    /// Stands in while a new project is being recorded: replaced by the take once it is in.
    temp: bool,
    /// Find silences / Find clicks mode.
    find: Option<find::Find>,
    /// Files this song was exported to, oldest first (the songs panel lists the ones still there).
    exports: Vec<PathBuf>,
    /// The last export that holds the whole song as a sound (listening to it from the list plays that file).
    whole_export: Option<PathBuf>,
}

impl Doc {
    /// Playback is over: the playhead goes back where it started, and the view with it unless the user moved it meanwhile.
    fn back_to_origin(&mut self) {
        self.wave.playhead = self.play_origin;
        if !self.wave.free {
            self.wave.reveal();
        }
    }

    /// `session`: where the work is autosaved (`None` in dev modes that must not touch it).
    fn new(project: Project, name: String, last_folder: Option<&Path>, session: Option<PathBuf>) -> Self {
        let export = ExportBar {
            name: export::default_name(&project),
            folder: export::default_folder(&project, last_folder),
            format: export::default_format(&project),
            picked: false,
            menu_open: false,
            confirmed: HashSet::new(),
            armed: None,
        };
        Doc { ed: Editor::new(project, session), name, wave: Wave::new(View::default()), export, play_origin: 0, play_sel: None, looping: false, task: None, temp: false, find: None, exports: Vec::new(), whole_export: None }
    }

    /// A restored song (its audio is still loading). `song` is its name: the default file name to save under.
    fn restored(ed: Editor, ui: UiState, song: &str, last_folder: Option<&Path>) -> Self {
        let format = encode::find(&ui.export_format).map_or_else(|| export::default_format(ed.project()), |e| e.key());
        let folder = if ui.export_folder.as_os_str().is_empty() { export::default_folder(ed.project(), last_folder) } else { ui.export_folder };
        let name = if ui.export_name.is_empty() { song.to_string() } else { ui.export_name };
        let export = ExportBar { name, folder, format, picked: ui.format_picked, menu_open: false, confirmed: HashSet::new(), armed: None };
        let mut wave = Wave::new(View { start: ui.view_start, fpp: ui.frames_per_pixel });
        wave.playhead = ui.playhead;
        wave.zone = ui.zone.map(|[a, b]| a..b).filter(|r| !r.is_empty());
        wave.track = ui.track.unwrap_or(0);
        wave.heights = ui.track_heights.into_iter().collect();
        Doc { ed, name: song.to_string(), wave, export, play_origin: ui.playhead, play_sel: None, looping: ui.looping, task: None, temp: false, find: None, exports: ui.exports, whole_export: ui.whole_export }
    }

    /// What the session keeps besides the audio.
    fn ui_state(&self) -> UiState {
        UiState {
            name: self.name.clone(),
            view_start: self.wave.view.start,
            frames_per_pixel: self.wave.view.fpp,
            playhead: self.wave.playhead,
            zone: self.wave.zone.as_ref().map(|s| [s.start, s.end]),
            looping: self.looping,
            track: Some(self.wave.track),
            track_heights: {
                let mut h: Vec<(u64, f32)> = self.wave.heights.iter().filter(|(id, _)| self.ed.project().track_index(**id).is_some()).map(|(id, h)| (*id, *h)).collect();
                h.sort_by_key(|x| x.0);
                h
            },
            whole_export: self.whole_export.clone(),
            export_name: self.export.name.clone(),
            export_folder: self.export.folder.clone(),
            export_format: self.export.format.to_string(),
            format_picked: self.export.picked,
            exports: self.exports.clone(),
        }
    }

    fn len(&self) -> u64 {
        self.ed.project().len()
    }
}

struct App {
    ctx: egui::Context,
    settings: Settings,
    doc: Option<Doc>,
    opening: Option<(Task<Source>, Opening, Instant)>,
    /// Notes being recorded on an instrument track (instead of `rec`).
    note_rec: Option<note_rec::NoteRec>,
    /// Finished (or recovered) takes waiting to be added, oldest first.
    takes: Vec<Take>,
    note_takes: Vec<crate::core::instrument::take::Finished>,
    /// What was played without recording (`keep`).
    phrase: keep::Phrase,
    /// Folder of the open song, where it is autosaved (`None` in perf runs).
    session: Option<PathBuf>,
    /// The folder holding every song (`None` in perf runs).
    songs_root: Option<PathBuf>,
    /// The other songs folder, listed with it: Micus' own, used when the Music one refuses (then the two swap).
    songs_other: Option<PathBuf>,
    /// The songs panel's list, read again when `songs_dirty` or every few seconds.
    songs: Vec<songs::Song>,
    songs_at: Instant,
    songs_dirty: bool,
    /// A song name being typed in the panel.
    rename: Option<songs_panel::Rename>,
    /// A .micus file being unpacked into a new song.
    importing: Option<(Task<PathBuf>, Instant)>,
    /// The window title last sent.
    title: String,
    /// Screenshots: the songs list is given, not read from the folder.
    #[cfg(test)]
    songs_pinned: bool,
    /// The doc comes from a song and its audio is still loading: a failure sets the song aside.
    restoring: bool,
    /// A file given on the command line while a session is restoring: inserted once it has loaded.
    pending_insert: Option<PathBuf>,
    /// The other files of a drop on a blank song: they follow the first one into its track once it is open.
    /// (editor version, UI state) last written to the session, and when the next write is due.
    saved: Option<SaveState>,
    /// The session write running on its own thread, and the state it saves.
    saving: Option<(std::thread::JoinHandle<crate::core::Result<()>>, SaveState)>,
    save_due: Option<Instant>,
    /// The last autosave failed: the status line said so once.
    save_failed: bool,
    /// Stop was chosen while saving: the close goes through without asking again.
    closing: bool,
    /// Close anyway was picked: the song that could not be written no longer holds the window.
    close_anyway: bool,
    dialog: Option<Dialog>,
    settings_win: Option<SettingsWin>,
    /// The Sons tab: Freesound results, previews, the kept sound being added.
    sfx: sfx::Sfx,
    /// The one search field.
    search: search::SearchState,
    link: Option<LinkWin>,
    /// The song rendered for a drag out of the window, and its path once the drag is to start.
    drag_out: dragout::DragOut,
    /// Downloading ffmpeg / yt-dlp, then what continues.
    tools_task: Option<(Task<()>, Then, Instant)>,
    /// The recorded instruments: their download and what the song needs.
    bank: bank_ui::BankState,
    hush: hush::Hush,
    /// The clipboard sequence number when audio was last copied: Ctrl+V pastes that audio, not an older link.
    clip_seq: Option<u32>,
    player: Player,
    /// The notes played on an instrument track (their own output stream).
    live: live::Live,
    instr: instruments::Instr,
    /// Space was pressed while the song opens: it plays as soon as its sound is ready.
    play_wait: bool,
    clip: Option<edit::Clips>,
    status: Option<(String, Instant)>,
    /// The transport dropped the song's length for lack of room (last frame): the status bar shows it instead.
    length_dropped: bool,
    queue: Vec<Action>,
    geom: Option<WindowGeom>,
    mode: Mode,
}

/// What Delete and Find act on: the selected blocks, or every track that has audio.
fn targets(d: &Doc) -> Vec<(usize, Range<u64>)> {
    let p = d.ed.project();
    if d.wave.sel.is_empty() {
        return p.tracks.iter().enumerate().filter(|(_, t)| !t.is_empty()).map(|(i, t)| (i, 0..t.len())).collect();
    }
    let mut v: Vec<(usize, Range<u64>)> = d.wave.sel.iter().filter_map(|(id, r)| Some((p.track_index(*id)?, r.clone()))).collect();
    v.sort_by_key(|(t, r)| (*t, r.start));
    v
}

fn file_name(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// The core message without the decoder's technical detail in parentheses (it is in the log).
fn friendly(e: &Error) -> String {
    let m = e.to_string();
    // Find the "(" that matches the final ")": file names and details can hold parentheses too.
    let mut depth = 0;
    for (i, c) in m.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' if depth == 1 && m[..i].ends_with(' ') => return format!("{}.", m[..i].trim_end()),
            '(' => depth -= 1,
            _ if depth == 0 => break,
            _ => {}
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friendly_drops_only_the_trailing_detail() {
        let f = |s: &str| friendly(&Error::Msg(s.into()));
        assert_eq!(f("song (live).mp3 is damaged (unsupported feature: core (probe): none)"), "song (live).mp3 is damaged.");
        assert_eq!(f("Cannot open take (2).wav"), "Cannot open take (2).wav");
        assert_eq!(f("Busy"), "Busy");
    }

    #[test]
    fn only_a_panic_that_ends_the_app_shows_a_box() {
        let mut told = 0;
        assert_eq!(super::guarded(|| 3, || told += 1), 3);
        let caught = || i32::from(std::panic::catch_unwind(|| panic!("caught on the way")).is_err());
        assert_eq!(super::guarded(caught, || told += 1), 1);
        assert_eq!(told, 0);
        assert_eq!(super::guarded(|| panic!("ends the app"), || told += 1), 101);
        assert_eq!(told, 1);
    }
}

impl App {
    fn new(ctx: egui::Context, settings: Settings, mode: Mode, file: Option<PathBuf>) -> Self {
        #[cfg(test)]
        let player = if matches!(mode, Mode::Test { .. }) { Player::silent(ctx.clone()) } else { Player::new(ctx.clone(), settings.output_device.clone()) };
        #[cfg(not(test))]
        let player = Player::new(ctx.clone(), settings.output_device.clone());
        #[cfg(test)]
        let sfx_player = if matches!(mode, Mode::Test { .. }) { Player::silent(ctx.clone()) } else { Player::new(ctx.clone(), settings.output_device.clone()) };
        #[cfg(not(test))]
        let sfx_player = Player::new(ctx.clone(), settings.output_device.clone());
        let songs_root = match &mode {
            Mode::Normal => Some(songs::root()),
            #[cfg(feature = "dev")]
            Mode::Drive(d) => Some(d.session_dir().with_file_name("songs")),
            #[cfg(test)]
            Mode::Test { songs, .. } => Some(songs.clone()),
            #[cfg(feature = "dev")]
            Mode::Perf { .. } => None,
        };
        let songs_other = match &mode {
            Mode::Normal => Some(crate::core::sys::local_dir().join("songs")),
            #[cfg(test)]
            Mode::Test { songs, .. } => Some(songs.with_file_name("fallback-songs")),
            #[cfg(feature = "dev")]
            _ => None,
        };
        // The sound presets: next to the settings, or beside the songs in a test or a dev run.
        let sounds = match &mode {
            Mode::Normal => crate::core::instrument::preset::sounds_dir(),
            #[cfg(feature = "dev")]
            Mode::Drive(d) => d.session_dir().with_file_name("sounds"),
            #[cfg(test)]
            Mode::Test { songs, .. } => songs.with_file_name("sounds"),
            #[cfg(feature = "dev")]
            Mode::Perf { .. } => std::env::temp_dir().join("micus-perf-sounds"),
        };
        #[cfg(test)]
        let live = if matches!(mode, Mode::Test { .. }) { live::Live::silent(ctx.clone()) } else { live::Live::new(ctx.clone(), settings.output_device.clone()) };
        #[cfg(not(test))]
        let live = live::Live::new(ctx.clone(), settings.output_device.clone());
        let (feel, input) = (inputs::Feel::of(&settings), settings.instrument_input.clone());
        let mut instr = instruments::Instr::new(sounds, feel, input.as_deref());
        instr.inputs.iter_mut().for_each(|i| {
            i.connect(live.voice_tx());
            i.monitor(live.monitor());
        });
        let mut app = App {
            ctx,
            settings,
            doc: None,
            opening: None,
            takes: Vec::new(),
            note_rec: None,
            note_takes: Vec::new(),
            phrase: Default::default(),
            session: None,
            songs_root,
            songs_other,
            songs: Vec::new(),
            songs_at: Instant::now(),
            songs_dirty: true,
            rename: None,
            importing: None,
            title: String::new(),
            #[cfg(test)]
            songs_pinned: false,
            restoring: false,
            pending_insert: None,
            saved: None,
            saving: None,
            save_due: None,
            save_failed: false,
            closing: false,
            close_anyway: false,
            dialog: None,
            settings_win: None,
            sfx: sfx::Sfx::new(sfx_player),
            search: Default::default(),
            link: None,
            drag_out: Default::default(),
            tools_task: None,
            bank: Default::default(),
            hush: Default::default(),
            clip_seq: None,
            player,
            live,
            instr,
            play_wait: false,
            clip: None,
            status: None,
            length_dropped: false,
            queue: Vec::new(),
            geom: None,
            mode,
        };
        match &app.mode {
            // The last song comes back as it was (the old single session first becomes a song); a sound
            // given too is inserted into it, a .micus file is opened as a new song.
            Mode::Normal => {
                app.choose_songs_folder();
                app.adopt_old_session(&sys::session_dir());
                app.open_last_song();
                dragout::clean();
                match file {
                    Some(f) if is_pack(&f) => app.import_pack(f),
                    Some(f) if app.has_sound() => app.pending_insert = Some(f),
                    Some(f) => app.open_now(f),
                    None => {}
                }
            }
            #[cfg(feature = "dev")]
            Mode::Perf { .. } | Mode::Drive(_) => app.start_dev(file),
            #[cfg(test)]
            Mode::Test { .. } => app.start_test(file),
        }
        app
    }

    fn persist(&self) -> bool {
        matches!(self.mode, Mode::Normal)
    }

    // What the dev modes (dev.rs) and the GUI tests (uitest) change; a normal build has none of them.
    #[cfg(not(test))]
    fn is_test(&self) -> bool {
        false
    }

    #[cfg(not(feature = "dev"))]
    fn is_dev_probe(&self) -> bool {
        false
    }

    fn save_settings(&self) {
        if self.persist()
            && let Err(e) = self.settings.save()
        {
            log::line(&format!("settings: {e}"));
        }
    }

    /// A task runs (or a take waits to be added): editing waits.
    fn busy(&self) -> bool {
        self.opening.is_some() || self.tools_task.is_some() || self.importing.is_some() || self.sfx.adding.is_some() || !self.takes.is_empty() || !self.note_takes.is_empty() || self.doc.as_ref().is_some_and(|d| d.ed.is_locked())
    }

    fn set_status(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), Instant::now()));
    }

    fn error(&mut self, title: &str, e: &Error) {
        if *e != Error::Cancelled {
            self.dialog = Some(Dialog::Error { title: title.into(), msg: friendly(e) });
        }
    }

    /// Why an action is unavailable now (shown as the tooltip of its greyed-out control).
    fn blocked(&self, a: &Action) -> Option<&'static str> {
        use Action::*;
        if self.recording() {
            return if matches!(a, Record | PlayPause | About | OpenLog | ShowInFolder(_)) { None } else { Some("Stop the recording first") };
        }
        if matches!(a, Settings | KeysSettings | SearchSounds | BrowseFfmpeg | About | OpenLog | ShowInFolder(_)) {
            return None;
        }
        if self.busy() && !matches!(a, Copy | PlayPause | Stop | Loop | Escape | SelectAll) {
            return Some("Wait for the current task to finish");
        }
        if matches!(a, NewSong | SwitchSong(_) | StartRename(_) | RenameSong(..) | DeleteSong(_) | ExportPack(_)) {
            let blank = matches!(a, ExportPack(dir) if self.session.as_ref() == Some(dir) && !self.has_sound());
            return self.doc.as_ref().is_some_and(|d| d.find.is_some()).then_some("Click Done first").or(blank.then_some("Nothing to export yet"));
        }
        // A blank song (a stand-in with no sound yet) offers what a closed editor did.
        let Some(d) = self.doc.as_ref().filter(|d| !d.temp) else {
            return if matches!(a, Open | OpenPath(_) | ImportLink(_) | Record | AddTrack(_)) { None } else { Some("Open a sound first") };
        };
        if let Some(f) = &d.find {
            return match a {
                PlayPause | Stop | Loop | Escape | Save | PickFolder => None,
                SaveSelection => Some("Click Done first"),
                ApplyFind | Delete if f.kind == find::Kind::Silences || *a == ApplyFind => (f.task.is_some() || f.selected().is_empty()).then_some("Nothing selected"),
                _ => Some("Click Done first"),
            };
        }
        let none = d.wave.sel.is_empty();
        match a {
            SaveSelection if d.wave.play_range().is_none() => Some("Select something first"),
            ApplyFind => Some("Find silences or clicks first"),
            Cut | Copy | Trim | Effect(_) | FindSilences | FindClicks if none => Some("Select some audio first"),
            Copy if !d.ed.project().is_loaded() => Some("Wait for the current task to finish"),
            Paste if self.clip.is_none() => Some("Copy or cut some audio first"),
            Undo if !d.ed.can_undo() => Some("Nothing to undo"),
            Redo if !d.ed.can_redo() => Some("Nothing to redo"),
            _ => None,
        }
    }

    fn shortcut(&self, a: &Action) -> String {
        a.id().map(|id| keys::first_key(&self.settings.shortcuts, &id)).unwrap_or_default()
    }

    // ---- frame loop ----

    fn poll(&mut self) {
        if let Some((task, _, _)) = &self.opening
            && let Some(r) = task.try_result()
        {
            let (_, what, _) = self.opening.take().unwrap();
            match (r, what) {
                (Ok(source), Opening::File(path)) => {
                    self.opened(source, Some(path));
                }
                (Ok(source), Opening::Take(take)) => {
                    self.opened(source, None);
                    self.autosave(true);
                    if !self.save_failed {
                        take.discard();
                    }
                }
                (Err(e), Opening::File(path)) => {
                    if !self.ask_tools(&e, &path, Then::Open(path.clone())) {
                        self.error("Can't open this file", &e);
                    }
                }
                // The take stays on disk for the next launch.
                (Err(e), Opening::Take(_)) => {
                    self.blank_again();
                    self.error("Can't add the recording", &e);
                }
            }
        }
        if let Some((t, _, _)) = &self.tools_task
            && let Some(r) = t.try_result()
        {
            let (_, then, _) = self.tools_task.take().unwrap();
            match r {
                Ok(()) => match then {
                    Then::Open(p) => self.open_now(p),
                    Then::Insert(files) => self.insert_at(files),
                    Then::Link(url) => self.queue.push(Action::ImportLink(url)),
                    Then::Nothing => {}
                    Then::Status(msg) => self.set_status(msg),
                },
                Err(e) if matches!(then, Then::Status(_)) => self.error("Can't export the song", &e),
                Err(e) => self.error("Can't download the tools", &e),
            }
            if let Some(w) = &mut self.settings_win {
                w.refresh_tools(&self.settings);
            }
        }
        if let Some((t, _)) = &self.importing
            && let Some(r) = t.try_result()
        {
            self.importing = None;
            match r {
                Ok(dir) => {
                    self.songs_dirty = true;
                    self.switch_song(dir);
                }
                Err(e) => self.error("Can't open this song", &e),
            }
        }
        self.add_takes();
        self.add_note_takes();
        self.watch_phrase();
        let Some(d) = &mut self.doc else { return };
        let tracks_before: Vec<u64> = d.ed.project().tracks.iter().map(|t| t.id).collect();
        let Some(r) = d.ed.poll() else { return };
        let kind = d.task.take().map(|(k, _)| k);
        let unloaded = !d.ed.is_locked() && !d.ed.project().is_loaded();
        // A take of notes or a paste may bring a track: the selected one stays (the next one goes on).
        let brings = matches!(kind, Some(TaskKind::Insert(_) | TaskKind::Take(_)));
        match (r, kind) {
            (Ok(changes), Some(TaskKind::Take(take))) => {
                self.after_edit(&changes);
                self.autosave(true);
                if !self.save_failed {
                    take.discard();
                }
            }
            (Ok(changes), Some(TaskKind::Notes(take))) => {
                self.after_edit(&changes);
                self.autosave(true);
                if !self.save_failed {
                    take.discard(); // the song has its notes now
                }
            }
            // The take stays on disk for the next launch.
            (Err(e), Some(TaskKind::Notes(_) | TaskKind::Take(_))) => {
                self.error("Can't add the recording", &e);
                self.after_edit(&[]);
            }
            (Ok(changes), Some(TaskKind::Insert(_))) => {
                // Files dropped on a blank song: they are the song now, and one undo takes them all back.
                if std::mem::take(&mut d.temp) {
                    self.saved = None;
                    self.songs_dirty = true;
                }
                self.after_edit(&changes);
            }
            (Ok(_), Some(TaskKind::Save { target, part })) => {
                if !part && target.extension().is_none_or(|e| e != "micus") {
                    d.whole_export = Some(target.clone());
                } else if d.whole_export.as_ref() == Some(&target) {
                    d.whole_export = None;
                }
                d.export.confirmed.retain(|(t, _)| *t != target);
                d.export.confirmed.insert((target.clone(), part));
                d.exports.retain(|e| *e != target);
                d.exports.push(target.clone());
                self.songs_dirty = true;
                // MP3 has no rate above 48 kHz: said, not done in silence.
                let rate = if target.extension().is_some_and(|e| e == "mp3") && d.ed.project().sample_rate > 48_000 { "48 kHz MP3 saved" } else { "Saved" };
                // An effect that could not be made is said each time; the file's name alone, for the two to fit in the row.
                let msg = match (d.ed.left_out.clone(), target.file_name()) {
                    (Some(what), Some(name)) => format!("{rate} to {}. {what}", name.to_string_lossy()),
                    _ => format!("{rate} to {}", target.display()),
                };
                self.set_status(msg);
            }
            (Ok(_), Some(TaskKind::Drag { file })) => self.drag_rendered(file),
            (Err(e), Some(TaskKind::Drag { .. })) => self.error("Can't prepare the song", &e),
            (Err(e), Some(TaskKind::Insert(files))) => {
                let path = files.paths.iter().find(|p| decode::wants_ffmpeg(p)).unwrap_or(&files.paths[0]).clone();
                if !self.ask_tools(&e, &path, Then::Insert(files)) {
                    self.error("Can't add this file", &e);
                }
                self.after_edit(&[]);
            }
            (Err(e), _) if self.restoring && unloaded => {
                log::line(&format!("song: can't load its audio: {e}"));
                if let Some(dir) = self.drop_doc() {
                    self.song_failed(&dir, &e);
                }
                self.create_blank();
                return;
            }
            (Ok(changes), _) => self.after_edit(&changes),
            (Err(e), Some(TaskKind::Save { .. })) => self.error("Can't save", &e),
            (Err(e), _) => {
                self.error(if unloaded { "Can't load this audio" } else { "Can't apply this change" }, &e);
                self.after_edit(&[]);
            }
        }
        if let Some(why) = self.doc.as_mut().and_then(|d| d.ed.take_skipped()) {
            self.error("An effect is missing", &Error::Msg(why));
        }
        // An import, a link or a take arrived on a new track: it becomes the selected one.
        if let Some(d) = self.doc.as_mut().filter(|_| brings) {
            let p = d.ed.project();
            if let Some(i) = p.tracks.iter().position(|t| !tracks_before.contains(&t.id)) {
                d.wave.pick(p, i);
            }
        }
        if self.doc.as_ref().is_some_and(|d| !d.ed.is_locked()) {
            self.restoring = false;
            if self.play_wait {
                self.play_wait = false;
                self.play_pause();
            }
            if let Some(f) = self.pending_insert.take() {
                self.insert_file(f, None);
            }
        }
    }

    /// Keeps the detected regions in step with the sliders; picks up the click pass.
    fn poll_find(&mut self) {
        let Some(d) = &mut self.doc else { return };
        let Some(f) = &mut d.find else { return };
        let p = d.ed.project();
        if let Some(e) = f.update(&self.settings, p.sample_rate) {
            d.find = None;
            self.error("Can't find clicks", &e);
        } else if f.task.is_some() {
            self.ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Writes the session 1 s after the last change. The index is built here, its slow write
    /// (TOML, disk) runs on a thread; `now` waits for that thread and writes at once.
    fn autosave(&mut self, now: bool) {
        self.reap_save(now);
        // A blank song has nothing to save yet.
        let Some(d) = self.doc.as_ref().filter(|d| !d.temp) else { return };
        let state = (d.ed.version(), d.ui_state());
        if self.saved.as_ref() == Some(&state) {
            self.save_due = None;
            self.save_failed = false;
            return;
        }
        if self.saving.is_some() {
            self.ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        let due = *self.save_due.get_or_insert_with(|| Instant::now() + Duration::from_secs(1));
        if !now && Instant::now() < due {
            self.ctx.request_repaint_after(due - Instant::now());
            return;
        }
        // Only the view moved (a scroll, a click in the ruler): the history on disk is the same, a small file is enough.
        if self.saved.as_ref().is_some_and(|(version, ui)| *version == state.0 && ui.same_but_view(&state.1)) {
            let Some(dir) = d.ed.dir().map(Path::to_path_buf) else { return self.save_done(Ok(()), state) };
            // On the thread too: the write waits for the disk.
            let ui = state.1.clone();
            self.saving = Some((std::thread::spawn(move || session::save_view(&dir, &ui)), state));
            return self.reap_save(now);
        }
        // A song that should have a folder and has none is not saved: `Editor` alone would call that done.
        if d.ed.dir().is_none() && self.session.is_none() && self.songs_root.is_some() {
            return self.save_done(Err(Error::Msg("no folder could be made for this song".into())), state);
        }
        if now {
            let r = d.ed.save_session(&state.1);
            return self.save_done(r, state);
        }
        match d.ed.prepare_session(&state.1) {
            Ok(Some((dir, index))) => self.saving = Some((std::thread::spawn(move || index.write(&dir)), state)),
            Ok(None) => self.save_done(Ok(()), state),
            Err(e) => self.save_done(Err(e), state),
        }
    }

    /// Takes the result of the session thread once it has finished (`wait`: or waits for it).
    fn reap_save(&mut self, wait: bool) {
        if !self.saving.as_ref().is_some_and(|(t, _)| wait || t.is_finished()) {
            return;
        }
        let (thread, state) = self.saving.take().unwrap();
        let r = thread.join().unwrap_or_else(|_| Err(Error::Msg("the session thread crashed".into())));
        self.save_done(r, state);
    }

    fn save_done(&mut self, r: crate::core::Result<()>, state: SaveState) {
        match r {
            Ok(()) => {
                self.save_due = None;
                self.save_failed = false;
                self.saved = Some(state);
                self.songs_dirty = true;
            }
            Err(e) => {
                log::line(&format!("session: {e}"));
                self.save_due = Some(Instant::now() + Duration::from_secs(10)); // not every frame
                if !std::mem::replace(&mut self.save_failed, true) {
                    self.set_status(format!("Autosave failed: {}", friendly(&e)));
                }
            }
        }
    }

    /// A new project from `source`: a file (`path`) or a take.
    fn opened(&mut self, source: Source, path: Option<PathBuf>) {
        let song = self.song_name();
        let project = Project::from_source(Arc::new(source));
        self.reap_save(true); // its write must not land after the clear
        if let Some(dir) = &self.session {
            session::clear(dir); // the blank song's folder: nothing from an older project may linger
        }
        let name = if song.is_empty() { path.as_deref().map_or_else(|| project.sources()[0].info.name.clone(), file_name) } else { song };
        let mut d = Doc::new(project, name.clone(), self.settings.last_export_folder.as_deref(), self.session.clone());
        d.export.name = name; // saves under the song's name
        self.player.set_project(None, &[]);
        self.player.set_project(Some(self.hush.heard(&d.ed)), &[]);
        self.doc = Some(d);
        self.saved = None;
        self.save_failed = false;
        self.songs_dirty = true;
        if let Some(path) = path {
            self.settings.add_recent(&path);
            self.save_settings();
        }
    }

    /// Takes a crash (or closing while recording) left in the session folder go in again,
    /// unless the restored session already has them.
    fn recover_takes(&mut self) {
        let Some(dir) = &self.session else { return };
        for t in record::leftovers(dir) {
            let added = self.doc.as_ref().is_some_and(|d| d.ed.has_source(t.id));
            if added || t.frames() == 0 {
                t.discard();
            } else {
                log::line(&format!("recording: recovering {} ({} frames)", t.name, t.frames()));
                self.takes.push(t);
            }
        }
        if !self.takes.is_empty() {
            self.set_status("A recording that was cut short was recovered.");
        }
    }

    /// Adds the oldest waiting take once nothing else runs: into the open project (one undo
    /// step), or as a new project.
    fn add_takes(&mut self) {
        if self.recording() || self.opening.is_some() || self.takes.is_empty() {
            return;
        }
        match &self.doc {
            Some(d) if !d.temp => {
                if d.ed.is_locked() {
                    return;
                }
                let take = self.takes.remove(0);
                let t = take.clone();
                self.run_task("Adding the recording", TaskKind::Take(take), move |p, ctl| {
                    let clip = Clip::from_source(Arc::new(t.load(ctl)?));
                    edit::insert_as_track(&p, t.at, &clip, &edit::free_name(&p, "Take"), ctl).map(Some)
                });
            }
            _ => {
                let take = self.takes.remove(0);
                let (t, dir) = (take.clone(), self.session.clone());
                let task = Task::spawn("Adding the recording", move |ctl| {
                    let s = t.load(ctl)?;
                    if let Some(d) = &dir {
                        session::persist_source(&s, d, ctl)?;
                    }
                    Ok(s)
                });
                self.opening = Some((task, Opening::Take(take), Instant::now()));
            }
        }
    }

    /// The folder takes are streamed to: the session (so a crash keeps them), else %TEMP%\Micus.
    fn rec_dir(&self) -> PathBuf {
        self.session.clone().unwrap_or_else(crate::core::sys::temp_dir)
    }

    /// After every committed change: keep the playhead in place, follow the format, update playback.
    fn after_edit(&mut self, changes: &[Change]) {
        let Some(d) = &mut self.doc else { return };
        let len = d.len();
        // What landed takes the playhead to its end, and nothing else: not a zone that starts there, nor the song while it plays.
        let audio: Vec<Change> = changes.iter().filter(|c| !edit::is_step(c)).cloned().collect();
        let map = |s: &Range<u64>| map_position(s.start, &audio)..map_position(s.end, &audio).min(len);
        d.wave.sel = d.wave.sel.iter().map(|(t, s)| (*t, map(s))).filter(|(_, s)| !s.is_empty()).collect();
        // A render made a block longer or shorter (an echo's tail, a slower speed): a selection that reached its end goes on reaching it.
        for (track, offset, old_end, new_end) in d.ed.take_resized() {
            for (_, s) in d.wave.sel.iter_mut().filter(|(t, s)| *t == track && s.start >= offset && s.end == old_end) {
                s.end = new_end.min(len);
            }
        }
        // An edit that moves nothing (a deleted block, its undo) leaves these where they are, past the end of the song too.
        if !changes.is_empty() {
            d.wave.playhead = map_position(d.wave.playhead, changes).min(len);
            d.play_origin = map_position(d.play_origin, changes).min(len);
            d.play_sel = d.play_sel.as_ref().map(map).filter(|s| !s.is_empty());
            d.wave.zone = d.wave.zone.as_ref().map(map).filter(|s| !s.is_empty());
        }
        if !d.export.picked {
            d.export.format = export::default_format(d.ed.project());
        }
        self.player.set_project(Some(self.hush.heard(&d.ed)), &audio);
    }

    fn apply(&mut self, edit: Edit) {
        let Some(d) = &mut self.doc else { return };
        match d.ed.apply(edit) {
            Ok(changes) => {
                if d.ed.is_loading() {
                    self.player.pause();
                }
                self.after_edit(&changes);
            }
            Err(e) => self.error("Can't apply this change", &e),
        }
    }

    fn run_task(&mut self, label: &str, kind: TaskKind, job: impl FnOnce(Project, &TaskCtl) -> crate::core::Result<Option<Edit>> + Send + 'static) {
        let Some(d) = &mut self.doc else { return };
        match d.ed.run(label, job) {
            Ok(()) => d.task = Some((kind, Instant::now())),
            Err(e) => self.error("Can't start this task", &e),
        }
    }

    fn ffmpeg(&self) -> Option<PathBuf> {
        tools::find(Tool::Ffmpeg, self.settings.ffmpeg_path.as_deref())
    }

    fn open_now(&mut self, path: PathBuf) {
        self.open_file(path, false);
    }

    /// A Freesound sound: opened at the common level (see `freesound::level`).
    fn open_leveled(&mut self, path: PathBuf) {
        self.open_file(path, true);
    }

    fn open_file(&mut self, path: PathBuf, level: bool) {
        let name = file_name(&path);
        let (p, ffmpeg, session) = (path.clone(), self.ffmpeg(), self.session.clone());
        let job = move |ctl: &TaskCtl| {
            ctl.set_part(0, 2);
            let s = decode::open(&p, ffmpeg.as_deref(), ctl)?;
            let s = if level { crate::core::freesound::level(s) } else { s };
            // An ffmpeg decode has no file to read back from: its session copy is written here, off the UI thread.
            if let Some(d) = &session {
                ctl.set_part(1, 2); // the bar keeps going up: decoding is the first half, the copy the second
                session::persist_source(&s, d, ctl)?;
            }
            Ok(s)
        };
        self.opening = Some((Task::spawn(format!("Opening {name}"), job), Opening::File(path), Instant::now()));
    }

    /// A video symphonia cannot read while ffmpeg is missing: offers the download instead of an error.
    fn ask_tools(&mut self, e: &Error, path: &Path, then: Then) -> bool {
        let ask = matches!(e, Error::Unsupported(_)) && decode::wants_ffmpeg(path) && self.ffmpeg().is_none();
        if ask {
            self.dialog = Some(Dialog::Tools { missing: tools::missing(self.settings.ffmpeg_path.as_deref()), then });
        }
        ask
    }

    fn import_link(&mut self, url: String) {
        match link::tools_for_links(self.settings.ffmpeg_path.as_deref()) {
            Ok(t) => self.link = Some(LinkWin::start(url, t, self.session.clone())),
            Err(missing) => self.dialog = Some(Dialog::Tools { missing, then: Then::Link(url) }),
        }
    }

    fn download_tools(&mut self, missing: Vec<Tool>, then: Then) {
        // Update now (Settings) also updates a yt-dlp that is already there.
        let update = matches!(then, Then::Nothing) && !missing.contains(&Tool::YtDlp) && tools::find(Tool::YtDlp, None).is_some();
        let task = Task::spawn("Downloading tools", move |ctl| {
            tools::download(&missing, ctl)?;
            if update {
                tools::update_ytdlp(ctl)?;
            }
            Ok(())
        });
        self.tools_task = Some((task, then, Instant::now()));
    }

    fn act(&mut self, a: Action, frame: &eframe::Frame) {
        if let Some(why) = self.blocked(&a) {
            // R does nothing for a reason that is not on screen: it is said.
            if a == Action::Record {
                self.set_status(if self.song_opens() { "Opening the song." } else { why });
            }
            return;
        }
        use Action::*;
        match a {
            NewSong => self.new_song(),
            SwitchSong(dir) => self.switch_song(dir),
            RenameSong(dir, name) => self.rename_song(dir, name),
            DeleteSong(dir) => self.delete_song(dir),
            ExportPack(dir) => self.export_pack(dir, frame),
            ShowInFolder(p) => self.show_in_folder(&p),
            Locate(id) => self.locate(id, frame),
            Open => self.open_or_ask(None, frame),
            OpenPath(p) => self.open_or_ask(Some(p), frame),
            ImportLink(url) => self.import_link(url),
            Save => self.save(false),
            SaveSelection => self.save(true),
            PickFolder => {
                let Some(d) = &mut self.doc else { return };
                if let Some(dir) = rfd::FileDialog::new().set_directory(&d.export.folder).set_parent(frame).pick_folder() {
                    d.export.folder = dir.clone();
                    self.settings.last_export_folder = Some(dir);
                    self.save_settings();
                }
            }
            Record | PlayPause if self.recording() => self.stop_note_recording(),
            PlayPause => self.play_pause(),
            Record => self.start_note_recording(),
            Split => self.split_here(),
            Playhead(step) => self.move_playhead(step),
            Stop => {
                if let Some(d) = &mut self.doc {
                    self.player.pause();
                    d.back_to_origin();
                }
            }
            Loop => {
                if let Some(d) = &mut self.doc {
                    d.looping = !d.looping; // a playing engine follows in `logic`
                }
            }
            Escape => {
                let Some(d) = &mut self.doc else { return };
                if let Some(f) = d.find.take() {
                    // Leaving changes nothing; the sliders' settings are kept.
                    if let Some(t) = &f.task {
                        t.cancel();
                    }
                    self.save_settings();
                } else if self.player.is_playing() {
                    self.player.pause();
                    d.back_to_origin();
                } else {
                    d.wave.sel.clear();
                    d.wave.zone = None;
                }
            }
            Delete | ApplyFind if self.doc.as_ref().is_some_and(|d| d.find.is_some()) => self.apply_find(),
            FindSilences | FindClicks => {
                let Some(d) = &mut self.doc else { return };
                let kind = if a == FindSilences { find::Kind::Silences } else { find::Kind::Clicks };
                let p = d.ed.project();
                // Silences of the whole song (all of it selected): only what is silent on every track, so cuts keep them in sync.
                let targets = if kind == find::Kind::Silences && selected_blocks(p, &d.wave.sel).len() == p.tracks.iter().map(|t| t.blocks.len()).sum::<usize>() { vec![(find::EVERY_TRACK, 0..p.len())] } else { targets(d) };
                d.wave.sel.clear();
                d.find = Some(find::Find::new(kind, d.ed.project(), targets));
            }
            ApplyFind => {}
            Delete if self.doc.as_ref().is_some_and(|d| d.wave.sel.is_empty()) => {
                let Some(d) = &self.doc else { return };
                let t = d.wave.track_index(d.ed.project());
                self.track_event(TrackEvent::Delete(t));
            }
            Delete => {
                let Some(d) = &mut self.doc else { return };
                let e = edit::remove_spans(d.ed.project(), &targets(d));
                d.wave.sel.clear();
                self.apply(e);
            }
            Cut | Copy | Trim => {
                let Some(d) = self.doc.as_mut().filter(|d| !d.wave.sel.is_empty()) else { return };
                let (p, spans) = (d.ed.project(), targets(d));
                if a != Trim {
                    self.clip = Some(edit::copy_spans(p, &spans));
                    self.clip_seq = Some(keys::clipboard_seq());
                }
                let e = match a {
                    Copy => return,
                    Cut => edit::remove_spans(p, &spans),
                    _ => edit::trim_spans(p, &spans),
                };
                d.wave.sel.clear();
                self.apply(e);
            }
            Paste => self.paste(),
            SelectAll => {
                if let Some(d) = &mut self.doc {
                    d.wave.sel = d.ed.project().tracks.iter().flat_map(|t| t.blocks.iter().map(|b| (t.id, b.offset..b.end()))).collect();
                    d.wave.follow_sel();
                }
            }
            Undo | Redo => {
                let Some(d) = &mut self.doc else { return };
                let r = if a == Undo { d.ed.undo() } else { d.ed.redo() };
                match r {
                    Ok(Some(changes)) => {
                        d.wave.sel.clear();
                        if d.ed.is_loading() {
                            self.player.pause(); // its audio is read back from disk first
                        }
                        self.after_edit(&changes);
                        self.let_go(true);
                    }
                    Ok(None) => {}
                    Err(e) => self.error("Can't undo", &e),
                }
            }
            Effect(key) => {
                let Some(effect) = effects::find(key) else { return };
                if effect.params().is_empty() {
                    self.run_effect(effect, Vec::new());
                } else {
                    self.dialog = Some(Dialog::Effect { effect, values: self.settings.effect_values(effect) });
                }
            }
            Settings => self.settings_win = Some(SettingsWin::new(Tab::Shortcuts, &self.settings)),
            KeysSettings => self.settings_win = Some(SettingsWin::new(Tab::Keys, &self.settings)),
            SearchSounds => self.show_search(),
            ChooseSample => {
                if let Some(p) = rfd::FileDialog::new().add_filter("Sound and video", &decode::sound_and_video()).add_filter("All files", &["*"]).set_parent(frame).pick_file() {
                    self.file_to_sample(p);
                }
            }
            BrowseFfmpeg => {
                if let Some(p) = rfd::FileDialog::new().add_filter("ffmpeg", &["exe"]).set_parent(frame).pick_file() {
                    self.settings.ffmpeg_path = Some(p);
                    self.save_settings();
                    if let Some(w) = &mut self.settings_win {
                        w.refresh_tools(&self.settings);
                    }
                }
            }
            About => self.dialog = Some(Dialog::About { notices: false }),
            AddTrack(at) => self.track_event(TrackEvent::Add(at)),
            DuplicateTrack(i) => self.track_event(TrackEvent::Duplicate(i)),
            DeleteTrack(i) => self.track_event(TrackEvent::Delete(i)),
            RemoveBlock(track, idx) => {
                let Some(d) = &self.doc else { return };
                if let Some(b) = d.ed.project().tracks.get(track).and_then(|t| t.blocks.get(idx)) {
                    let e = edit::remove_spans(d.ed.project(), &[(track, b.offset..b.end())]);
                    self.apply(e);
                }
            }
            StartRename(dir) => self.rename = Some(songs_panel::Rename { text: file_name(&dir), dir, fresh: true }),
            OpenLog => {
                let _ = std::process::Command::new("explorer.exe").arg(sys::app_dir()).spawn();
            }
        }
    }

    fn open_or_ask(&mut self, path: Option<PathBuf>, frame: &eframe::Frame) {
        let path = path.or_else(|| {
            let mut types = decode::sound_and_video();
            types.push(pack::EXT);
            let mut dlg = rfd::FileDialog::new().add_filter("Sound, video and songs", &types).add_filter("All files", &["*"]).set_parent(frame);
            if let Some(dir) = self.settings.recent_files.first().and_then(|f| f.parent()) {
                dlg = dlg.set_directory(dir);
            }
            dlg.pick_file()
        });
        // A .micus file becomes a new song; with a sound open, any other file is added at the playhead.
        match path {
            Some(p) if is_pack(&p) => self.import_pack(p),
            Some(p) if self.has_sound() => self.insert_file(p, None),
            Some(p) => self.open_now(p),
            None => {}
        }
    }

    /// True when the open song has sound in it (a blank song is a stand-in).
    fn has_sound(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| !d.temp)
    }

    /// The song's audio is not all there yet: it is being read back, its takes made again.
    fn song_opens(&self) -> bool {
        self.restoring && self.doc.as_ref().is_some_and(|d| d.ed.is_locked())
    }

    /// Where we are in the song: where it plays, else the playhead. R, a paste, a file and a split go there.
    fn here(&self) -> u64 {
        if self.player.is_playing() { self.player.pos() } else { self.doc.as_ref().map_or(0, |d| d.wave.playhead) }
    }

    /// (stop position, loop range) for playback from `pos`: the loop zone, else the blocks that were selected at the start, else the song.
    fn play_bounds(&self, pos: u64) -> (u64, Option<Range<u64>>) {
        let Some(d) = &self.doc else { return (0, None) };
        let range = match d.wave.zone.clone().or_else(|| d.play_sel.clone()) {
            Some(s) if pos <= s.end => s,
            _ => 0..d.len(),
        };
        (range.end, d.looping.then_some(range))
    }

    fn play_pause(&mut self) {
        let Some(d) = &mut self.doc else { return };
        if self.player.is_playing() {
            self.player.pause();
            d.wave.playhead = self.player.pos();
            return;
        }
        if std::mem::take(&mut self.play_wait) {
            return;
        }
        let len = d.len();
        let from = match d.wave.play_range() {
            Some(s) if (s.start..s.end).contains(&d.wave.playhead) => d.wave.playhead,
            Some(s) => s.start,
            None if d.wave.playhead >= len => 0,
            None => d.wave.playhead,
        };
        self.play_from(from);
    }

    /// Plays from the start of the block the playhead is in: the same one however often it stops and starts again.
    fn play_block(&mut self) {
        let Some(d) = &mut self.doc else { return };
        let starts = d.ed.project().tracks.iter().flat_map(|t| t.blocks.iter().map(|b| (b.offset, b.end())));
        // From one sample on, a playhead at a start stays there.
        d.wave.playhead = keys::block_edge(starts, d.wave.playhead + 1, false);
        let from = d.wave.playhead;
        self.play_from(from);
    }

    fn play_from(&mut self, from: u64) {
        self.sfx.stop(); // never two sounds, not even for one frame
        if self.song_opens() {
            self.play_wait = true;
            return self.set_status("Opening the song.");
        }
        let Some(d) = &mut self.doc else { return };
        d.play_origin = from;
        d.play_sel = d.wave.range();
        d.wave.free = false;
        let (to, looping) = self.play_bounds(from);
        if let Err(e) = self.player.start(PlayState { pos: from, to, looping, playing: true }) {
            log::line(&format!("playback: {e}"));
            self.dialog = Some(Dialog::Error { title: "Can't play".into(), msg: e });
        }
    }

    /// Moves the playhead; while playing, playback restarts there like a click on the timeline.
    fn move_playhead(&mut self, step: Step) {
        let at = self.here();
        let Some(d) = &mut self.doc else { return };
        let blocks = || d.ed.project().tracks.iter().flat_map(|t| t.blocks.iter().map(|b| (b.offset, b.end())));
        // A few screen pixels per press: fine when zoomed in, faster when zoomed out.
        let px = ((d.wave.view.fpp * 4.0) as u64).max(1);
        let to = match step {
            Step::Back => at.saturating_sub(px),
            Step::Forward => (at + px).min(d.len().max(at)),
            Step::BlockStart => keys::block_edge(blocks(), at, false),
            Step::BlockEnd => keys::block_edge(blocks(), at, true),
        };
        d.wave.playhead = to;
        d.play_origin = to;
        d.wave.free = false;
        if self.player.is_playing() {
            let (end, looping) = self.play_bounds(to);
            if let Err(e) = self.player.start(PlayState { pos: to, to: end, looping, playing: true }) {
                log::line(&format!("playback: {e}"));
            }
        } else {
            d.wave.reveal();
        }
    }

    fn paste(&mut self) {
        let at = self.here();
        let (Some(d), Some(clips)) = (&mut self.doc, self.clip.clone()) else { return };
        let p = d.ed.project().clone();
        let t = d.wave.track_index(&p);
        d.wave.sel.clear();
        d.wave.playhead = at;
        let same_format = clips.iter().all(|(_, c)| (c.rate, c.channels) == (p.sample_rate, p.channels));
        let job = move |p: Project, ctl: &TaskCtl| {
            let mut clips = clips;
            if !same_format {
                // Converting needs the samples: read back what an effect moved to disk.
                for b in clips.iter_mut().flat_map(|(_, c)| &mut c.blocks).filter(|b| !b.source.is_loaded()) {
                    b.source = Arc::new(session::load(&b.source, ctl)?);
                }
            }
            edit::paste(&p, t, at, &clips, ctl).map(Some)
        };
        if same_format {
            // Nothing to convert: instant, no task strip.
            match job(p, &TaskCtl::default()) {
                Ok(Some(e)) => self.apply(e),
                Ok(None) => {}
                Err(e) => self.error("Can't paste", &e),
            }
        } else {
            self.run_task("Pasting", TaskKind::Edit, job);
        }
    }

    /// The blocks `picks` made sound, or their notes given back. One undo step.
    fn recast(&mut self, picks: &[(usize, usize)], sound: bool) {
        let Some(d) = &self.doc else { return };
        let to = if sound { edit::to_sound } else { edit::to_notes };
        if let Some(e) = to(d.ed.project(), picks) {
            self.apply(e);
        }
    }

    /// An effect command: it goes on the chain of the selected blocks, made in the background.
    fn run_effect(&mut self, effect: &'static dyn Effect, values: Vec<f32>) {
        let Some(d) = &self.doc else { return };
        let p = d.ed.project();
        let picks = selected_blocks(p, &d.wave.sel);
        let rate = p.sample_rate;
        if let Some(e) = edit::set_fx(p, &picks, |fx| chain::add(fx, effect.key(), &values, rate)) {
            self.apply(e);
        }
    }

    /// What the bubble or the right panel's effects asked for, about the blocks `picks`.
    /// A bar drag is one undo step (the sound is made at `End`).
    fn block_act(&mut self, picks: &[(usize, usize)], act: bubble::Act) {
        use bubble::Act;
        let Some(d) = &mut self.doc else { return };
        let p = d.ed.project();
        let (track, idx) = picks[0];
        let Some(b) = p.tracks.get(track).and_then(|t| t.blocks.get(idx)) else { return };
        let (rate, span) = (p.sample_rate, b.offset..b.end());
        let fxs: Vec<Option<&chain::BlockFx>> = picks.iter().filter_map(|&(t, i)| Some(p.tracks.get(t)?.blocks.get(i)?.fx.as_deref())).collect();
        let held = |key: &str| fxs.iter().filter_map(|f| f.and_then(|f| chain::state(f, key))).collect::<Vec<bool>>();
        let mut close = false;
        match act {
            // A block that has no such effect gets it (with its defaults) first.
            Act::Set { key, param, value } => {
                let set = |fx: &mut chain::BlockFx| {
                    if chain::state(fx, key).is_none() {
                        chain::add_default(fx, key, rate);
                    }
                    // A fade dragged by its handle is heard: an old bypassed one goes back on.
                    if key.starts_with("fade") && chain::state(fx, key) == Some(false) {
                        chain::toggle(fx, key);
                    }
                    chain::set_value(fx, key, param, value, rate);
                };
                match d.ed.tweak_fx(picks, set) {
                    // A fade or the volume is heard while the bar moves; a rendered effect once it is made.
                    Ok(true) if self.player.is_playing() => self.player.set_project(Some(self.hush.heard(&d.ed)), &[]),
                    Ok(_) => {}
                    Err(e) => self.error("Can't change this effect", &e),
                }
            }
            Act::End => {
                d.ed.end_tweak();
                self.player.set_project(Some(self.hush.heard(&d.ed)), &[]);
            }
            // Several blocks: all on, unless they all are (then all off).
            Act::Bypass(key) => {
                let on = !held(key).iter().all(|on| *on);
                self.set_block_fx(picks, move |fx| if chain::state(fx, key).is_some_and(|s| s != on) { chain::toggle(fx, key) });
            }
            Act::Order(keys) => self.set_block_fx(picks, move |fx| fx.chain.arrange(&keys)),
            Act::Remove(key) => self.set_block_fx(picks, move |fx| chain::remove(fx, key)),
            Act::Add(key) => {
                let tempo = p.tempo.filter(|_| key == "pump");
                self.set_block_fx(picks, move |fx| if chain::state(fx, key).is_none() {
                    chain::add_default(fx, key, rate);
                    if let Some(bpm) = tempo {
                        fx.chain.turn(key, 1, bpm);
                    }
                });
            }
            // Reverse toggles: off when every block has it, on for the rest otherwise.
            Act::Reverse => {
                let all = held("reverse").len() == fxs.len();
                self.set_block_fx(picks, move |fx| if all || chain::state(fx, "reverse").is_none() { chain::add(fx, "reverse", &[], rate) });
            }
            // Typing is a tweak, so the whole rename is one undo step (closed at `RenameEnd`).
            Act::Rename(name) => {
                if let Some(e) = edit::rename_block(p, track, idx, name.as_deref()) {
                    let _ = d.ed.tweak(|p| *p = e.project);
                }
            }
            Act::RenameEnd => d.ed.end_tweak(),
            Act::SplitAt(at) => {
                if let Some(e) = edit::split_at(p, &[track], at) {
                    self.apply(e);
                }
                close = true;
            }
            Act::Cmd(id) => {
                self.queue.extend(Action::from_id(&id));
                close = true;
            }
            Act::Duplicate => {
                if let Some((e, landed)) = edit::move_blocks(p, picks, span.end as i64 - span.start as i64, true) {
                    self.apply(e);
                    if let Some(d) = &mut self.doc {
                        d.wave.sel = landed;
                    }
                }
                close = true;
            }
            Act::ToSound => {
                self.recast(picks, true);
                close = true;
            }
            Act::ToNotes => {
                self.recast(picks, false);
                close = true;
            }
            Act::UseAsSound => {
                self.block_to_sample(track, idx);
                close = true;
            }
            Act::Delete => {
                let spans: Vec<_> = picks.iter().filter_map(|&(t, i)| p.tracks.get(t)?.blocks.get(i).map(|b| (t, b.offset..b.end()))).collect();
                let e = edit::remove_spans(p, &spans);
                self.apply(e);
                close = true;
            }
        }
        if let Some(d) = &mut self.doc {
            let p = d.ed.project();
            match &mut d.wave.bubble {
                Some(_) if close => d.wave.bubble = None,
                // What changed was the bubble's own doing.
                Some(bub) => bub.sync(p),
                None => {}
            }
        }
    }

    /// Esc in the bubble's name field: gives the old name back. False when no name was being typed.
    fn cancel_block_rename(&mut self) -> bool {
        let Some(d) = &mut self.doc else { return false };
        let p = d.ed.project();
        let Some(bub) = &mut d.wave.bubble else { return false };
        let (Some(orig), Some((t, i))) = (bub.cancel_rename(), bub.at(p)) else { return false };
        self.block_act(&[(t, i)], bubble::Act::Rename(orig));
        self.block_act(&[(t, i)], bubble::Act::RenameEnd);
        true
    }

    /// One undo step: `f` on the effects of the blocks `picks`.
    fn set_block_fx(&mut self, picks: &[(usize, usize)], f: impl Fn(&mut chain::BlockFx)) {
        let Some(d) = &self.doc else { return };
        if let Some(e) = edit::set_fx(d.ed.project(), picks, f) {
            self.apply(e);
        }
    }

    /// Delete the selected silences or repair the selected clicks (one edit); leaves the mode.
    fn apply_find(&mut self) {
        let rate = self.doc.as_ref().map_or(0, |d| d.ed.project().sample_rate) as f32;
        let keep = if self.settings.silence.keep_pause { (self.settings.silence.pause_secs * rate) as u64 } else { 0 };
        let Some(d) = &mut self.doc else { return };
        let Some(f) = d.find.take() else { return };
        self.save_settings();
        let Some(d) = &mut self.doc else { return };
        let regions = f.selected();
        if regions.is_empty() {
            return;
        }
        match f.kind {
            find::Kind::Silences => {
                // One target: the selection's track, or every track.
                let (t, cuts) = &regions[0];
                let p = d.ed.project();
                let e = if *t == find::EVERY_TRACK { detect::cut_silences_everywhere(p, cuts, keep) } else { detect::cut_silences(p, *t, cuts, keep) };
                self.apply(e);
            }
            find::Kind::Clicks => {
                if let Some(e) = detect::repair_found(d.ed.project(), &f.clicks()) {
                    self.apply(e);
                }
            }
        }
    }

    /// A header control: settings are tweaks (a slider drag is one undo step), the rest are edits.
    fn track_event(&mut self, e: TrackEvent) {
        // "+ Track" in a blank song: the song starts here.
        if matches!(e, TrackEvent::Add(_)) && self.doc.as_ref().is_some_and(|d| d.temp) {
            return self.add_first_track();
        }
        let recording = self.recording();
        let Some(d) = self.doc.as_mut().filter(|d| !d.temp) else { return };
        if d.ed.is_locked() || recording {
            // A rail's step that closes by itself a moment after the click asked for nothing (the task closed it already).
            if !matches!(e, TrackEvent::EndTweak) {
                self.set_status("Wait for the current task to finish.");
            }
            return;
        }
        let p = d.ed.project();
        let n = p.tracks.len();
        let (edit, select) = match e {
            TrackEvent::Add(at) => (edit::add_track(p, at), Some(at.min(n))),
            TrackEvent::Duplicate(i) => (edit::duplicate_track(p, i), Some(i + 1)),
            TrackEvent::Delete(i) => (edit::delete_track(p, i), Some(i.min(n.saturating_sub(2)))),
            TrackEvent::Move { from, to } => (edit::move_track(p, from, to), None),
            TrackEvent::EndTweak => {
                d.ed.end_tweak();
                self.player.set_project(Some(self.hush.heard(&d.ed)), &[]);
                return;
            }
            tweak => {
                let one_step = !matches!(tweak, TrackEvent::Volume(..) | TrackEvent::Pan(..));
                let set = move |p: &mut Project| match tweak {
                    TrackEvent::Speaker(i) => p.click_speaker(i),
                    TrackEvent::Alone(i) => p.hold_speaker(i),
                    TrackEvent::Volume(i, db) => p.tracks[i].volume_db = db,
                    TrackEvent::Pan(i, v) => p.tracks[i].pan = v,
                    TrackEvent::Rename(i, name) => p.tracks[i].name = name,
                    _ => {}
                };
                if d.ed.tweak(set).is_ok() {
                    if one_step {
                        d.ed.end_tweak();
                    }
                    // A paused drag is heard once, on EndTweak.
                    if one_step || self.player.is_playing() {
                        self.player.set_project(Some(self.hush.heard(&d.ed)), &[]);
                    }
                }
                return;
            }
        };
        self.apply(edit);
        if let (Some(i), Some(d)) = (select, &mut self.doc) {
            let p = d.ed.project();
            d.wave.pick(p, i.min(p.tracks.len() - 1));
        }
    }

    /// Adds a file where we are into track `into`, or as a new track (`None`, or that track is gone); one undo step.
    fn insert_file(&mut self, path: PathBuf, into: Option<u64>) {
        self.insert_at(Insert { paths: vec![path], into, at: self.here(), name: None, level: false });
    }

    /// `insert_file` at frame `at`, the block's track named `name` (the first file's name by default); several files go one
    /// after the other into that one track.
    fn insert_at(&mut self, files: Insert) {
        let Insert { paths, into, at, name, level } = files.clone();
        let Some(first) = paths.first() else { return };
        if name.is_none() {
            paths.iter().rev().for_each(|p| self.settings.add_recent(p));
            self.save_settings();
        }
        let ffmpeg = self.ffmpeg();
        let label = if paths.len() == 1 { format!("Adding {}", file_name(first)) } else { format!("Adding {} files", paths.len()) };
        self.run_task(&label, TaskKind::Insert(files), move |mut p, ctl| {
            // The bar fills in steps (each file, then the session copy `Editor::spawn` writes after this job), never back to 0.
            let n = paths.len();
            let name = name.or_else(|| paths[0].file_stem().map(|s| s.to_string_lossy().into_owned()));
            let mut clips = Vec::with_capacity(n);
            for (i, path) in paths.iter().enumerate() {
                ctl.set_part(i, n + 2);
                let src = decode::open(path, ffmpeg.as_deref(), ctl)?;
                let src = if level { crate::core::freesound::level(src) } else { src };
                clips.push(Clip::from_source(Arc::new(src)));
            }
            ctl.set_part(n, n + 2);
            let Some(clip) = edit::chain(clips, ctl)? else { return Ok(None) };
            // A song with no track yet takes the files' rate and channels, as opening them would.
            if p.tracks.is_empty() {
                (p.sample_rate, p.channels) = (clip.rate, clip.channels);
            }
            let name = name.unwrap_or_else(|| clip.blocks[0].source.info.name.clone());
            Ok(Some(match into.and_then(|id| p.track_index(id)) {
                Some(t) => edit::insert(&p, t, at, &clip, ctl)?,
                None => edit::insert_as_track(&p, at, &clip, &name, ctl)?,
            }))
        });
    }

    /// The one save: the whole song, or (`part`) the selection, to the file named in the bottom bar.
    fn save(&mut self, part: bool) {
        let Some(d) = &mut self.doc else { return };
        if let Err(msg) = check_name(&d.export.name) {
            self.dialog = Some(Dialog::Error { title: "Can't save".into(), msg });
            return;
        }
        let name = d.export.name.trim();
        let mut target = d.export.target();
        if d.ed.check_target(&target).is_err() {
            // The default name is the original's: never overwrite it, save next to it as "<name>_1".
            d.export.name = export::free_variant(&d.export.folder, name, d.export.format);
            target = d.export.target();
        }
        // An existing file: the first click arms REPLACE, the second one overwrites.
        let asked = (target.clone(), part);
        if target.exists() && !d.export.confirmed.contains(&asked) && d.export.armed.as_ref() != Some(&asked) {
            let other = self.songs.iter().find(|s| Some(&s.dir) != self.session.as_ref() && s.meta.as_ref().is_some_and(|m| export::is_one_of(&m.files, &target))).map(|s| s.name.clone());
            d.export.armed = Some(asked);
            if let Some(name) = other {
                self.set_status(format!("The song {name} plays from this file: replacing it breaks that song."));
            }
            return;
        }
        d.export.armed = None;
        let range = match d.wave.play_range().filter(|_| part) {
            Some(r) => r,
            None => 0..d.len(),
        };
        let enc = encode::find(d.export.format).expect("format from the registry");
        let opts = export::encode_opts(d.ed.project());
        let t = target.clone();
        self.run_task("Saving", TaskKind::Save { target, part }, move |p, ctl| {
            encode::export(&p, range, enc, &opts, &t, ctl)?;
            Ok(None)
        });
    }

    /// Where a file dragged from Explorer is over the window. During an OLE drag Windows sends the
    /// window no mouse moves, so the cursor is read from the system (dev modes use egui's pointer).
    fn file_drag_pos(&self) -> Option<egui::Pos2> {
        let (hovering, latest, inner, ppp) = self.ctx.input(|i| (!i.raw.hovered_files.is_empty(), i.pointer.latest_pos(), i.viewport().inner_rect, i.pixels_per_point));
        if !hovering {
            return None;
        }
        self.ctx.request_repaint(); // no input events arrive while dragging
        if !matches!(self.mode, Mode::Normal) {
            return latest;
        }
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};
            let mut pt = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut pt) != 0 {
                return inner.map(|r| egui::pos2(pt.x as f32 / ppp, pt.y as f32 / ppp) - r.min.to_vec2());
            }
        }
        latest
    }

    fn handle_drops(&mut self) {
        // A link dragged from a browser: the same as Ctrl+V on one (same guards as a file drop).
        if let Some(url) = dropzone::take_link() {
            let modal = self.dialog.is_some() || self.settings_win.is_some() || self.link.is_some();
            if !(self.recording() || modal) {
                if self.busy() {
                    self.set_status("Wait for the current task to finish.");
                } else {
                    self.queue.push(Action::ImportLink(url));
                }
            }
        }
        // A song dragged out and let go on Micus itself is not a file to add.
        let dropped: Vec<PathBuf> = self.ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.starts_with(dragout::dir())).collect());
        if dropped.is_empty() && !self.ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            self.instr.drop_on_panel = false;
        }
        let on_panel = !dropped.is_empty() && std::mem::take(&mut self.instr.drop_on_panel);
        if dropped.is_empty() || self.recording() || self.dialog.is_some() || self.settings_win.is_some() || self.link.is_some() {
            return; // no drops into a take being recorded, nor under a window
        }
        if self.busy() {
            return self.set_status("Wait for the current task to finish.");
        }
        // Several files (or a folder): their sounds go into one track, one after the other, in the order of their names.
        let mut files = if dropped.len() > 1 || dropped[0].is_dir() {
            let mut v: Vec<PathBuf> = crate::core::steps::list_inputs(&dropped).into_iter().filter(|p| !is_pack(p)).collect();
            v.sort_by_key(|p| file_name(p).to_lowercase());
            v
        } else {
            dropped
        };
        if files.is_empty() {
            return self.set_status("No sound in what was dropped.");
        }
        // On the sound panel: the selected track's sound plays the file (a .micus file is still a song).
        if on_panel && files.len() == 1 && self.selected_track().is_some() && !is_pack(&files[0]) {
            return self.file_to_sample(files.remove(0));
        }
        if self.doc.as_ref().is_some_and(|d| d.find.is_some()) {
            return;
        }
        // A .micus file is a new song. Over a track: into it; under the tracks or over the ruler: a new track.
        match self.doc.as_ref().filter(|d| !d.temp).map(|d| (d.wave.drop_into, d.wave.playhead)) {
            _ if is_pack(&files[0]) => self.import_pack(files.remove(0)),
            // The playhead is under the mouse while a file is held over the tracks.
            Some((into, at)) => self.insert_at(Insert { paths: files, into: self.audio_track(into), at, name: None, level: false }),
            None => {
                // A blank song: one file opens it; several go in as one edit (one undo takes the song back to blank).
                if files.len() == 1 {
                    return self.open_now(files.remove(0));
                }
                let empty = Project { sample_rate: 48_000, channels: 2, tracks: Vec::new(), ..Default::default() };
                if let Some(old) = self.doc.take() {
                    self.reap_save(true);
                    let mut d = Doc::new(empty, old.name, self.settings.last_export_folder.as_deref(), self.session.clone());
                    d.temp = true;
                    self.doc = Some(d);
                }
                self.insert_at(Insert { paths: files, into: None, at: 0, name: None, level: false });
            }
        }
    }

    fn handle_shortcuts(&mut self) {
        let modal = self.dialog.is_some() || self.settings_win.is_some() || self.link.is_some();
        // Mid-drag the gesture holds block indexes: an undo would make the release hit another block.
        let dragging = self.doc.as_ref().is_some_and(|d| d.wave.dragging()) || fx_rows::dragging(&self.ctx);
        // Esc shuts the list of sounds first, its search being typed or not. A name being typed in it, or a menu, needs the key.
        if !modal && self.instr.list.as_ref().is_some_and(|l| l.rename.is_none()) && !egui::Popup::is_any_open(&self.ctx) && self.ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.instr.list = None;
        }
        if std::mem::take(&mut self.search.held) && self.ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.search.text.clear();
            return;
        }
        if modal || dragging || self.ctx.egui_wants_keyboard_input() {
            return;
        }
        // Up and down go through the open list of sounds.
        if let Some(st) = &mut self.instr.list {
            st.step += self.ctx.input_mut(|i| i.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) as isize - i.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) as isize);
        }
        // Enter keeps the phrase that waits, Esc lets it go: only while one is shown.
        if self.ghost_place().is_some() {
            if self.ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
                self.keep_phrase();
            } else if self.ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                self.drop_phrase();
            }
        }
        // Enter applies in Find silences and Find clicks (a fixed key of the mode, like Esc for leaving it).
        if self.doc.as_ref().is_some_and(|d| d.find.is_some())
            && self.ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
        {
            self.queue.push(Action::ApplyFind);
        }
        let presses: Vec<(egui::Key, egui::Modifiers, bool)> = self.ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    // An instrument track's input (the piano) plays these keys: they are not editor shortcuts then.
                    egui::Event::Key { key, physical_key, pressed: true, repeat, modifiers } if !self.piano_owns(physical_key.unwrap_or(*key), *modifiers) => Some((*key, *modifiers, *repeat)),
                    _ => None,
                })
                .collect()
        });
        let finding = self.doc.as_ref().is_some_and(|d| d.find.is_some());
        for (key, mods, repeat) in presses {
            let Some(id) = keys::action_for(&self.settings.shortcuts, &keys::key_string(key, mods)) else { continue };
            let Some(a) = Action::from_id(id) else { continue };
            // Holding a key repeats only the playhead steps; Find's own arrows keep their keys.
            let is_step = matches!(a, Action::Playhead(_));
            if repeat && !is_step || finding && is_step {
                continue;
            }
            // An open list (a voice style, the scale) closes on Esc itself: it needs the key.
            if a == Action::Escape && egui::Popup::is_any_open(&self.ctx) {
                continue;
            }
            self.ctx.input_mut(|i| i.consume_key(mods, key));
            let a = match a {
                // A link copied after the last audio copy opens the link window.
                Action::Paste => match keys::clipboard_text().map(|t| t.trim().to_string()) {
                    Some(t) if link::is_url(&t) && self.clip_seq != Some(keys::clipboard_seq()) => Action::ImportLink(t),
                    _ => a,
                },
                _ => a,
            };
            // Esc while a block's name is being typed puts the old name back.
            if a == Action::Escape && self.cancel_block_rename() {
                continue;
            }
            // Esc shuts the block's bubble first.
            if a == Action::Escape && self.doc.as_mut().is_some_and(|d| d.wave.bubble.take().is_some()) {
                continue;
            }
            if a == Action::Escape && let Some(x) = self.doc.as_mut().map(|d| &mut d.export).filter(|x| x.menu_open || x.armed.is_some()) {
                x.menu_open = false;
                x.armed = None;
                continue;
            }
            self.queue.push(a);
        }
    }

    fn handle_close(&mut self) {
        if !self.ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        // Asks only while a Save writes a file: closing would leave it half-written.
        let saving = self.doc.as_ref().is_some_and(|d| matches!(d.task, Some((TaskKind::Save { .. }, _))));
        if saving && !self.closing && !self.is_dev_probe() {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.dialog = Some(Dialog::StopSaving);
            return;
        }
        // Otherwise never asks: the work is in the session and comes back next time. A take being
        // recorded (or waiting) stays in the session folder and is added on the next launch.
        self.autosave(true);
        if self.save_failed && !self.close_anyway && !self.is_dev_probe() {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.dialog = Some(Dialog::AutosaveFailed);
            return;
        }
        self.player.set_project(None, &[]);
        if self.drop_blank_dir() {
            self.settings.last_song = None; // it is gone: the next launch opens the newest song
        }
        if self.persist() {
            self.settings.window = self.geom.clone();
            self.save_settings();
        }
    }

    /// Stop saving: cancels the Save, gives it up to a second to remove its temp file, then closes.
    fn stop_and_close(&mut self) {
        self.closing = true;
        let deadline = Instant::now() + Duration::from_secs(1);
        if let Some(d) = &mut self.doc {
            d.ed.cancel_task();
            while Instant::now() < deadline && d.ed.poll().is_none() && d.ed.task_status().is_some() {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn track_window(&mut self) {
        let (outer, inner, maximized) = self.ctx.input(|i| (i.viewport().outer_rect, i.viewport().inner_rect, i.viewport().maximized));
        let (Some(outer), Some(inner)) = (outer, inner) else { return };
        let maximized = maximized.unwrap_or(false);
        let prev = self.geom.clone().unwrap_or_default();
        // Keep the normal size and place while maximized, to restore them next time.
        self.geom = Some(if maximized {
            WindowGeom { maximized: true, ..prev }
        } else {
            WindowGeom { x: outer.min.x as i32, y: outer.min.y as i32, width: inner.width() as u32, height: inner.height() as u32, maximized: false }
        });
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        keys::clipboard_events_for_text_fields(ctx, raw);
        // Tab would give a button the focus, and the playing keys with it. In a text field or a window it moves as usual.
        let window = self.dialog.is_some() || self.settings_win.is_some() || self.link.is_some();
        if !window && !ctx.text_edit_focused() && keys::action_for(&self.settings.shortcuts, "Tab").is_none() {
            raw.events.retain(|e| !matches!(e, egui::Event::Key { key: egui::Key::Tab, .. }));
        }
        dropzone::feed(raw);
        #[cfg(feature = "dev")]
        {
            self.drive(raw);
            dev_script::feed(ctx, raw);
        }
    }

    /// Runs on every pass, also while the window is minimized or covered (`ui` is skipped then):
    /// tasks finish, playback ends and closing saves the session without a painted frame.
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll();
        self.hush_frame();
        self.sfx_poll();
        self.poll_find();
        if self.player.tick()
            && let Some(d) = &mut self.doc
        {
            d.back_to_origin();
        }
        // Loop on/off or a new zone while playing: the engine follows at once.
        // Not during an overdub: a loop would wrap the playback and restamp when the playhead was heard.
        if self.player.is_playing() && !self.recording() {
            let now = self.play_bounds(self.player.pos());
            if now != self.player.bounds() {
                let (to, looping) = now;
                self.player.set_loop(looping, to);
            }
        }
        self.handle_close();
        if self.busy() {
            self.ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.autosave(false); // here, not in `ui`: a task that finishes while the window is minimized is saved too
        if self.songs_dirty || self.songs_at.elapsed() > Duration::from_secs(5) {
            self.refresh_songs();
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        self.handle_drops();
        self.instrument_frame();
        self.bank_frame();
        self.handle_shortcuts();
        self.track_window();
        self.window_title();
        self.songs_panel(ui);
        if self.doc.is_some() {
            self.editor(ui);
        } else {
            // Only a perf or dev run before its file has opened.
            self.task_strip(ui);
            egui::CentralPanel::default().frame(bar(PAGE, 0)).show(ui, |_| {});
        }
        self.canvas_menus();
        self.dialogs();
        self.settings_window();
        self.link_window();

        for a in std::mem::take(&mut self.queue) {
            self.act(a, frame);
        }
        self.start_drag(frame);
        #[cfg(feature = "dev")]
        self.perf_step(frame);
    }
}

// ---- drawing ----

fn bar(fill: Color32, margin_x: i8) -> Frame {
    Frame::NONE.fill(fill).inner_margin(Margin::symmetric(margin_x, 0))
}

/// Text whose digits all take the width of "0", so a running time does not jiggle.
fn fixed_digits(ui: &mut Ui, text: &str, font: FontId, color: Color32) {
    let cell = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
    let widths: Vec<f32> = text.chars().map(|c| if c.is_ascii_digit() { cell } else { ui.fonts_mut(|f| f.glyph_width(&font, c)) }).collect();
    let (rect, _) = ui.allocate_exact_size(vec2(widths.iter().sum(), font.size * 1.25), Sense::hover());
    let mut x = rect.left();
    for (c, w) in text.chars().zip(widths) {
        ui.painter().text(pos2(x + w / 2.0, rect.center().y), Align2::CENTER_CENTER, c, font.clone(), color);
        x += w;
    }
}

/// Narrowest the task (label, bar, %, Cancel) may be in the status row.
const TASK_ROW_MIN: f32 = 300.0;

/// A running task on the right of the status row: label, bar, %, time left, Cancel. True when Cancel is clicked.
fn task_row(ui: &mut Ui, label: &str, progress: f32, started: Instant, cancellable: bool) -> bool {
    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        ui.spacing_mut().interact_size.y = 20.0; // the row is 26 px high
        let cancel = cancellable && ui.button("Cancel").clicked();
        let elapsed = started.elapsed().as_secs_f32();
        if progress > 0.02 && elapsed > 1.0 && ui.available_width() > 640.0 {
            let left = elapsed / progress * (1.0 - progress);
            let text = if left < 90.0 { format!("about {} s left", (left / 5.0).ceil() as u32 * 5) } else { format!("about {} min left", (left / 60.0).round() as u32) };
            ui.label(RichText::new(text).size(12.0).color(MUTED));
        }
        ui.add_sized([36.0, 16.0], egui::Label::new(RichText::new(format!("{:.0} %", progress * 100.0)).size(12.0).color(MUTED)).halign(Align::RIGHT));
        let (rect, _) = ui.allocate_exact_size(vec2((ui.available_width() - 110.0).clamp(50.0, 360.0), 6.0), Sense::hover());
        ui.painter().rect_filled(rect, 3, BUTTON);
        ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(rect.width() * progress.clamp(0.0, 1.0), rect.height())), 3, TEXT);
        ui.add(egui::Label::new(RichText::new(label).color(TEXT)).truncate());
        cancel
    })
    .inner
}

#[derive(Clone, Copy)]
enum Icon {
    Record,
    Play,
    Pause,
    Stop,
    Loop,
    Undo,
    Redo,
}

/// A press let go on its button is a click, held long or with the mouse sliding on it: egui drops one that lasts 0.8 s or moves 6 px.
fn sure_click(ui: &Ui, mut resp: egui::Response) -> egui::Response {
    // Kept from the press on: egui forgets which button it was once the press is no click for it.
    let (down, up) = (resp.is_pointer_button_down_on(), ui.input(|i| !i.pointer.primary_down()));
    let pressed = ui.data_mut(|d| {
        let pressed = d.get_temp_mut_or_default::<bool>(resp.id);
        *pressed |= down;
        if up { std::mem::take(pressed) } else { false }
    });
    if pressed && resp.contains_pointer() {
        resp.flags.insert(egui::response::Flags::FAKE_PRIMARY_CLICKED);
    }
    resp
}

fn icon_button(ui: &mut Ui, icon: Icon, on: bool, enabled: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::Vec2::splat(ICON_BUTTON), if enabled { Sense::click() } else { Sense::hover() });
    let resp = sure_click(ui, resp);
    // On (Loop): a light button with dark ink.
    let fill = if enabled && on { TEXT } else if enabled && resp.hovered() { BUTTON_HOVER } else { BUTTON };
    let ink = if !enabled { FAINT.gamma_multiply(0.6) } else if on { PAGE } else { TEXT };
    let p = ui.painter();
    p.rect_filled(rect, RADIUS, fill);
    let c = rect.center();
    match icon {
        Icon::Record => {
            p.circle_filled(c, 7.0, if enabled { REC } else { ink });
        }
        Icon::Play => {
            p.add(egui::Shape::convex_polygon(vec![c + vec2(-5.0, -6.0), c + vec2(6.0, 0.0), c + vec2(-5.0, 6.0)], ink, Stroke::NONE));
        }
        Icon::Pause => {
            for dx in [-3.5, 3.5] {
                p.rect_filled(Rect::from_center_size(c + vec2(dx, 0.0), vec2(3.0, 12.0)), 0, ink);
            }
        }
        Icon::Stop => {
            p.rect_filled(Rect::from_center_size(c, egui::Vec2::splat(12.0)), 0, ink);
        }
        Icon::Loop => {
            let s = Stroke::new(1.6, if !enabled || on { ink } else { MUTED });
            p.rect_stroke(Rect::from_center_size(c, vec2(12.0, 8.0)), 3, s, egui::StrokeKind::Middle);
            p.line_segment([c + vec2(2.0, -6.0), c + vec2(4.0, -4.0)], s);
            p.line_segment([c + vec2(-2.0, 6.0), c + vec2(-4.0, 4.0)], s);
        }
        // An arrow turning back (Redo: its mirror image).
        Icon::Undo | Icon::Redo => {
            let m = if matches!(icon, Icon::Undo) { 1.0 } else { -1.0 };
            let at = |x: f32, y: f32| c + vec2(x * m, y);
            let s = Stroke::new(1.6, ink);
            p.add(egui::Shape::line(vec![at(-6.0, -2.0), at(2.0, -2.0), at(5.0, -0.5), at(6.0, 2.0), at(5.0, 4.5), at(2.0, 6.0), at(-1.0, 6.0)], s));
            p.add(egui::Shape::line(vec![at(-2.5, -5.5), at(-6.0, -2.0), at(-2.5, 1.5)], s));
        }
    }
    resp
}

/// The red Stop button that replaces the four transport buttons while recording, as wide as them: the time keeps its place.
fn stop_button(ui: &mut Ui) -> egui::Response {
    let w = 6.0 * ICON_BUTTON + 5.0 * ui.spacing().item_spacing.x + 10.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, ICON_BUTTON), Sense::click());
    let resp = sure_click(ui, resp);
    let p = ui.painter();
    p.rect_filled(rect, RADIUS, if resp.hovered() { DANGER.gamma_multiply(1.15) } else { DANGER });
    // The square and the word, together in the middle.
    let word = p.layout_no_wrap("Stop".into(), semibold(13.0), TEXT);
    let x = rect.center().x - (12.0 + 8.0 + word.size().x) / 2.0;
    p.rect_filled(Rect::from_center_size(pos2(x + 6.0, rect.center().y), egui::Vec2::splat(12.0)), 1, TEXT);
    p.galley(pos2(x + 20.0, rect.center().y - word.size().y / 2.0), word, TEXT);
    resp
}

fn modal_frame() -> Frame {
    Frame::NONE.fill(POPUP).stroke(Stroke::new(1.0, BORDER_STRONG)).corner_radius(POPUP_RADIUS).shadow(egui::Shadow { offset: [0, 6], blur: 16, spread: 0, color: SHADOW })
}

/// The height a part of a window may take: `want`, or what the screen leaves once `rest` (all that is above and under it) is out.
fn fit_h(ctx: &egui::Context, want: f32, rest: f32) -> f32 {
    want.min(ctx.content_rect().height() - rest).max(60.0)
}

/// A dialog: title row with a close button, a line, then `body` with a margin.
/// Returns (body result, close requested by × or Esc). An open list takes Esc for itself, and Enter as a field or a focused button does.
fn modal<R>(ctx: &egui::Context, id: &str, title: &str, width: f32, body: impl FnOnce(&mut Ui) -> R) -> (R, bool) {
    let id = egui::Id::unique(id);
    // Read before the body: what takes the key is closed once it is drawn. Under another window it is that one's.
    let free = !egui::Popup::is_any_open(ctx) && ctx.memory(|m| m.top_modal_layer()).is_none_or(|l| l.id == id);
    let enter = free && ctx.memory(|m| m.focused()).is_none() && ctx.input(|i| i.key_pressed(egui::Key::Enter));
    ctx.data_mut(|d| d.insert_temp(egui::Id::NULL.with("modal-enter"), enter));
    let resp = egui::Modal::new(id).frame(modal_frame()).show(ctx, |ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut close = false;
        Frame::NONE.inner_margin(Margin { left: 16, right: 8, top: 6, bottom: 6 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).font(semibold(13.0)).color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = ui.add(Button::new(RichText::new("×").size(16.0).color(MUTED)).frame_when_inactive(false).min_size(vec2(24.0, 24.0))).clicked();
                });
            });
        });
        ui.painter().hline(ui.min_rect().x_range(), ui.min_rect().bottom(), Stroke::new(1.0, BORDER));
        let r = Frame::NONE.inner_margin(Margin::same(16)).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            body(ui)
        });
        (r.inner, close)
    });
    let esc = free && ctx.input(|i| i.key_pressed(egui::Key::Escape));
    (resp.inner.0, resp.inner.1 || esc)
}

/// The main button of a window: clicked, or Enter.
fn main_button(ui: &mut Ui, text: &str) -> bool {
    let resp = ui.add(primary(text).min_size(vec2(44.0, BUTTON_H)));
    resp.clicked() || resp.enabled() && ui.data(|d| d.get_temp(egui::Id::NULL.with("modal-enter"))) == Some(true)
}

/// Buttons on the right, primary last.
fn dialog_buttons(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.add_space(10.0);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        add(ui)
    });
}

impl App {
    /// The task running now: (label, progress, start). It shows in the status row, whose height is the same with or without one.
    fn task_info(&self) -> Option<(String, f32, Instant)> {
        let finding = self.doc.as_ref().and_then(|d| d.find.as_ref()).and_then(|f| f.task.as_ref().map(|t| (t, f.started)));
        Some(if let Some((t, _, started)) = &self.opening {
            (t.label().to_string(), t.progress(), *started)
        } else if let Some((t, _, started)) = &self.tools_task {
            (t.label().to_string(), t.progress(), *started)
        } else if let Some((t, started)) = &self.importing {
            (t.label().to_string(), t.progress(), *started)
        } else if let Some((t, _, started)) = &self.sfx.adding {
            (t.label().to_string(), t.progress(), *started)
        } else if let Some((t, started)) = finding {
            (t.label().to_string(), t.progress(), started)
        } else if let Some(d) = &self.doc
            && let Some((label, progress)) = d.ed.task_status()
        {
            (label.to_string(), progress, d.task.as_ref().map_or_else(Instant::now, |t| t.1))
        } else if let Some((t, started)) = &self.bank.task {
            (t.label().to_string(), t.progress(), *started)
        } else {
            return None;
        })
    }

    /// Cancel of the task `task_info` shows.
    fn cancel_running_task(&mut self) {
        if let Some((t, _, _)) = &self.opening {
            t.cancel();
        } else if let Some((t, _, _)) = &self.tools_task {
            t.cancel();
        } else if let Some((t, _)) = &self.importing {
            t.cancel();
        } else if let Some((t, _, _)) = &self.sfx.adding {
            t.cancel();
        } else if self.doc.as_ref().is_some_and(|d| d.find.as_ref().is_some_and(|f| f.task.is_some())) {
            self.queue.push(Action::Escape);
        } else if let Some(d) = &self.doc
            && d.ed.task_status().is_some()
        {
            d.ed.cancel_task();
        } else if let Some((t, _)) = &self.bank.task {
            t.cancel();
        }
    }

    /// False while a load or a render runs, or a take goes in: it would be lost.
    fn task_cancellable(&self) -> bool {
        match &self.opening {
            Some((_, what, _)) => !matches!(what, Opening::Take(_)),
            None => !self.doc.as_ref().is_some_and(|d| d.ed.is_loading() || d.ed.is_rendering() || matches!(d.task, Some((TaskKind::Notes(_) | TaskKind::Take(_), _)))),
        }
    }

    /// With no song open (only a perf or dev run before its file has opened): the task alone, in the status row.
    fn task_strip(&mut self, ui: &mut Ui) {
        let Some((label, progress, started)) = self.task_info() else { return };
        let cancellable = self.task_cancellable();
        let cancel = Panel::bottom("status").exact_size(STATUS_BAR_H + 1.0).frame(bar(STATUS_BAR, PAD as i8)).show(ui, |ui| ui.horizontal_centered(|ui| task_row(ui, &label, progress, started, cancellable)).inner).inner;
        if cancel {
            self.cancel_running_task();
        }
    }

    fn editor(&mut self, ui: &mut Ui) {
        if self.recording() {
            self.note_recording_bar(ui);
            self.note_status_bar(ui);
        } else {
            if self.doc.as_ref().is_some_and(|d| d.find.is_some()) {
                self.find_bar(ui);
            }
            self.status_bar(ui);
        }
        self.transport(ui);
        // Instrument track selected: its sound on the right, the piano under the tracks.
        self.sound_panel(ui);
        self.piano_strip(ui);
        let playing = self.player.is_playing().then(|| self.player.pos());
        let can_edit = !self.busy() && !self.recording();
        let blank = can_edit && self.doc.as_ref().is_some_and(|d| d.ed.project().tracks.is_empty());
        let note_preview = self.doc.as_ref().and_then(|d| self.note_stand_in(d.ed.project().sample_rate, d.ed.project().channels));
        let sung = self.sung_live();
        let drop_at = if can_edit && self.dialog.is_none() { self.file_drag_pos().or(self.sfx.drag_pos()) } else { None };
        // A file over the sound panel is not an insert point in the tracks: it would become the sound.
        let on_panel = drop_at.is_some_and(|p| self.instr.panel.contains(p));
        if drop_at.is_some() {
            self.instr.drop_on_panel = on_panel;
        }
        let drop_at = drop_at.filter(|_| !on_panel);
        let Some(d) = &mut self.doc else { return };
        d.wave.sound_rect = self.instr.panel;
        d.wave.shortcuts.clone_from(&self.settings.shortcuts);
        if let Some(pos) = playing {
            d.wave.follow(pos);
        }
        let ghost = self.ghost();
        let Some(d) = &mut self.doc else { return };
        d.wave.ghost = ghost;
        let mut events = Vec::new();
        let mut start = None;
        {
            // Recording: the take shows where it will go.
            let guard;
            let mut preview = None;
            let mut live = None;
            if let Some((mut track, at, stand_in)) = note_preview {
                // Notes: the block stands in the instrument track, or in the one made for it, and shows its notes as they come.
                let len = stand_in.len;
                preview = edit::insert(d.ed.project(), track, at, &stand_in, &TaskCtl::default()).ok().map(|e| e.project);
                track += preview.as_ref().map_or(0, |p| p.tracks.len() - d.ed.project().tracks.len());
                // In Voice: the waveform of what is sung.
                match &sung {
                    Some((l, rate)) => {
                        guard = l.bins.lock().unwrap_or_else(|e| e.into_inner());
                        live = Some(wave::LiveTake { track, at, len, bins: &guard, ratio: d.ed.project().sample_rate as f64 / *rate as f64 });
                    }
                    None => live = Some(wave::LiveTake { track, at, len, bins: &[], ratio: 1.0 }),
                }
                d.wave.follow(at + len);
            }
            let project = preview.as_ref().unwrap_or(d.ed.project());
            let regions = d.find.as_ref().map(|f| wave::Regions { ranges: &f.regions, on: &f.on });
            let can_edit = can_edit && regions.is_none();
            egui::CentralPanel::default().frame(bar(CANVAS, 0)).show(ui, |ui| {
                let rect = ui.max_rect();
                events = d.wave.show(ui, rect, project, playing, can_edit, drop_at, live, regions);
                if blank {
                    start = empty_buttons(ui, rect);
                }
                // A take stays on its track: what is played goes where it is heard.
                if let Some(r) = &self.note_rec {
                    d.wave.track = r.take.track;
                }
            });
        }
        match start {
            Some(Start::Record) => self.queue.push(Action::Record),
            Some(Start::Open) => self.queue.push(Action::Open),
            Some(Start::Play) => {
                self.add_first_track();
                self.settings.strip_open = true;
                self.save_settings();
            }
            None => {}
        }
        for e in events {
            match e {
                wave::Event::Seek(at) => {
                    if let Some(d) = &mut self.doc {
                        d.play_origin = at;
                        d.play_sel = None; // a click on a block while it plays: the music goes on after it
                        d.wave.free = false;
                    }
                    if self.player.is_playing() {
                        let (to, looping) = self.play_bounds(at);
                        if let Err(e) = self.player.start(PlayState { pos: at, to, looping, playing: true }) {
                            log::line(&format!("playback: {e}"));
                        }
                    }
                }
                wave::Event::Keep => self.keep_phrase(),
                wave::Event::Toggle(i) => {
                    if let Some(f) = self.doc.as_mut().and_then(|d| d.find.as_mut()) {
                        f.toggle(i);
                    }
                }
                wave::Event::MoveBlock { track, idx, dest, to, copy } => {
                    let Some(d) = &self.doc else { return };
                    let p = d.ed.project();
                    if let Some((e, landed)) = edit::move_block_to(p, track, idx, dest, to, copy) {
                        // The block stays selected where it lands.
                        self.apply(e);
                        if let Some(d) = &mut self.doc {
                            d.wave.track = landed[0].0;
                            d.wave.sel = landed;
                        }
                    }
                }
                wave::Event::ToNewTrack { picks, delta, copy } => {
                    let Some(d) = &self.doc else { return };
                    let p = d.ed.project();
                    if let Some((e, by)) = edit::to_new_track(p, &picks, delta, copy) {
                        // One new track per track the blocks came from, in the same order.
                        let mut from: Vec<usize> = picks.iter().map(|x| x.0).collect();
                        from.sort_unstable();
                        from.dedup();
                        let new: Vec<u64> = e.project.tracks[p.tracks.len()..].iter().map(|t| t.id).collect();
                        let id = new[0];
                        let sel = picks.iter().map(|&(t, i)| (new[from.partition_point(|&f| f < t)], (p.tracks[t].blocks[i].offset as i64 + by) as u64..(p.tracks[t].blocks[i].end() as i64 + by) as u64)).collect();
                        self.apply(e);
                        if let Some(d) = &mut self.doc {
                            d.wave.track = id;
                            d.wave.sel = sel;
                        }
                    }
                }
                wave::Event::MoveGroup { lanes, delta, copy } => {
                    let Some(d) = &self.doc else { return };
                    let p = d.ed.project();
                    let picks = wave::selected_blocks(p, &d.wave.sel);
                    if let Some((e, landed)) = edit::move_group(p, &picks, lanes, delta, copy) {
                        self.apply(e);
                        if let Some(d) = &mut self.doc {
                            d.wave.sel = landed;
                            d.wave.follow_sel();
                        }
                    }
                }
                wave::Event::BlockToSound { track, idx } => self.block_to_sample(track, idx),
                wave::Event::TrimBlock { track, idx, left, to } => {
                    let Some(d) = &self.doc else { return };
                    let p = d.ed.project();
                    if let Some(e) = edit::trim_block(p, track, idx, left, to) {
                        let sel = wave::sel_after_trim(p, &e.project, &d.wave.sel, track, idx);
                        self.apply(e);
                        if let Some(d) = &mut self.doc {
                            d.wave.sel = sel;
                        }
                    }
                }
                wave::Event::Track(e) => self.track_event(e),
                wave::Event::Block { track, idx, act } => self.block_act(&[(track, idx)], act),
                wave::Event::Bubble { picks, act } => self.block_act(&picks, act),
            }
        }
    }

    /// Replaces the toolbar in Find silences / Find clicks.
    fn find_bar(&mut self, ui: &mut Ui) {
        let Some(f) = self.doc.as_ref().and_then(|d| d.find.as_ref()) else { return };
        let mut action = find::BarAction::Nothing;
        Panel::top("toolbar").exact_size(TOOLBAR_H + 1.0).frame(bar(PANEL, PAD as i8)).show(ui, |ui| {
            action = f.bar(ui, &mut self.settings);
        });
        match action {
            find::BarAction::Nothing => {}
            find::BarAction::Apply => self.queue.push(Action::ApplyFind),
            find::BarAction::Done => self.queue.push(Action::Escape),
        }
    }

    fn transport(&mut self, ui: &mut Ui) {
        let rec_secs = self.note_secs();
        let record_blocked = self.blocked(&Action::Record);
        let record_key = self.shortcut(&Action::Record);
        let record_what = if self.on_voice() { "Record voice" } else { "Record notes" };
        let playing = self.player.is_playing();
        let pos = if playing { self.player.pos() } else { self.doc.as_ref().map_or(0, |d| d.wave.playhead) };
        let busy = self.busy();
        let play_key = self.shortcut(&Action::PlayPause);
        let (save_key, part_key) = (self.shortcut(&Action::Save), self.shortcut(&Action::SaveSelection));
        let (undo_why, redo_why) = (self.blocked(&Action::Undo), self.blocked(&Action::Redo));
        let mut drag = false;
        let Some(d) = &mut self.doc else { return };
        let looping = d.looping;
        let blank = d.temp && rec_secs.is_none();
        let rate = d.ed.project().sample_rate;
        let len = d.len();
        let mut queue = Vec::new();
        Panel::bottom("transport").exact_size(TRANSPORT_H + 1.0).frame(bar(PANEL, PAD as i8)).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if let Some(secs) = rec_secs {
                    if stop_button(ui).on_hover_text(if record_key.is_empty() { "Stop recording".to_string() } else { format!("Stop recording   {record_key}") }).clicked() {
                        queue.push(Action::Record);
                    }
                    ui.add_space(10.0);
                    fixed_digits(ui, &wave::fmt_time(secs, 3), FontId::proportional(22.0), REC);
                } else {
                let rec = icon_button(ui, Icon::Record, false, record_blocked.is_none());
                let rec = match record_blocked {
                    Some(why) => rec.on_hover_text(why),
                    None if record_key.is_empty() => rec.on_hover_text(record_what),
                    None => rec.on_hover_text(format!("{record_what}   {record_key}")),
                };
                if rec.clicked() {
                    queue.push(Action::Record);
                }
                let play = icon_button(ui, if playing { Icon::Pause } else { Icon::Play }, false, true);
                if play.on_hover_text(format!("{}   {play_key}", if playing { "Pause" } else { "Play" })).clicked() {
                    queue.push(Action::PlayPause);
                }
                if icon_button(ui, Icon::Stop, false, true).on_hover_text("Stop").clicked() {
                    queue.push(Action::Stop);
                }
                if icon_button(ui, Icon::Loop, looping, true).on_hover_text(if looping { "Loop on" } else { "Loop" }).clicked() {
                    queue.push(Action::Loop);
                }
                // In a narrow window undo and redo give way to the time and the save (Ctrl+Z and the timeline's menu stay).
                let part = d.wave.play_range().is_some();
                let history = ui.available_width() > if part || d.export.armed.is_some() { 580.0 } else { 450.0 };
                if history {
                    ui.add_space(10.0);
                }
                for (icon, why, a) in [(Icon::Undo, undo_why, Action::Undo), (Icon::Redo, redo_why, Action::Redo)].into_iter().filter(|_| history) {
                    let r = icon_button(ui, icon, false, why.is_none());
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, why.is_none(), if a == Action::Undo { "Undo" } else { "Redo" }));
                    if r.clicked() && why.is_none() {
                        queue.push(a);
                    }
                }
                ui.add_space(10.0);
                fixed_digits(ui, &fmt_frames(pos, rate), FontId::proportional(22.0), TEXT);
                // The song's length goes first when the name's field (120 px) and the buttons need the room (the status bar takes it).
                let right = if d.export.armed.is_some() { 490.0 } else if part { 480.0 } else { 360.0 };
                let dropped = ui.available_width() <= right + 90.0;
                if dropped != self.length_dropped {
                    self.length_dropped = dropped;
                    ui.ctx().request_repaint();
                }
                if !dropped {
                    ui.label(RichText::new(format!("/ {}", fmt_frames(len, rate))).size(13.0).color(FAINT));
                }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_enabled_ui(!busy && rec_secs.is_none() && !blank, |ui| {
                        // A changed name, folder or format disarms REPLACE.
                        if d.export.armed.as_ref().is_some_and(|(a, _)| *a != d.export.target()) {
                            d.export.armed = None;
                        }
                        if let Some((target, part)) = d.export.armed.clone() {
                            let again = if part { Action::SaveSelection } else { Action::Save };
                            let replace = ui.add(Button::new(RichText::new("REPLACE").font(semibold(13.0)).color(TEXT)).fill(DANGER).min_size(vec2(0.0, BUTTON_H)));
                            if replace.on_hover_text(format!("{} exists. Click again to replace it.", file_name(&target))).clicked() {
                                queue.push(again.clone());
                            }
                            let alt = export::free_variant(&d.export.folder, d.export.name.trim(), d.export.format);
                            let suffix = alt.rsplit('_').next().unwrap_or("1").to_string();
                            if ui.add(quiet(&format!("Save as _{suffix}"))).on_hover_text(format!("{alt}.{}", d.export.format)).clicked() {
                                d.export.name = alt;
                                d.export.armed = None;
                                queue.push(again);
                            }
                        } else {
                            if ui.add(primary("SAVE").min_size(vec2(0.0, BUTTON_H))).on_hover_text(format!("Save the whole song   {save_key}")).clicked() {
                                queue.push(Action::Save);
                            }
                            if d.wave.play_range().is_some() && ui.add(Button::new("SAVE SELECTION").min_size(vec2(0.0, BUTTON_H))).on_hover_text(format!("Save the selection   {part_key}")).clicked() {
                                queue.push(Action::SaveSelection);
                            }
                        }
                        let fmt_name = encode::find(d.export.format).map_or("?", |e| e.name());
                        // Its text at the left: the space is the arrow's.
                        let fmt = ui.add(Button::new(fmt_name).right_text("    ").min_size(vec2(76.0, BUTTON_H)));
                        drop_arrow(ui.painter(), pos2(fmt.rect.right() - 12.0, fmt.rect.center().y + 1.0));
                        if fmt.clicked() {
                            d.export.menu_open = !d.export.menu_open;
                        }
                        // Beside REPLACE the name comes first: it is the question.
                        if ui.available_width() > if d.export.armed.is_some() { 200.0 } else { 44.0 } {
                            let file = ui.add(Button::new("FILE").min_size(vec2(0.0, BUTTON_H)));
                            if file.on_hover_text(short_path(&d.export.folder)).clicked() {
                                queue.push(Action::PickFolder);
                            }
                        }
                        // The name gives way first when the window is narrow, and goes when nothing of it could be read: the time on the left is never covered.
                        let w = (ui.available_width() - 8.0 - dragout::WIDTH).min(220.0);
                        let field = text_field(ui, ui.make_persistent_id("export_name"), &mut d.export.name);
                        if w >= 60.0 {
                            if ui.add(field.desired_width(w).min_size(vec2(w, BUTTON_H))).on_hover_text("File name").changed() {
                                d.export.armed = None;
                            }
                            drag = dragout::handle(ui);
                        }
                        if d.export.menu_open {
                            format_menu(ui, fmt.rect, &mut d.export);
                        }
                    });
                });
            });
        });
        self.queue.extend(queue);
        if drag {
            self.drag_song();
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        let Some(d) = &self.doc else { return };
        if self.status.as_ref().is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(8)) {
            self.status = None;
        }
        let p = d.ed.project();
        let missing = p.missing().len();
        let n = p.tracks.len();
        let format = format!("{} {} · {} kHz {}", n, if n == 1 { "track" } else { "tracks" }, p.sample_rate as f64 / 1000.0, if p.channels == 1 || p.plays_mono() { "mono" } else { "stereo" });
        // The words of the row: text, colour, whether a warning mark goes before it, and how soon it is dropped when a task needs the room (0 never).
        let mut words = vec![(format, TEXT_QUIET, false, 0)];
        if self.length_dropped {
            words.push((fmt_frames(p.len(), p.sample_rate), MUTED, false, 0));
        }
        if let Some(s) = d.wave.range() {
            words.push((format!("Selection {}", fmt_frames(s.end - s.start, p.sample_rate)), MUTED, false, 3));
        }
        if missing > 0 {
            words.push((if missing == 1 { "1 file missing".to_string() } else { format!("{missing} files missing") }, TEXT_QUIET, true, 2));
        }
        if let Some(f) = &d.find {
            words.push((f.status(p.sample_rate), TEXT, false, 1));
        } else if let Some((msg, _)) = &self.status {
            words.push((msg.clone(), TEXT_QUIET, false, 1));
        }
        let task = self.task_info();
        let cancellable = self.task_cancellable();
        let mut cancel = false;
        Panel::bottom("status").exact_size(STATUS_BAR_H + 1.0).frame(bar(STATUS_BAR, PAD as i8)).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 18.0;
                // While a task runs it takes the right of the row. The words are kept by priority while they fit (the message is cut
                // short rather than lost: it may say that an autosave failed), and drawn in their order.
                let mut room = ui.available_width() - if task.is_some() { TASK_ROW_MIN } else { 0.0 };
                let widths: Vec<f32> = words.iter().map(|(text, color, warn, _)| ui.painter().layout_no_wrap(text.clone(), FontId::proportional(12.0), *color).size().x + 18.0 + if *warn { 18.0 } else { 0.0 }).collect();
                let mut order: Vec<usize> = (0..words.len()).collect();
                order.sort_by_key(|&i| words[i].3);
                let mut shown = vec![None; words.len()]; // the width each kept word may take
                for i in order {
                    let (w, prio) = (widths[i], words[i].3);
                    if prio == 0 || w <= room {
                        shown[i] = Some(w);
                    } else if prio == 1 && room > 60.0 {
                        shown[i] = Some(room);
                    }
                    room = (room - shown[i].unwrap_or(0.0)).max(0.0);
                }
                for (i, (text, color, warn, _)) in words.iter().enumerate() {
                    let Some(w) = shown[i] else { continue };
                    let label = egui::Label::new(RichText::new(text).size(12.0).color(*color)).truncate();
                    if *warn {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (mark, _) = ui.allocate_exact_size(vec2(12.0, 11.0), Sense::hover());
                            songs_panel::warning_mark(ui.painter(), mark.center());
                            ui.add(label);
                        });
                    } else if w < widths[i] {
                        ui.add_sized([w - 18.0, 16.0], label);
                    } else {
                        ui.add(label);
                    }
                }
                if let Some((label, progress, started)) = &task {
                    cancel = task_row(ui, label, *progress, *started, cancellable);
                }
            });
        });
        if cancel {
            self.cancel_running_task();
        }
    }

    fn dialogs(&mut self) {
        let Some(dialog) = &mut self.dialog else { return };
        let ctx = self.ctx.clone();
        let mut done = false;
        let mut then: Vec<Action> = Vec::new();
        match dialog {
            Dialog::Error { title, msg } => {
                let (_, close) = modal(&ctx, "error", title, 460.0, |ui| {
                    fault(ui, msg, "Details are in the log.");
                    dialog_buttons(ui, |ui| {
                        if main_button(ui, "OK") {
                            done = true;
                        }
                        if ui.button("Open log folder").clicked() {
                            then.push(Action::OpenLog);
                        }
                    });
                });
                done |= close;
            }
            Dialog::Effect { effect, values } => {
                let effect = *effect;
                let mut apply = false;
                let (_, close) = modal(&ctx, "effect", effect.name(), 340.0, |ui| {
                    for (p, v) in effect.params().iter().zip(values.iter_mut()) {
                        ui.horizontal(|ui| {
                            cell(ui, 140.0, BUTTON_H, p.label);
                            param_value(ui, p, v, "");
                        });
                    }
                    dialog_buttons(ui, |ui| {
                        apply = main_button(ui, "OK");
                        done = ui.button("Cancel").clicked();
                    });
                });
                done |= close;
                if apply {
                    let values = values.clone();
                    self.dialog = None;
                    self.settings.effect_values.insert(effect.key().to_string(), values.clone());
                    self.save_settings();
                    self.run_effect(effect, values);
                    return;
                }
            }
            Dialog::Tools { missing, then } => {
                let mb: u32 = missing.iter().map(|t| t.download_mb()).sum();
                let mut download = false;
                let (_, close) = modal(&ctx, "tools", "Tools for links and videos", 480.0, |ui| {
                    ui.add(egui::Label::new(RichText::new(format!("Download the tools needed for links and videos (~{mb} MB)?")).font(semibold(13.0)).color(TEXT)).wrap());
                    ui.add_space(4.0);
                    ui.add(egui::Label::new(RichText::new("yt-dlp reads web links, ffmpeg reads videos. You can remove them in Settings.").size(13.0).color(MUTED)).wrap());
                    dialog_buttons(ui, |ui| {
                        download = main_button(ui, "Download");
                        done = ui.button("Not now").clicked();
                    });
                });
                if download {
                    let (missing, then) = (std::mem::take(missing), std::mem::replace(then, Then::Nothing));
                    self.dialog = None;
                    self.download_tools(missing, then);
                    return;
                }
                if done || close {
                    self.dialog = Some(Dialog::Notice {
                        title: "Tools not downloaded".into(),
                        msg: "Links and videos need these tools. You can download them later in Settings, Tools tab.".into(),
                    });
                    return;
                }
            }
            Dialog::Notice { title, msg } => {
                let (_, close) = modal(&ctx, "notice", title, 420.0, |ui| {
                    ui.add(egui::Label::new(RichText::new(msg.as_str()).size(13.0).color(TEXT)).wrap());
                    dialog_buttons(ui, |ui| {
                        done = main_button(ui, "OK");
                    });
                });
                done |= close;
            }
            Dialog::StopSaving => {
                let mut stop = false;
                let (_, close) = modal(&ctx, "stop-saving", "Stop saving?", 300.0, |ui| {
                    dialog_buttons(ui, |ui| {
                        stop = ui.add(primary("Stop")).clicked(); // never by Enter: it leaves a file unfinished
                        done = ui.button("Keep saving").clicked();
                    });
                });
                if stop {
                    self.dialog = None;
                    self.stop_and_close();
                    return;
                }
                done |= close;
            }
            Dialog::AutosaveFailed => {
                let (mut retry, mut anyway) = (false, false);
                let (_, close) = modal(&ctx, "autosave-failed", "Autosave failed", 300.0, |ui| {
                    dialog_buttons(ui, |ui| {
                        retry = main_button(ui, "Retry");
                        anyway = ui.button("Close anyway").clicked();
                    });
                });
                if retry || anyway {
                    self.dialog = None;
                    self.close_anyway = anyway;
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                done |= close;
            }
            Dialog::About { notices } => {
                let (_, close) = modal(&ctx, "about", "About Micus", if *notices { 600.0 } else { 360.0 }, |ui| {
                    ui.label(RichText::new(format!("Micus {}", env!("CARGO_PKG_VERSION"))).font(semibold(13.0)).color(TEXT));
                    ui.label(RichText::new("A portable audio editor.").color(TEXT_QUIET));
                    ui.add_space(6.0);
                    ui.label(RichText::new("Free software under the GNU GPL version 3.").size(12.0).color(MUTED));
                    ui.label(RichText::new("github.com/NALOlevrai/Micus-download").size(12.0).color(MUTED));
                    if *notices {
                        ui.add_space(10.0);
                        let lines: Vec<&str> = include_str!("../../THIRD-PARTY-NOTICES").lines().collect();
                        Frame::NONE.fill(INPUT_BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(4).inner_margin(Margin::same(8)).show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let row_h = ui.text_style_height(&egui::TextStyle::Small);
                            egui::ScrollArea::both().max_height(fit_h(&ctx, 340.0, 270.0)).auto_shrink([false, true]).show_rows(ui, row_h, lines.len(), |ui, rows| {
                                for l in &lines[rows] {
                                    ui.add(egui::Label::new(RichText::new(*l).small().color(TEXT_QUIET)).extend());
                                }
                            });
                        });
                    }
                    dialog_buttons(ui, |ui| {
                        done = main_button(ui, "OK");
                        *notices ^= ui.button(if *notices { "Hide notices" } else { "Third-party notices" }).clicked();
                    });
                });
                done |= close;
            }
        }
        if done {
            self.dialog = None;
        }
        self.queue.extend(then);
    }

    fn link_window(&mut self) {
        let Some(w) = &mut self.link else { return };
        match w.show(&self.ctx) {
            link_win::Out::Open => {}
            link_win::Out::Close => self.link = None,
            link_win::Out::Imported(src) => {
                self.link = None;
                if let Some(d) = self.doc.as_ref().filter(|d| !d.temp) {
                    let at = d.wave.playhead;
                    let src = Arc::new(*src);
                    self.run_task("Adding the link", TaskKind::Edit, move |p, ctl| edit::insert_as_track(&p, at, &Clip::from_source(src.clone()), &src.info.name, ctl).map(Some));
                } else {
                    self.opened(*src, None);
                }
            }
        }
    }

    fn settings_window(&mut self) {
        let Some(win) = &mut self.settings_win else { return };
        let ctx = self.ctx.clone();
        let mut changed = settings_win::Changed::Nothing;
        let capturing = win.is_capturing();
        let downloading = self.tools_task.as_ref().map(|t| t.0.progress());
        let (_, close) = modal(&ctx, "settings", "Settings", 600.0, |ui| {
            ui.set_height(fit_h(&ctx, 470.0, 90.0));
            changed = win.show(ui, &mut self.settings, downloading);
        });
        match changed {
            settings_win::Changed::Nothing => {}
            settings_win::Changed::Shortcuts | settings_win::Changed::Keys => self.save_settings(),
            settings_win::Changed::Input => {
                self.sync_input(false); // closed: the next frame opens the one chosen
                self.save_settings();
            }
            settings_win::Changed::Device => {
                self.player.set_device(self.settings.output_device.clone());
                self.live.set_device(self.settings.output_device.clone());
                self.sfx.set_device(self.settings.output_device.clone());
                self.save_settings();
            }
            settings_win::Changed::DownloadTools => self.download_tools(tools::missing(self.settings.ffmpeg_path.as_deref()), Then::Nothing),
            settings_win::Changed::BrowseFfmpeg => self.queue.push(Action::BrowseFfmpeg),
        }
        // Esc while waiting for a key cancels the capture, not the window.
        if close && !capturing {
            self.settings_win = None;
        }
    }
}

/// Upward menu of export formats; picking one makes it stick for this project.
fn format_menu(ui: &mut Ui, anchor: Rect, export: &mut ExportBar) {
    let area = egui::Area::new(ui.make_persistent_id("format_menu"))
        .order(egui::Order::Foreground)
        .pivot(Align2::RIGHT_BOTTOM)
        .fixed_pos(anchor.right_top() - vec2(0.0, 6.0))
        .show(ui.ctx(), |ui| {
            modal_frame().inner_margin(Margin::same(4)).show(ui, |ui| {
                ui.set_width(192.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                for enc in encode::ENCODERS {
                    let current = export.format == enc.key();
                    let (rect, resp) = ui.allocate_exact_size(vec2(192.0, 26.0), Sense::click());
                    let p = ui.painter();
                    if current || resp.hovered() {
                        p.rect_filled(rect, RADIUS, if current { SELECTED } else { ROW_HOVER });
                    }
                    p.text(rect.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, enc.name(), FontId::proportional(13.0), TEXT);
                    if resp.clicked() {
                        export.format = enc.key();
                        export.picked = true;
                        export.menu_open = false;
                    }
                }
            });
        });
    let clicked_outside = ui.input(|i| i.pointer.any_pressed())
        && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| !area.response.rect.contains(p) && !anchor.contains(p));
    if clicked_outside {
        export.menu_open = false;
    }
}

/// Why `name` cannot be a file name.
fn check_name(name: &str) -> std::result::Result<(), String> {
    let name = name.trim();
    let bad = |c: char| "<>:\"/\\|?*".contains(c) || c.is_control();
    if name.is_empty() {
        Err("Type a file name first.".into())
    } else if name.chars().any(bad) || name.ends_with('.') {
        Err("A file name can't contain < > : \" / \\ | ? * or end with a dot.".into())
    } else {
        Ok(())
    }
}

/// A `.micus` song file.
fn is_pack(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case(pack::EXT))
}

/// "Documents\Podcast"-style short folder for the FILE tooltip.
fn short_path(p: &Path) -> String {
    let parts: Vec<String> = p.components().rev().take(2).map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    parts.into_iter().rev().collect::<Vec<_>>().join("\\")
}

