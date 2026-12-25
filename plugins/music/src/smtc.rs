//! Windows: the sessions of the system media controls. One thread owns them; their events only
//! put a note into its queue, so nothing is polled. Every waiting call has a time limit.
//! Windows does not offer a player's own volume, so the computer's volume is used.
//!
//! <https://learn.microsoft.com/uwp/api/windows.media.control.globalsystemmediatransportcontrolssessionmanager>

// COM and the window functions need unsafe calls; each block says why it is sound.
#![allow(unsafe_code, clippy::borrow_as_ptr)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use haven_plugin_sdk::log_stderr;
use haven_plugin_sdk::protocol::host_api::LogLevel;
use windows::ApplicationModel::AppInfo;
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};
use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, SW_RESTORE, SetForegroundWindow, ShowWindow,
};
use windows::core::{BOOL, HSTRING, PWSTR, RuntimeType};
use windows_future::{AsyncOperationCompletedHandler, IAsyncOperation};

use crate::appid;
use crate::cover::MAX_BYTES;
use crate::engine::Event;
use crate::player::{Art, Backend, Command, Snapshot, Status, clean};

const CALL_TIME: Duration = Duration::from_secs(1);
const FIRST_RETRY: Duration = Duration::from_secs(1);
const LAST_RETRY: Duration = Duration::from_secs(30);
const MAX_PLAYERS: usize = 32;

enum Job {
    /// The list of sessions changed.
    Sessions,
    /// Title, artist or picture of this session changed.
    Media(String),
    /// State or times of this session changed.
    State(String),
    Command(String, Command),
}

pub struct Smtc(Sender<Job>);

impl Backend for Smtc {
    fn send(&self, player: &str, command: Command) {
        let _ = self.0.send(Job::Command(player.to_owned(), command));
    }
}

pub fn start(events: Sender<Event>) -> Smtc {
    let (tx, rx) = mpsc::channel();
    let own = tx.clone();
    let spawned = thread::Builder::new()
        .name("media".to_owned())
        .spawn(move || run(&events, &own, &rx));
    if let Err(e) = spawned {
        log_stderr(LogLevel::Error, &format!("cannot start the media thread: {e}"));
    }
    Smtc(tx)
}

pub fn process_alive(pid: u32) -> bool {
    const STILL_ACTIVE: u32 = 259;
    // SAFETY: the handle is closed before returning; `code` outlives the call.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut code = 0;
        let alive = GetExitCodeProcess(process, &mut code).is_ok() && code == STILL_ACTIVE;
        let _ = CloseHandle(process);
        alive
    }
}

/// Waits for a call of the system, not longer than the limit.
fn wait<T: RuntimeType + 'static>(
    call: windows::core::Result<IAsyncOperation<T>>,
) -> Result<T, String> {
    let failed = |e: windows::core::Error| e.message();
    let call = call.map_err(failed)?;
    let (tx, rx) = mpsc::sync_channel(1);
    // The handler only says that it is over: results need not be able to change threads.
    call.SetCompleted(&AsyncOperationCompletedHandler::new(move |_, _| {
        let _ = tx.send(());
        Ok(())
    }))
    .map_err(failed)?;
    if rx.recv_timeout(CALL_TIME).is_err() {
        let _ = call.Cancel();
        return Err("no answer in time".to_owned());
    }
    call.GetResults().map_err(failed)
}

/// What was last read of a session.
struct Known {
    session: Session,
    tokens: [Option<i64>; 3],
    names: Vec<String>,
    app_id: String,
    title: String,
    artist: String,
    art: Art,
}

impl Known {
    fn forget(&self) {
        let [media, playback, timeline] = self.tokens;
        // Removing a handler of a session that is gone fails harmlessly.
        if let Some(t) = media {
            let _ = self.session.RemoveMediaPropertiesChanged(t);
        }
        if let Some(t) = playback {
            let _ = self.session.RemovePlaybackInfoChanged(t);
        }
        if let Some(t) = timeline {
            let _ = self.session.RemoveTimelinePropertiesChanged(t);
        }
    }
}

struct Media {
    events: Sender<Event>,
    jobs: Sender<Job>,
    manager: Manager,
    sessions: BTreeMap<String, Known>,
}

fn run(events: &Sender<Event>, jobs: &Sender<Job>, queue: &Receiver<Job>) {
    // SAFETY: the first COM call on this new thread; it stays until the process ends.
    if let Err(e) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
        log_stderr(LogLevel::Error, &format!("COM: {}", e.message()));
        return;
    }
    let mut pause = FIRST_RETRY;
    let manager = loop {
        match Manager::RequestAsync().map_err(|e| e.message()).and_then(|c| wait(Ok(c))) {
            Ok(m) => break m,
            Err(e) => {
                if pause == FIRST_RETRY {
                    log_stderr(LogLevel::Warn, &format!("no media controls ({e}); trying again"));
                }
                thread::sleep(pause);
                pause = (pause * 2).min(LAST_RETRY);
            }
        }
    };
    let changed = jobs.clone();
    if let Err(e) = manager.SessionsChanged(&TypedEventHandler::new(move |_, _| {
        let _ = changed.send(Job::Sessions);
        Ok(())
    })) {
        log_stderr(LogLevel::Warn, &format!("no news of new players: {}", e.message()));
    }
    let mut media =
        Media { events: events.clone(), jobs: jobs.clone(), manager, sessions: BTreeMap::new() };
    media.list();
    for job in queue {
        match job {
            Job::Sessions => media.list(),
            Job::Media(key) => {
                media.read_media(&key);
                media.report(&key);
            }
            Job::State(key) => media.report(&key),
            Job::Command(key, command) => media.carry_out(&key, command),
        }
    }
}

impl Media {
    /// Takes the sessions as they are now.
    fn list(&mut self) {
        let sessions: Vec<Session> = match self.manager.GetSessions() {
            Ok(list) => list.into_iter().take(MAX_PLAYERS).collect(),
            Err(e) => {
                log_stderr(LogLevel::Info, &format!("cannot list the players: {}", e.message()));
                return;
            }
        };
        let mut old = std::mem::take(&mut self.sessions);
        for known in old.values() {
            known.forget();
        }
        for session in sessions {
            let Ok(app_id) = session.SourceAppUserModelId().map(|s| s.to_string_lossy()) else {
                continue;
            };
            let mut key = app_id.clone();
            let mut number = 1;
            while self.sessions.contains_key(&key) {
                number += 1;
                key = format!("{app_id}#{number}");
            }
            let before = old.remove(&key);
            let display = AppInfo::GetFromAppUserModelId(&HSTRING::from(&app_id))
                .and_then(|a| a.DisplayInfo())
                .and_then(|d| d.DisplayName())
                .ok()
                .map(|n| clean(&n.to_string_lossy()));
            let known = Known {
                tokens: self.watch(&key, &session),
                names: appid::names(&app_id, display.as_deref()),
                app_id,
                title: before.as_ref().map(|k| k.title.clone()).unwrap_or_default(),
                artist: before.as_ref().map(|k| k.artist.clone()).unwrap_or_default(),
                art: before.map(|k| k.art).unwrap_or_default(),
                session,
            };
            self.sessions.insert(key.clone(), known);
            self.read_media(&key);
            self.report(&key);
        }
        for key in old.into_keys() {
            let _ = self.events.send(Event::Gone(key));
        }
    }

    fn watch(&self, key: &str, session: &Session) -> [Option<i64>; 3] {
        let note = |media: bool| {
            let (jobs, key) = (self.jobs.clone(), key.to_owned());
            move || {
                let key = key.clone();
                let _ = jobs.send(if media { Job::Media(key) } else { Job::State(key) });
            }
        };
        let (media, playback, timeline) = (note(true), note(false), note(false));
        [
            session
                .MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    media();
                    Ok(())
                }))
                .ok(),
            session
                .PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                    playback();
                    Ok(())
                }))
                .ok(),
            session
                .TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    timeline();
                    Ok(())
                }))
                .ok(),
        ]
    }

    fn read_media(&mut self, key: &str) {
        let Some(known) = self.sessions.get_mut(key) else {
            return;
        };
        match wait(known.session.TryGetMediaPropertiesAsync()) {
            Ok(properties) => {
                let text = |t: windows::core::Result<HSTRING>| {
                    t.map(|t| clean(&t.to_string_lossy())).unwrap_or_default()
                };
                known.title = text(properties.Title());
                known.artist = text(properties.Artist());
                known.art = match properties.Thumbnail().map_err(|e| e.message()) {
                    Ok(reference) => match thumbnail(&reference) {
                        Ok(bytes) => Art::Bytes(bytes),
                        Err(e) => {
                            log_stderr(LogLevel::Info, &format!("{key}: no cover: {e}"));
                            Art::None
                        }
                    },
                    Err(_) => Art::None,
                };
            }
            Err(e) => log_stderr(LogLevel::Info, &format!("{key}: {e}")),
        }
    }

    fn report(&self, key: &str) {
        let Some(known) = self.sessions.get(key) else {
            return;
        };
        match snapshot(known) {
            Ok(mut snap) => {
                snap.volume = endpoint().and_then(|v| level(&v)).ok();
                let _ = self.events.send(Event::Player(key.to_owned(), Box::new(snap)));
            }
            Err(e) => log_stderr(LogLevel::Info, &format!("{key}: {}", e.message())),
        }
    }

    fn carry_out(&self, key: &str, command: Command) {
        let Some(known) = self.sessions.get(key) else {
            if let Command::Raise(answer) = command {
                let _ = answer.send(false);
            }
            return;
        };
        let session = &known.session;
        let done = |result: Result<bool, String>| match result {
            Ok(true) => Ok(()),
            Ok(false) => Err("the player refused".to_owned()),
            Err(e) => Err(e),
        };
        let result = match command {
            Command::Refresh => {
                self.report(key);
                return;
            }
            Command::PlayPause => done(wait(session.TryTogglePlayPauseAsync())),
            Command::Next => done(wait(session.TrySkipNextAsync())),
            Command::Previous => done(wait(session.TrySkipPreviousAsync())),
            Command::SeekTo { position_ms, .. } => done(go_to(session, position_ms)),
            Command::SeekBy(by) => done(snapshot(known).map_err(|e| e.message()).and_then(|s| {
                go_to(session, s.position_at(Instant::now()).saturating_add_signed(by))
            })),
            Command::Volume(v) => endpoint()
                .and_then(|e| {
                    // SAFETY: a live interface; no event context is passed.
                    unsafe { e.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0) as f32, std::ptr::null()) }
                })
                .map_err(|e| e.message()),
            Command::Raise(answer) => {
                let raised = raise(&known.app_id);
                if !raised {
                    log_stderr(LogLevel::Info, &format!("{key}: cannot find its window"));
                }
                let _ = answer.send(raised);
                return;
            }
        };
        if let Err(e) = result {
            log_stderr(LogLevel::Info, &format!("{key}: {e}"));
        }
        // What changed is told by the session's events; reading at once could give the old
        // state back. The volume has no such event and is already shown.
    }
}

fn snapshot(known: &Known) -> windows::core::Result<Snapshot> {
    let info = known.session.GetPlaybackInfo()?;
    let status = match info.PlaybackStatus()? {
        PlaybackStatus::Playing => Status::Playing,
        PlaybackStatus::Paused => Status::Paused,
        _ => Status::Stopped,
    };
    let controls = info.Controls()?;
    // Not every program says its speed.
    let rate = info.PlaybackRate().and_then(|r| r.Value()).map_or(1.0, |r| r.clamp(0.0, 16.0));
    let timeline = known.session.GetTimelineProperties()?;
    let start = timeline.StartTime()?.Duration;
    let length = timeline.EndTime()?.Duration.saturating_sub(start);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let now = appid::ticks_of_unix(
        i64::try_from(now.as_secs()).unwrap_or(i64::MAX / 20_000_000),
        now.subsec_nanos(),
    );
    let position_ms = appid::position_ms(
        timeline.Position()?.Duration,
        start,
        timeline.LastUpdatedTime()?.UniversalTime,
        now,
        rate,
        status == Status::Playing,
    );
    let length_ms =
        (length >= appid::TICKS_PER_MS).then_some((length / appid::TICKS_PER_MS) as u64);
    let track = if known.title.is_empty() && known.artist.is_empty() && length_ms.is_none() {
        String::new()
    } else {
        format!("{}\n{}\n{}", known.title, known.artist, length_ms.unwrap_or(0))
    };
    Ok(Snapshot {
        names: known.names.clone(),
        status,
        track,
        track_ref: None,
        title: known.title.clone(),
        artist: known.artist.clone(),
        art: known.art.clone(),
        length_ms,
        position_ms: length_ms.map_or(position_ms, |l| position_ms.min(l)),
        at: Instant::now(),
        rate,
        can_seek: controls.IsPlaybackPositionEnabled().unwrap_or(false),
        can_next: controls.IsNextEnabled().unwrap_or(false),
        can_previous: controls.IsPreviousEnabled().unwrap_or(false),
        // Whether a window is there is only known when it is looked for.
        can_raise: true,
        volume: None,
    })
}

fn go_to(session: &Session, position_ms: u64) -> Result<bool, String> {
    let start = session
        .GetTimelineProperties()
        .and_then(|t| t.StartTime())
        .map_err(|e| e.message())?
        .Duration;
    let ticks = i64::try_from(position_ms)
        .unwrap_or(i64::MAX)
        .saturating_mul(appid::TICKS_PER_MS)
        .saturating_add(start);
    wait(session.TryChangePlaybackPositionAsync(ticks))
}

fn thumbnail(reference: &IRandomAccessStreamReference) -> Result<Arc<[u8]>, String> {
    let stream = wait(reference.OpenReadAsync())?;
    let failed = |e: windows::core::Error| e.message();
    let size = stream.Size().map_err(failed)?;
    let size = u32::try_from(size)
        .ok()
        .filter(|s| *s > 0 && *s as usize <= MAX_BYTES)
        .ok_or("the picture is empty or too large")?;
    let reader = stream
        .GetInputStreamAt(0)
        .and_then(|s| DataReader::CreateDataReader(&s))
        .map_err(failed)?;
    let load = reader.LoadAsync(size).and_then(|l| windows::core::Interface::cast(&l));
    let got: u32 = wait(load)?;
    let mut bytes = vec![0; got.min(size) as usize];
    reader.ReadBytes(&mut bytes).map_err(failed)?;
    Ok(bytes.into())
}

/// The volume of the device sound goes to now.
fn endpoint() -> windows::core::Result<IAudioEndpointVolume> {
    // SAFETY: COM is initialised on this thread; the interfaces are released when dropped.
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        devices.GetDefaultAudioEndpoint(eRender, eMultimedia)?.Activate(CLSCTX_ALL, None)
    }
}

fn level(volume: &IAudioEndpointVolume) -> windows::core::Result<f64> {
    // SAFETY: a live interface.
    unsafe { volume.GetMasterVolumeLevelScalar() }.map(f64::from)
}

struct Search<'a> {
    app_id: &'a str,
    found: Option<HWND>,
}

/// Brings the program's window forward.
fn raise(app_id: &str) -> bool {
    let mut search = Search { app_id, found: None };
    // SAFETY: the callback gets a pointer to `search`, which outlives the call. Stopping early
    // is reported as an error, so the result says nothing.
    let _ = unsafe {
        EnumWindows(Some(visit), LPARAM(std::ptr::from_mut(&mut search) as isize))
    };
    let Some(window) = search.found else {
        return false;
    };
    // SAFETY: a window handle; a window closed meanwhile makes the calls fail.
    unsafe {
        if IsIconic(window).as_bool() {
            let _ = ShowWindow(window, SW_RESTORE);
        }
        SetForegroundWindow(window).as_bool()
    }
}

unsafe extern "system" fn visit(window: HWND, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the pointer to the `Search` of the running `raise`.
    let search = unsafe { &mut *(data.0 as *mut Search<'_>) };
    // SAFETY: plain questions about a window handle.
    let pid = unsafe {
        let main = IsWindowVisible(window).as_bool()
            && GetWindow(window, GW_OWNER).is_err()
            && GetWindowTextLengthW(window) > 0;
        if !main {
            return true.into();
        }
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        pid
    };
    let (process_id, exe) = process_names(pid);
    if appid::window_matches(search.app_id, window_app_id(window).as_deref(), process_id.as_deref(), &exe)
    {
        search.found = Some(window);
        return false.into();
    }
    true.into()
}

/// The application id a program gave its window.
fn window_app_id(window: HWND) -> Option<String> {
    // SAFETY: the string made by the system is copied and then freed once.
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(window).ok()?;
        let value = store.GetValue(&PKEY_AppUserModel_ID).ok()?;
        let text = PropVariantToStringAlloc(&value).ok()?;
        let id = text.to_string().ok();
        CoTaskMemFree(Some(text.0.cast_const().cast()));
        id.filter(|i| !i.is_empty())
    }
}

/// The application id of a process and the path of its program.
fn process_names(pid: u32) -> (Option<String>, String) {
    // SAFETY: the buffers are as long as said, and the handle is closed before returning.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return (None, String::new());
        };
        let mut buffer = [0_u16; 1024];
        let mut length = buffer.len() as u32;
        let id = GetApplicationUserModelId(process, &mut length, Some(PWSTR(buffer.as_mut_ptr())))
            .is_ok()
            .then(|| String::from_utf16_lossy(&buffer[..(length as usize).saturating_sub(1)]));
        let mut length = buffer.len() as u32;
        let exe = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        )
        .map(|()| String::from_utf16_lossy(&buffer[..length as usize]))
        .unwrap_or_default();
        let _ = CloseHandle(process);
        (id, exe)
    }
}
