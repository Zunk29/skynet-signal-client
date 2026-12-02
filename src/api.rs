use chrono::{DateTime, Utc};
use reqwest::blocking::{Client, Response};
use reqwest::{StatusCode, Url};
use serde::{de::DeserializeOwned, Deserialize};
use std::{fmt, io::Read, time::Duration};
use uuid::Uuid;
use zeroize::Zeroizing;

const JSON_LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Clone)]
pub struct Signal {
    origin: Url,
    http: Client,
}

#[derive(Clone)]
pub enum Error {
    Http(StatusCode),
    Invalid(&'static str),
    Network,
}

impl Error {
    pub fn session_expired(&self) -> bool {
        matches!(self, Self::Http(StatusCode::UNAUTHORIZED))
    }

    pub fn can_retry(&self) -> bool {
        matches!(
            self,
            Self::Network
                | Self::Invalid(_)
                | Self::Http(StatusCode::UNAUTHORIZED | StatusCode::TOO_MANY_REQUESTS)
        ) || matches!(self, Self::Http(status) if status.is_server_error())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => out.write_str(message),
            Self::Network => out.write_str("Нет ответа от сервера. Проверьте сеть и сертификат."),
            Self::Http(StatusCode::UNAUTHORIZED) => {
                out.write_str("Вход не подтверждён или сессия завершена.")
            }
            Self::Http(StatusCode::FORBIDDEN) => {
                out.write_str("У этой учётной записи нет доступа к операции.")
            }
            Self::Http(StatusCode::NOT_FOUND) => out.write_str("Смена или запись недоступна."),
            Self::Http(StatusCode::CONFLICT) => {
                out.write_str("Смена закрыта или запись конфликтует с уже принятой.")
            }
            Self::Http(StatusCode::TOO_MANY_REQUESTS) => {
                out.write_str("Слишком много попыток. Повторите позже.")
            }
            Self::Http(status) => write!(out, "Сервер отклонил запрос (HTTP {}).", status.as_u16()),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Me {
    pub name: String,
    pub role: String,
    pub manager_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Work {
    pub work_session: Option<Session>,
    pub work_date: Option<String>,
    pub quality: Option<Quality>,
    pub last_published_daily_summary: Option<Summary>,
    pub last_published_daily_summary_availability: Option<String>,
    pub current_daily_summary_status: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub location_name: String,
    pub ended_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quality {
    pub reviewed_dialogs: u64,
    pub met: u64,
    pub evaluated: u64,
    pub ratio: Option<f64>,
    pub criteria: Vec<Criterion>,
    pub reason_code: Option<String>,
}

#[derive(Deserialize)]
pub struct Criterion {
    pub label: String,
    pub met: u64,
    pub evaluated: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub work_date: String,
    pub coverage: String,
    pub summary_text: Option<String>,
    pub strengths_text: Option<String>,
    pub weaknesses_text: Option<String>,
}

#[derive(Clone, Deserialize)]
pub struct Location {
    pub id: String,
    pub name: String,
    pub district: Option<String>,
}

#[derive(Deserialize)]
struct Context {
    locations: Vec<Location>,
}

#[derive(Deserialize)]
pub struct Job {
    pub id: String,
    pub status: String,
}

fn server_origin(value: &str) -> Result<Url, Error> {
    let url =
        Url::parse(value.trim()).map_err(|_| Error::Invalid("Укажите HTTPS-адрес сервера."))?;
    if url.scheme() != "https"
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::Invalid(
            "Нужен HTTPS-адрес без логина, пути и параметров.",
        ));
    }
    Ok(url)
}

impl Signal {
    pub fn new(server: &str) -> Result<Self, Error> {
        Ok(Self {
            origin: server_origin(server)?,
            http: Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .cookie_store(true)
                .connect_timeout(Duration::from_secs(8))
                .timeout(Duration::from_secs(15))
                .build()
                .map_err(|_| Error::Invalid("Не удалось создать защищённое соединение."))?,
        })
    }

    pub fn origin(&self) -> &str {
        self.origin.as_str()
    }

    fn route(&self, path: &[&str]) -> Url {
        let mut url = self.origin.clone();
        url.path_segments_mut()
            .expect("HTTPS base URL")
            .pop_if_empty()
            .extend(["api", "v2"])
            .extend(path);
        url
    }

    pub fn login(&self, login: &str, password: Zeroizing<String>) -> Result<Me, Error> {
        let request = self
            .http
            .post(self.route(&["login"]))
            .json(&serde_json::json!({"login": login, "password": password.as_str()}));
        drop(password);
        read_json(request.send().map_err(|_| Error::Network)?)
    }

    pub fn work(&self) -> Result<Work, Error> {
        read_json(
            self.http
                .get(self.route(&["me", "work"]))
                .send()
                .map_err(|_| Error::Network)?,
        )
    }

    pub fn locations(&self) -> Result<Vec<Location>, Error> {
        let context: Context = read_json(
            self.http
                .get(self.route(&["runtime", "context"]))
                .send()
                .map_err(|_| Error::Network)?,
        )?;
        Ok(context.locations)
    }

    pub fn start_shift(&self, name: &str, location: &Location) -> Result<(), Error> {
        let response = self.http.post(self.route(&["runtime", "session"]))
            .json(&serde_json::json!({"managerName": name, "settlement": location.name, "district": location.district}))
            .send().map_err(|_| Error::Network)?;
        expect_status(response, StatusCode::OK).map(drop)
    }

    pub fn close_shift(&self, id: &str) -> Result<(), Error> {
        let response = self
            .http
            .post(self.route(&["runtime", "sessions", id, "close"]))
            .send()
            .map_err(|_| Error::Network)?;
        expect_status(response, StatusCode::OK).map(drop)
    }

    pub fn logout(&self) {
        let _ = self.http.post(self.route(&["logout"])).send();
    }

    pub fn upload(
        &self,
        session: &str,
        id: Uuid,
        at: DateTime<Utc>,
        wav: Vec<u8>,
    ) -> Result<Job, Error> {
        let response = self
            .http
            .post(self.route(&["me", "work-sessions", session, "recordings"]))
            .header("Content-Type", "audio/wav")
            .header("Idempotency-Key", id.to_string())
            .query(&[("sourceOccurredAt", at.to_rfc3339())])
            .timeout(Duration::from_secs(1830))
            .body(wav)
            .send()
            .map_err(|_| Error::Network)?;
        read_json(expect_status(response, StatusCode::ACCEPTED)?)
    }

    pub fn job(&self, id: &str) -> Result<Job, Error> {
        read_json(
            self.http
                .get(self.route(&["imports", id]))
                .send()
                .map_err(|_| Error::Network)?,
        )
    }
}

fn expect_status(response: Response, expected: StatusCode) -> Result<Response, Error> {
    if response.status() == expected {
        Ok(response)
    } else {
        Err(Error::Http(response.status()))
    }
}

fn read_json<T: DeserializeOwned>(response: Response) -> Result<T, Error> {
    if !response.status().is_success() {
        return Err(Error::Http(response.status()));
    }
    let mut buffer = Vec::new();
    response
        .take(JSON_LIMIT + 1)
        .read_to_end(&mut buffer)
        .map_err(|_| Error::Network)?;
    if buffer.len() as u64 > JSON_LIMIT {
        return Err(Error::Invalid("Ответ сервера слишком большой."));
    }
    serde_json::from_slice(&buffer)
        .map_err(|_| Error::Invalid("Ответ сервера не соответствует контракту."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_and_redirect_origins_do_not_come_from_url() {
        for value in [
            "http://localhost",
            "https://u:p@signal.test",
            "https://signal.test/key",
            "https://signal.test/?next=x",
            "https://signal.test/#login",
        ] {
            assert!(server_origin(value).is_err(), "{value}");
        }
        assert_eq!(
            server_origin("https://signal.test:8443")
                .ok()
                .unwrap()
                .as_str(),
            "https://signal.test:8443/"
        );
    }

    #[test]
    fn empty_metrics_are_not_zero() {
        let wall: Work = serde_json::from_str(r#"{"workSession":null,"workDate":null,"quality":null,"lastPublishedDailySummary":null}"#).unwrap();
        assert!(wall.quality.is_none());
    }

    #[test]
    fn only_unauthorized_expires_the_session() {
        assert!(Error::Http(StatusCode::UNAUTHORIZED).session_expired());
        assert!(!Error::Http(StatusCode::FORBIDDEN).session_expired());
        assert!(!Error::Http(StatusCode::TOO_MANY_REQUESTS).session_expired());
        assert!(!Error::Network.session_expired());
    }

    #[test]
    fn request_errors_explain_what_happened() {
        for (status, message) in [
            (401, "Вход не подтверждён или сессия завершена."),
            (403, "У этой учётной записи нет доступа к операции."),
            (404, "Смена или запись недоступна."),
            (409, "Смена закрыта или запись конфликтует с уже принятой."),
            (429, "Слишком много попыток. Повторите позже."),
            (503, "Сервер отклонил запрос (HTTP 503)."),
        ] {
            assert_eq!(
                Error::Http(StatusCode::from_u16(status).unwrap()).to_string(),
                message
            );
        }
    }
}
