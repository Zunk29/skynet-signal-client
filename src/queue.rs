use crate::api::{Error, Job, Signal};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    },
};
use zeroize::Zeroizing;

#[cfg(unix)]
mod crypto;

const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_QUEUE: u64 = 512 * 1024 * 1024;
const STORAGE_ERROR: &str = "Не удалось открыть защищённую очередь записей.";

#[derive(Deserialize, Serialize)]
pub struct Recording {
    pub id: Uuid,
    pub origin: String,
    pub manager: String,
    pub shift: String,
    pub started_at: DateTime<Utc>,
}

fn root() -> Result<PathBuf, &'static str> {
    #[cfg(windows)]
    let path = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(STORAGE_ERROR)?)
        .join("SkyNet Signal")
        .join("outbox");
    #[cfg(windows)]
    fs::create_dir_all(&path).map_err(|_| STORAGE_ERROR)?;
    #[cfg(unix)]
    let path = {
        use std::os::unix::fs::DirBuilderExt;
        let home = || std::env::home_dir().ok_or(STORAGE_ERROR);
        #[cfg(target_os = "macos")]
        let path = home()?.join("Library/Application Support/SkyNet Signal/outbox");
        #[cfg(target_os = "linux")]
        let path = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|value| value.is_absolute())
            .map_or_else(|| home().map(|value| value.join(".local/state")), Ok)?
            .join("skynet-signal/outbox");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)
            .map_err(|_| STORAGE_ERROR)?;
        path
    };
    Ok(path)
}

pub fn prepare() -> Result<(), &'static str> {
    check_space()?;
    #[cfg(unix)]
    crypto::prepare(&root()?)?;
    Ok(())
}

#[cfg(windows)]
fn crypt(input: &[u8], encrypt: bool) -> Result<Vec<u8>, &'static str> {
    use std::ptr;
    let source = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(input.len()).map_err(|_| STORAGE_ERROR)?,
        pbData: input.as_ptr().cast_mut(),
    };
    let mut result = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    let success = unsafe {
        if encrypt {
            CryptProtectData(
                &source,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut result,
            )
        } else {
            CryptUnprotectData(
                &source,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut result,
            )
        }
    };
    if success == 0 || result.pbData.is_null() || result.cbData == 0 {
        if !result.pbData.is_null() {
            unsafe {
                LocalFree(result.pbData.cast());
            }
        }
        return Err(STORAGE_ERROR);
    }
    let output = unsafe {
        let output = std::slice::from_raw_parts_mut(result.pbData, result.cbData as usize);
        let bytes = output.to_vec();
        if !encrypt {
            use zeroize::Zeroize;
            output.zeroize();
        }
        LocalFree(result.pbData.cast());
        bytes
    };
    Ok(output)
}

#[cfg(unix)]
use crypto::crypt;

fn entries(path: &Path) -> Result<Vec<PathBuf>, &'static str> {
    let mut files = Vec::new();
    for item in fs::read_dir(path).map_err(|_| STORAGE_ERROR)? {
        let item = item.map_err(|_| STORAGE_ERROR)?;
        if item.file_type().map_err(|_| STORAGE_ERROR)?.is_file()
            && item.path().extension().is_some_and(|ext| ext == "pending")
        {
            files.push(item.path());
        }
    }
    files.sort_unstable();
    Ok(files)
}

pub fn check_space() -> Result<(), &'static str> {
    let used = entries(&root()?)?.iter().try_fold(0_u64, |total, path| {
        path.metadata()
            .map(|metadata| total.saturating_add(metadata.len()))
            .map_err(|_| STORAGE_ERROR)
    })?;
    if used > MAX_QUEUE - MAX_FILE {
        return Err("Очередь близка к заполнению. Сначала отправьте записи.");
    }
    Ok(())
}

pub fn save(record: &Recording, wav: &[u8]) -> Result<(), &'static str> {
    let metadata = serde_json::to_vec(record).map_err(|_| STORAGE_ERROR)?;
    let mut bytes = Zeroizing::new(Vec::with_capacity(4 + metadata.len() + wav.len()));
    bytes.extend((metadata.len() as u32).to_le_bytes());
    bytes.extend(metadata);
    bytes.extend(wav);
    let sealed = crypt(&bytes, true)?;
    let root = root()?;
    let name = record.id.to_string();
    let temporary = root.join(format!("{name}.saving"));
    let final_path = root.join(format!("{name}.pending"));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temporary)
        .map_err(|_| STORAGE_ERROR)?;
    file.write_all(&sealed)
        .and_then(|_| file.sync_all())
        .map_err(|_| STORAGE_ERROR)?;
    drop(file);
    fs::rename(temporary, final_path)
        .map_err(|_| "Запись зашифрована, но не поставлена в очередь.")?;
    Ok(())
}

fn read(path: &Path) -> Result<(Recording, Zeroizing<Vec<u8>>), &'static str> {
    let mut ciphertext = Vec::new();
    File::open(path)
        .map_err(|_| STORAGE_ERROR)?
        .take(MAX_FILE + 1)
        .read_to_end(&mut ciphertext)
        .map_err(|_| STORAGE_ERROR)?;
    if ciphertext.len() as u64 > MAX_FILE {
        return Err(STORAGE_ERROR);
    }
    let data = Zeroizing::new(crypt(&ciphertext, false)?);
    let length = u32::from_le_bytes(
        data.get(..4)
            .ok_or(STORAGE_ERROR)?
            .try_into()
            .map_err(|_| STORAGE_ERROR)?,
    ) as usize;
    if length > 4096 {
        return Err(STORAGE_ERROR);
    }
    let metadata = serde_json::from_slice(data.get(4..4 + length).ok_or(STORAGE_ERROR)?)
        .map_err(|_| STORAGE_ERROR)?;
    let wav = data.get(4 + length..).ok_or(STORAGE_ERROR)?;
    if !wav.starts_with(b"RIFF") || wav.get(8..12) != Some(b"WAVE") {
        return Err(STORAGE_ERROR);
    }
    Ok((metadata, Zeroizing::new(wav.to_vec())))
}

pub fn ensure_sent(origin: &str, manager: &str, shift: &str) -> Result<(), &'static str> {
    for path in entries(&root()?)? {
        let record = match read(&path) {
            Ok((record, _)) => record,
            Err(_) if !path.exists() => continue, // The upload worker removed an accepted file.
            Err(error) => return Err(error),
        };
        if record.origin == origin && record.manager == manager && record.shift == shift {
            return Err("Дождитесь приёма всех записей этой смены, затем закройте её.");
        }
    }
    Ok(())
}

pub fn upload_one(
    api: &Signal,
    manager: &str,
    ignored: &[Uuid],
) -> Result<Option<Job>, (Option<Uuid>, Error)> {
    let files = root()
        .and_then(|root| entries(&root))
        .map_err(|message| (None, Error::Invalid(message)))?;
    for path in files {
        let Ok(file_id) = path
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .parse::<Uuid>()
        else {
            continue;
        };
        if ignored.contains(&file_id) {
            continue;
        }
        let (record, mut wav) =
            read(&path).map_err(|message| (Some(file_id), Error::Invalid(message)))?;
        if record.origin != api.origin() || record.manager != manager {
            continue;
        }
        if record.id != file_id {
            return Err((Some(file_id), Error::Invalid(STORAGE_ERROR)));
        }
        let job = api
            .upload(
                &record.shift,
                record.id,
                record.started_at,
                std::mem::take(&mut *wav),
            )
            .map_err(|error| (Some(record.id), error))?;
        fs::remove_file(path).map_err(|_| {
            (
                Some(record.id),
                Error::Invalid("Сервер принял запись; локальный файл пока не удалён."),
            )
        })?;
        return Ok(Some(job));
    }
    Ok(None)
}

#[cfg(all(test, windows))]
#[test]
fn dpapi_preserves_windows_outbox_format() {
    let audio = b"RIFF test audio";
    let sealed = crypt(audio, true).unwrap();
    assert_ne!(sealed, audio);
    assert_eq!(crypt(&sealed, false).unwrap(), audio);
    assert!(crypt(&sealed[..sealed.len() - 1], false).is_err());
}
