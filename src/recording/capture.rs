use crate::queue::{self, Recording};
use chrono::{DateTime, Utc};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SizedSample, Stream, StreamConfig};
use libloading::Library;
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use uuid::Uuid;
use webrtc_vad::{SampleRate, Vad, VadMode};

use super::{phrase, wav, RATE};

const FRAME: usize = 320;
const PRE_ROLL: usize = (RATE * 5) as usize;
const MAX_SAMPLES: usize = (RATE * 1800) as usize;
const READY: &str = "Ожидает приветствия";
const RECORDING: &str = "Идёт запись";

type ModelNew = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type RecognizerNew = unsafe extern "C" fn(*mut c_void, f32) -> *mut c_void;
type Free = unsafe extern "C" fn(*mut c_void);
type Accept = unsafe extern "C" fn(*mut c_void, *const i16, c_int) -> c_int;
type ResultJson = unsafe extern "C" fn(*mut c_void) -> *const c_char;

struct Recognizer {
    model: *mut c_void,
    recognizer: *mut c_void,
    free_model: Free,
    free_recognizer: Free,
    reset: Free,
    accept: Accept,
    result: ResultJson,
    partial: ResultJson,
    _library: Library,
}

impl Recognizer {
    fn load() -> Option<Self> {
        let base = std::env::current_exe().ok()?.parent()?.to_path_buf();
        let (library, resources) = vosk_paths(&base);
        let model_path = resources.join("models/vosk-model-small-ru-0.22");
        if !model_path.is_dir() {
            return None;
        }
        let model_path = CString::new(model_path.as_os_str().as_encoded_bytes()).ok()?;
        // The path is absolute and relative to the installed application.
        #[cfg(windows)]
        let library: Library = {
            use libloading::os::windows::{
                Library as WindowsLibrary, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            };
            unsafe {
                WindowsLibrary::load_with_flags(
                    library,
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            }
            .ok()?
            .into()
        };
        #[cfg(unix)]
        let library = unsafe { Library::new(library) }.ok()?;
        unsafe {
            let new_model = *library.get::<ModelNew>(b"vosk_model_new\0").ok()?;
            let new_recognizer = *library
                .get::<RecognizerNew>(b"vosk_recognizer_new\0")
                .ok()?;
            let free_model = *library.get::<Free>(b"vosk_model_free\0").ok()?;
            let free_recognizer = *library.get::<Free>(b"vosk_recognizer_free\0").ok()?;
            let reset = *library.get::<Free>(b"vosk_recognizer_reset\0").ok()?;
            let accept = *library
                .get::<Accept>(b"vosk_recognizer_accept_waveform_s\0")
                .ok()?;
            let result = *library
                .get::<ResultJson>(b"vosk_recognizer_result\0")
                .ok()?;
            let partial = *library
                .get::<ResultJson>(b"vosk_recognizer_partial_result\0")
                .ok()?;
            let model = new_model(model_path.as_ptr());
            if model.is_null() {
                return None;
            }
            let recognizer = new_recognizer(model, RATE as f32);
            if recognizer.is_null() {
                free_model(model);
                return None;
            }
            Some(Self {
                model,
                recognizer,
                free_model,
                free_recognizer,
                reset,
                accept,
                result,
                partial,
                _library: library,
            })
        }
    }

    fn reset(&mut self) {
        unsafe { (self.reset)(self.recognizer) };
    }

    fn trigger(&mut self, frame: &[i16], greeting: bool) -> Option<bool> {
        unsafe {
            let state = (self.accept)(self.recognizer, frame.as_ptr(), frame.len() as c_int);
            let (pointer, key) = match state {
                1 => ((self.result)(self.recognizer), "text"),
                0 if greeting => ((self.partial)(self.recognizer), "partial"),
                0 => return Some(false),
                _ => return None,
            };
            if pointer.is_null() {
                return None;
            }
            let json: serde_json::Value =
                serde_json::from_slice(CStr::from_ptr(pointer).to_bytes()).ok()?;
            Some(
                json[key]
                    .as_str()
                    .is_some_and(|text| phrase(text, greeting)),
            )
        }
    }
}

fn vosk_paths(executable_dir: &Path) -> (PathBuf, PathBuf) {
    #[cfg(windows)]
    let name = "libvosk.dll";
    #[cfg(target_os = "linux")]
    let name = "libvosk.so";
    #[cfg(target_os = "macos")]
    let name = "libvosk.dylib";
    #[cfg(target_os = "macos")]
    if executable_dir.ends_with("Contents/MacOS") {
        let contents = executable_dir
            .parent()
            .expect("Contents/MacOS has a parent");
        return (
            contents.join("Frameworks").join(name),
            contents.join("Resources"),
        );
    }
    (executable_dir.join(name), executable_dir.to_path_buf())
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn mac_bundle_loads_vosk_only_from_its_own_frameworks_and_resources() {
    let app = Path::new("/Applications/SkyNet Signal.app/Contents");
    let (library, resources) = vosk_paths(&app.join("MacOS"));
    assert_eq!(library, app.join("Frameworks/libvosk.dylib"));
    assert_eq!(resources, app.join("Resources"));
}

impl Drop for Recognizer {
    fn drop(&mut self) {
        unsafe {
            (self.free_recognizer)(self.recognizer);
            (self.free_model)(self.model);
        }
    }
}

enum Control {
    Stop,
    Toggle,
}

#[cfg(target_os = "macos")]
fn allow_microphone(control: &Receiver<Control>) -> Result<bool, &'static str> {
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};

    const DENIED: &str =
        "Нет разрешения на микрофон. Проверьте «Конфиденциальность и безопасность» в macOS.";
    // AVFoundation calls back on its own queue. Do not start CoreAudio until permission is granted.
    let media = unsafe { AVMediaTypeAudio }.ok_or(DENIED)?;
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(media) } {
        AVAuthorizationStatus::Authorized => Ok(true),
        AVAuthorizationStatus::NotDetermined => {
            let (send, receive) = mpsc::sync_channel(1);
            let callback = block2::RcBlock::new(move |allowed| {
                let _ = send.try_send(allowed);
            });
            unsafe {
                AVCaptureDevice::requestAccessForMediaType_completionHandler(media, &callback)
            };
            loop {
                if matches!(
                    control.try_recv(),
                    Ok(Control::Stop) | Err(mpsc::TryRecvError::Disconnected)
                ) {
                    return Ok(false);
                }
                match receive.recv_timeout(Duration::from_millis(100)) {
                    Ok(allowed) if allowed.as_bool() => return Ok(true),
                    Err(RecvTimeoutError::Timeout) => continue,
                    _ => return Err(DENIED),
                }
            }
        }
        _ => Err(DENIED),
    }
}

pub struct Capture {
    control: Option<Sender<Control>>,
    status: Receiver<&'static str>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Capture {
    pub fn new() -> Self {
        Self {
            control: None,
            status: mpsc::channel().1,
            thread: None,
        }
    }

    pub fn arm(&mut self, origin: &str, manager: &str, shift: &str) -> Result<(), &'static str> {
        if self.is_busy() {
            return Err("Микрофон ещё освобождается.");
        }
        let (control, commands) = mpsc::channel();
        let (status, receiver) = mpsc::channel();
        self.control = Some(control);
        self.status = receiver;
        let scope = (origin.to_owned(), manager.to_owned(), shift.to_owned());
        self.thread = Some(thread::spawn(move || {
            if let Err(message) = record(scope, commands, &status) {
                let _ = status.send(message);
            }
        }));
        Ok(())
    }

    pub fn disarm(&mut self) {
        if let Some(control) = self.control.take() {
            let _ = control.send(Control::Stop);
        }
    }

    pub fn is_busy(&self) -> bool {
        self.thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
    }

    pub fn manual(&self) {
        if let Some(control) = &self.control {
            let _ = control.send(Control::Toggle);
        }
    }

    pub fn state(&mut self) -> Option<&'static str> {
        let state = self.status.try_iter().last();
        if self
            .thread
            .as_ref()
            .is_some_and(|thread| thread.is_finished())
        {
            self.control = None;
            self.thread = None;
        }
        state
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.disarm();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn input<T: SizedSample + 'static>(
    device: &cpal::Device,
    config: &StreamConfig,
    convert: fn(&T) -> f32,
    tx: SyncSender<[i16; FRAME]>,
    gap: Arc<AtomicBool>,
) -> Result<Stream, cpal::BuildStreamError> {
    let channels = config.channels as usize;
    let source_rate = config.sample_rate.0;
    let mut filled = 0;
    let mut weighted = 0.0;
    let mut frame = [0; FRAME];
    let mut cursor = 0;
    let on_error = Arc::clone(&gap);
    device.build_input_stream(
        config,
        move |data: &[T], _| {
            if gap.load(Ordering::Relaxed) {
                return;
            }
            for channels in data.chunks_exact(channels) {
                let value = channels.iter().map(convert).sum::<f32>() / channels.len() as f32;
                let mut remaining = RATE;
                while remaining != 0 {
                    let consumed = remaining.min(source_rate - filled);
                    weighted += value * consumed as f32;
                    remaining -= consumed;
                    filled += consumed;
                    if filled == source_rate {
                        frame[cursor] =
                            ((weighted / source_rate as f32).clamp(-1.0, 1.0) * 32767.0) as i16;
                        filled = 0;
                        weighted = 0.0;
                        cursor += 1;
                        if cursor == FRAME {
                            if tx.try_send(frame).is_err() {
                                gap.store(true, Ordering::Relaxed);
                                return;
                            }
                            cursor = 0;
                        }
                    }
                }
            }
        },
        move |_| on_error.store(true, Ordering::Relaxed),
        None,
    )
}

fn record(
    scope: (String, String, String),
    control: Receiver<Control>,
    status: &Sender<&'static str>,
) -> Result<(), &'static str> {
    queue::prepare()?;
    let mut vosk = Recognizer::load()
        .ok_or("Не загрузилась локальная модель Vosk. Проверьте установку приложения.")?;
    #[cfg(target_os = "macos")]
    if !allow_microphone(&control)? {
        return Ok(());
    }
    let device = cpal::default_host()
        .default_input_device()
        .ok_or("Микрофон не найден.")?;
    let format = device
        .default_input_config()
        .map_err(|_| "Невозможно открыть микрофон.")?;
    let config = format.config();
    let (sender, audio) = mpsc::sync_channel(100);
    let gap = Arc::new(AtomicBool::new(false));
    let stream = match format.sample_format() {
        SampleFormat::F32 => input(&device, &config, |v: &f32| *v, sender, gap.clone()),
        SampleFormat::I16 => input(
            &device,
            &config,
            |v: &i16| *v as f32 / 32768.0,
            sender,
            gap.clone(),
        ),
        SampleFormat::I32 => input(
            &device,
            &config,
            |v: &i32| *v as f32 / 2_147_483_648.0,
            sender,
            gap.clone(),
        ),
        SampleFormat::U16 => input(
            &device,
            &config,
            |v: &u16| (*v as f32 - 32768.0) / 32768.0,
            sender,
            gap.clone(),
        ),
        _ => return Err("Формат микрофона не поддерживается."),
    }
    .map_err(|_| "Невозможно открыть микрофон.")?;
    if matches!(
        control.try_recv(),
        Ok(Control::Stop) | Err(mpsc::TryRecvError::Disconnected)
    ) {
        return Ok(());
    }
    let armed_at = Utc::now();
    stream
        .play()
        .map_err(|_| "Не удалось запустить микрофон.")?;
    let _ = status.send(READY);
    let mut vad = Vad::new_with_rate_and_mode(SampleRate::Rate16kHz, VadMode::Aggressive);
    let mut pre_roll = VecDeque::with_capacity(PRE_ROLL);
    let mut active: Option<(DateTime<Utc>, Vec<i16>)> = None;
    let mut farewell = false;
    let mut silence = 0;
    let mut end_error = None;
    loop {
        let manual = match control.try_recv() {
            Ok(Control::Stop) | Err(mpsc::TryRecvError::Disconnected) => break,
            Ok(Control::Toggle) => true,
            Err(mpsc::TryRecvError::Empty) => false,
        };
        if gap.load(Ordering::Relaxed) {
            end_error = Some("Потерян поток микрофона. Проверьте устройство.");
            break;
        }
        let frame = match audio.recv_timeout(Duration::from_millis(100)) {
            Ok(frame) => frame,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                end_error = Some("Микрофон отключён.");
                break;
            }
        };
        let Some(trigger) = vosk.trigger(&frame, active.is_none()) else {
            end_error = Some("Локальная модель распознавания остановилась.");
            break;
        };
        if let Some((_, pcm)) = active.as_mut() {
            pcm.extend(frame);
            farewell |= trigger;
            silence = if vad.is_voice_segment(&frame).unwrap_or(true) {
                0
            } else {
                silence + FRAME
            };
            if manual
                || pcm.len() >= MAX_SAMPLES
                || silence >= (RATE * if farewell { 3 } else { 90 }) as usize
            {
                save(&scope, active.take().expect("active recording"))?;
                vosk.reset();
                let _ = status.send(READY);
                pre_roll.clear();
            }
        } else {
            if pre_roll.len() == PRE_ROLL {
                pre_roll.drain(..FRAME);
            }
            pre_roll.extend(frame);
            if trigger || manual {
                queue::check_space()?;
                let pre_roll_ms = pre_roll.len() as i64 * 1_000 / i64::from(RATE);
                let started_at =
                    (Utc::now() - chrono::Duration::milliseconds(pre_roll_ms)).max(armed_at);
                active = Some((started_at, pre_roll.iter().copied().collect()));
                silence = 0;
                farewell = false;
                let _ = status.send(RECORDING);
            }
        }
    }
    drop(stream);
    if let Some(visit) = active {
        save(&scope, visit)?;
    }
    if let Some(message) = end_error {
        Err(message)
    } else {
        let _ = status.send("Микрофон выключен");
        Ok(())
    }
}

fn save(
    (origin, manager, shift): &(String, String, String),
    (started_at, pcm): (DateTime<Utc>, Vec<i16>),
) -> Result<(), &'static str> {
    let record = Recording {
        origin: origin.clone(),
        manager: manager.clone(),
        shift: shift.clone(),
        id: Uuid::new_v4(),
        started_at,
    };
    queue::save(&record, &wav(&pcm))
}
