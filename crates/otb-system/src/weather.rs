//! The weather for the weather and rain widgets (`native/src/system/Weather.cpp`, C# WeatherService).
//!
//! Optional: nothing is sent until the settings hold a place (`WeatherPlace` with `WeatherLatitude` /
//! `WeatherLongitude`) or `WeatherAutoLocation` (Windows' location service, subject to the user's privacy setting, held
//! only for the request). Requests carry only those rounded coordinates, run only while a weather widget is shown
//! (`request`), and are spaced at least 30 minutes apart (10 after a failure, 5 when no position was found). The Weather
//! Channel needs the user's own key; with one it is asked first, else (or when it fails) Open-Meteo answers. Neither the
//! key nor the position is ever logged.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use otb_winrt::{GeolocatorBackend, GeolocatorError, WinRtGeolocatorBackend};
use serde_json::Value;

/// A report as the tiles show it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WeatherReport {
    pub temperature: f64,
    pub code: i32,
    pub rain_percent: i32,
    pub day: bool,
    pub summary: String,
}

#[derive(Debug, Clone, Default)]
struct Settings {
    place: String,
    key: String,
    latitude: f64,
    longitude: f64,
    auto_location: bool,
}

fn read_settings() -> Settings {
    let file = otb_storage::DataStore::from_env().load_value("settings.json").ok().flatten().unwrap_or(Value::Null);
    let text = |name: &str| file.get(name).and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
    let number = |name: &str| file.get(name).and_then(Value::as_f64).unwrap_or(0.0);
    Settings {
        place: text("WeatherPlace"),
        key: text("WeatherChannelKey"),
        latitude: number("WeatherLatitude"),
        longitude: number("WeatherLongitude"),
        auto_location: file.get("WeatherAutoLocation").and_then(Value::as_bool).unwrap_or(false),
    }
}

#[derive(Default)]
struct State {
    report: Option<WeatherReport>,
    problem: String,
    busy: bool,
    next_at: Option<Instant>,
    /// The located place's name (reverse geocoded once per place) and where it was named.
    located_name: String,
    named_at: Option<(f64, f64)>,
}

/// The weather, shared by the widgets that show it.
#[derive(Clone, Default)]
pub struct Weather {
    state: Arc<Mutex<State>>,
}

impl Weather {
    fn with<R>(&self, body: impl FnOnce(&mut State) -> R) -> R {
        body(&mut self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    /// A place or the automatic location is set.
    pub fn configured() -> bool {
        let settings = read_settings();
        settings.auto_location || !settings.place.is_empty()
    }

    /// The place shown under the report: the set place, or the located one ("현재 위치" until it is named).
    pub fn place_name(&self) -> String {
        let settings = read_settings();
        if !settings.auto_location {
            return settings.place;
        }
        self.with(|s| if s.located_name.is_empty() { otb_i18n::t("현재 위치") } else { s.located_name.clone() })
    }

    pub fn current(&self) -> Option<WeatherReport> {
        self.with(|s| s.report.clone())
    }

    pub fn problem(&self) -> String {
        self.with(|s| s.problem.clone())
    }

    /// Forgets the report, so the next request asks again (the settings changed).
    pub fn reset(&self) {
        self.with(|s| {
            s.report = None;
            s.problem.clear();
            s.next_at = None;
        });
    }

    /// Asks for a report on a worker when one is due; `done` runs there when it is in (or failed). Called only while a
    /// weather or rain tile is shown (as the C++ asked from the tile's drawing): no tile, no location read, no request.
    pub fn request(&self, done: impl FnOnce() + Send + 'static) {
        let due = self.with(|s| {
            if s.busy || s.next_at.is_some_and(|at| Instant::now() < at) || !Self::configured() {
                return false;
            }
            s.busy = true;
            s.next_at = Some(Instant::now() + Duration::from_secs(30 * 60));
            true
        });
        if !due {
            return;
        }
        let me = self.clone();
        let spawned = std::thread::Builder::new().name("weather".into()).spawn(move || {
            me.fetch();
            me.with(|s| s.busy = false);
            done();
        });
        if spawned.is_err() {
            self.with(|s| s.busy = false);
        }
    }

    fn fetch(&self) {
        let settings = read_settings();
        let (mut latitude, mut longitude) = (settings.latitude, settings.longitude);
        if settings.auto_location {
            match WinRtGeolocatorBackend.current_position() {
                Ok(p) => {
                    latitude = (p.latitude * 100.0).round() / 100.0;
                    longitude = (p.longitude * 100.0).round() / 100.0;
                }
                Err(e) => {
                    let text = if e == GeolocatorError::Denied { "Windows 설정에서 위치 권한을 켜 주세요" } else { "현재 위치를 찾지 못했습니다" };
                    self.with(|s| {
                        s.problem = otb_i18n::t(text);
                        s.next_at = Some(Instant::now() + Duration::from_secs(5 * 60));
                    });
                    return;
                }
            }
            self.name_place(latitude, longitude);
        }
        self.with(|s| s.problem.clear());
        let now = local_minutes_now();
        let mut report = None;
        if !settings.key.is_empty() {
            let query = format!("?geocode={},{}&format=json&units=m&language=ko-KR&apiKey={}", number(latitude, 2), number(longitude, 2), escape(&settings.key));
            let current = download("api.weather.com", &format!("/v3/wx/observations/current{query}"));
            let hourly = current.as_ref().and_then(|_| download("api.weather.com", &format!("/v3/wx/forecast/hourly/2day{query}")));
            report = current.zip(hourly).and_then(|(c, h)| parse_weather_channel(&c, &h, now));
            if report.is_none() {
                // Only that it failed: the request holds the key.
                tracing::info!(target: "weather", "weather channel failed");
            }
        }
        if report.is_none() {
            let path = format!(
                "/v1/forecast?latitude={}&longitude={}&current=temperature_2m,weather_code,is_day&hourly=precipitation_probability&forecast_days=2&timezone=auto",
                number(latitude, 3),
                number(longitude, 3)
            );
            report = download("api.open-meteo.com", &path).and_then(|body| parse_open_meteo(&body, now));
        }
        self.with(|s| match report {
            Some(r) => s.report = Some(r),
            None => {
                s.next_at = Some(Instant::now() + Duration::from_secs(10 * 60));
                tracing::info!(target: "weather", "no report");
            }
        });
    }

    /// Names the located coordinates once per place (BigDataCloud's free client lookup, rounded coordinates only).
    fn name_place(&self, latitude: f64, longitude: f64) {
        let moved = self.with(|s| s.located_name.is_empty() || s.named_at.is_none_or(|(a, b)| (latitude - a).abs() > 0.005 || (longitude - b).abs() > 0.005));
        if !moved {
            return;
        }
        let path = format!("/data/reverse-geocode-client?latitude={}&longitude={}&localityLanguage=ko", number(latitude, 2), number(longitude, 2));
        let Some(place) = download("api.bigdatacloud.net", &path).and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { return };
        let text = |name: &str| place.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
        let (locality, city, region) = (text("locality"), text("city"), text("principalSubdivision"));
        let name = if !locality.is_empty() && !city.is_empty() && locality != city {
            format!("{locality}, {city}")
        } else if !city.is_empty() {
            city
        } else if !locality.is_empty() {
            locality
        } else {
            region
        };
        if !name.is_empty() {
            self.with(|s| {
                s.located_name = name;
                s.named_at = Some((latitude, longitude));
            });
        }
    }

    /// `WeatherService.SetPlace`: Open-Meteo's place search (blocking; call on a worker): the name found and where.
    pub fn find_place(name: &str) -> Option<(String, f64, f64)> {
        let body = download("geocoding-api.open-meteo.com", &format!("/v1/search?count=1&language=ko&name={}", escape(name)))?;
        let json: Value = serde_json::from_slice(&body).ok()?;
        let first = json.get("results")?.as_array()?.first()?;
        let found = first.get("name")?.as_str()?.to_owned();
        let latitude = first.get("latitude").and_then(Value::as_f64).unwrap_or(1000.0);
        let longitude = first.get("longitude").and_then(Value::as_f64).unwrap_or(1000.0);
        (!found.is_empty() && latitude <= 90.0 && longitude <= 360.0).then_some((found, latitude, longitude))
    }
}

/// The most an answer may hold; a longer one counts as a failure.
const MAX_BODY: usize = 1024 * 1024;

/// HTTPS GET to one of the fixed hosts above (TLS only, never redirected from HTTPS to HTTP) with a 10 s limit (C#
/// Download); `None` unless the answer is 200 and within `MAX_BODY`. A failure is never logged with its path (it may
/// hold the key).
pub fn download(host: &str, path: &str) -> Option<Vec<u8>> {
    download_with(host, path, MAX_BODY, &mut |_, _| {})
}

/// The same up to `limit` bytes, telling `progress` (received, Content-Length or 0) after each piece (the update's
/// setup program).
pub fn download_with(host: &str, path: &str, limit: usize, progress: &mut dyn FnMut(usize, usize)) -> Option<Vec<u8>> {
    use windows::Win32::Networking::WinHttp::*;
    use windows::core::{HSTRING, w};
    struct Handle(*mut core::ffi::c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: a handle WinHTTP gave, closed once.
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
    let open = |h: *mut core::ffi::c_void| (!h.is_null()).then_some(Handle(h));
    // SAFETY: WinHTTP calls on handles that live until the end of this function; reads stay within the buffer.
    unsafe {
        let session = open(WinHttpOpen(w!("One TaskBar"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, None, None, 0))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 10_000, 10_000).ok()?;
        let policy = crate::software_update::REDIRECT_POLICY;
        WinHttpSetOption(Some(session.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&policy.to_ne_bytes())).ok()?;
        let connection = open(WinHttpConnect(session.0, &HSTRING::from(host), INTERNET_DEFAULT_HTTPS_PORT, 0))?;
        let request = open(WinHttpOpenRequest(connection.0, w!("GET"), &HSTRING::from(path), None, None, std::ptr::null(), WINHTTP_FLAG_SECURE))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0).ok()?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).ok()?;
        let (mut code, mut size) = (0u32, 4u32);
        WinHttpQueryHeaders(request.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, None, Some((&raw mut code).cast()), &mut size, std::ptr::null_mut()).ok()?;
        if code != 200 {
            return None;
        }
        let (mut total, mut size) = (0u32, 4u32);
        let _ = WinHttpQueryHeaders(request.0, WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER, None, Some((&raw mut total).cast()), &mut size, std::ptr::null_mut());
        let mut body = Vec::new();
        loop {
            let mut available = 0u32;
            if WinHttpQueryDataAvailable(request.0, &mut available).is_err() || available == 0 {
                break;
            }
            if body.len() + available as usize > limit {
                return None;
            }
            let mut chunk = vec![0u8; available as usize];
            let mut read = 0u32;
            if WinHttpReadData(request.0, chunk.as_mut_ptr().cast(), available, &mut read).is_err() || read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read as usize]);
            progress(body.len(), total as usize);
        }
        Some(body)
    }
}

/// `value` with up to `decimals` places, trimmed like .NET's "0.###".
fn number(value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text }
}

/// Percent-encodes everything but the unreserved characters.
fn escape(text: &str) -> String {
    text.bytes().map(|c| if c.is_ascii_alphanumeric() || b"-_.~".contains(&c) { char::from(c).to_string() } else { format!("%{c:02X}") }).collect()
}

/// Days since 1970-01-01 of a civil date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Minutes for "yyyy-MM-ddTHH:mm" (local, any suffix ignored), or `None`.
fn minutes(text: &str) -> Option<i64> {
    let field = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let (y, mo, d, h, mi) = (field(0..4)?, field(5..7)?, field(8..10)?, field(11..13)?, field(14..16)?);
    Some(days_from_civil(y, mo, d) * 1440 + h * 60 + mi)
}

fn local_minutes_now() -> i64 {
    // SAFETY: a plain clock read.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    days_from_civil(i64::from(t.wYear), i64::from(t.wMonth), i64::from(t.wDay)) * 1440 + i64::from(t.wHour) * 60 + i64::from(t.wMinute)
}

fn wet(code: i32) -> bool {
    (51..=67).contains(&code) || (80..=82).contains(&code) || code >= 95
}

/// The WMO code's words.
pub fn describe(code: i32) -> String {
    let text = match code {
        0 => "맑음",
        1 | 2 => "대체로 맑음",
        3 => "흐림",
        45 | 48 => "안개",
        51..=57 => "이슬비",
        61..=67 => "비",
        71..=77 | 85 | 86 => "눈",
        80..=82 => "소나기",
        95.. => "뇌우",
        _ => "날씨 정보",
    };
    otb_i18n::t(text)
}

/// The Weather Channel's icon as a WMO code.
fn code_from_icon(icon: i32) -> i32 {
    match icon {
        ..=4 | 37 | 38 | 47 => 95,
        13..=16 | 41..=43 | 46 => 71,
        5..=12 | 17 | 18 | 35 | 39 | 40 | 45 => 61,
        19..=22 => 45,
        23..=28 => 3,
        29 | 30 => 2,
        _ => 0,
    }
}

/// The hourly (time, chance) pairs from `now` on (an hour that has begun counts).
fn upcoming<'a>(times: &'a [Value], chances: &'a [Value], now: i64) -> impl Iterator<Item = (&'a str, i32)> + 'a {
    times.iter().zip(chances).filter_map(move |(t, c)| {
        let text = t.as_str()?;
        let at = minutes(text)?;
        let chance = c.as_f64()? as i32;
        (at + 60 > now).then_some((text, chance))
    })
}

fn parse_weather_channel(current: &[u8], hourly: &[u8], now: i64) -> Option<WeatherReport> {
    let current: Value = serde_json::from_slice(current).ok()?;
    let hourly: Value = serde_json::from_slice(hourly).ok()?;
    let code = code_from_icon(current.get("iconCode").and_then(Value::as_f64).unwrap_or(0.0) as i32);
    let list = |name: &str| hourly.get(name).and_then(Value::as_array).cloned().unwrap_or_default();
    let (times, chances) = (list("validTimeLocal"), list("precipChance"));
    let summary = current.get("wxPhraseLong").and_then(Value::as_str).unwrap_or_default();
    Some(WeatherReport {
        temperature: current.get("temperature")?.as_f64()?,
        code,
        day: current.get("dayOrNight").and_then(Value::as_str) != Some("N"),
        rain_percent: upcoming(&times, &chances, now).take(6).map(|(_, c)| c).max().unwrap_or(0),
        summary: if summary.is_empty() { describe(code) } else { summary.to_owned() },
    })
}

/// Open-Meteo's answer (current + hourly precipitation chances) as C# `WeatherService.Parse`; `now` in local minutes.
fn parse_open_meteo(body: &[u8], now: i64) -> Option<WeatherReport> {
    let root: Value = serde_json::from_slice(body).ok()?;
    let present = root.get("current")?;
    let code = present.get("weather_code").and_then(Value::as_f64).unwrap_or(0.0) as i32;
    let list = |name: &str| root.get("hourly").and_then(|h| h.get(name)).and_then(Value::as_array).cloned().unwrap_or_default();
    let (times, chances) = (list("time"), list("precipitation_probability"));
    let next: Vec<(&str, i32)> = upcoming(&times, &chances, now).take(12).collect();
    let rain_percent = next.iter().take(6).map(|&(_, c)| c).max().unwrap_or(0);
    let rain_at = next.iter().find(|&&(_, c)| c >= 50).map(|&(text, _)| {
        let hour: u32 = text.get(11..13).and_then(|h| h.parse().ok()).unwrap_or(0);
        let minute: u32 = text.get(14..16).and_then(|m| m.parse().ok()).unwrap_or(0);
        let shown = if hour.is_multiple_of(12) { 12 } else { hour % 12 };
        format!("{} {shown}:{minute:02}", if hour < 12 { "오전" } else { "오후" })
    });
    Some(WeatherReport {
        temperature: present.get("temperature_2m")?.as_f64()?,
        code,
        day: present.get("is_day").and_then(Value::as_f64).unwrap_or(1.0) != 0.0,
        rain_percent,
        summary: match rain_at {
            Some(at) if !wet(code) => otb_i18n::t(&format!("{at} 이후에 비가 내릴 가능성이 있습니다")),
            _ => describe(code),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_escapes_read_as_dot_net() {
        assert_eq!(number(37.50, 2), "37.5");
        assert_eq!(number(127.0, 3), "127");
        assert_eq!(number(-0.125, 3), "-0.125");
        assert_eq!(escape("a b/서"), "a%20b%2F%EC%84%9C");
    }

    #[test]
    fn open_meteo_reports_the_coming_rain() {
        let now = minutes("2026-12-11T09:30").unwrap();
        let body = br#"{"current":{"temperature_2m":3.4,"weather_code":2,"is_day":1},
            "hourly":{"time":["2026-12-11T08:00","2026-12-11T09:00","2026-12-11T10:00","2026-12-11T13:00"],
            "precipitation_probability":[90,10,30,60]}}"#;
        let report = parse_open_meteo(body, now).unwrap();
        assert_eq!(report.rain_percent, 60);
        assert!(report.day);
        assert!(report.summary.contains("1:00"), "{}", report.summary);
        assert!(parse_open_meteo(b"{}", now).is_none());
    }

    #[test]
    fn weather_channel_icons_map_to_wmo() {
        assert_eq!(code_from_icon(4), 95);
        assert_eq!(code_from_icon(14), 71);
        assert_eq!(code_from_icon(11), 61);
        assert_eq!(code_from_icon(26), 3);
        assert_eq!(code_from_icon(32), 0);
        assert_eq!(minutes("1970-01-02T00:01"), Some(1441));
    }
}
