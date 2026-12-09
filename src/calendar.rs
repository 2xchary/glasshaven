//! Calendars connected by their private iCal feed link (Google Calendar,
//! Canvas, or any other .ics link). Each feed is fetched every so often and
//! turned into a list of upcoming events for the Calendar card.
//!
//! Feed links work like passwords: they live only in
//! %APPDATA%\Homebase\config.json and are never printed or logged.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime;

use crate::http;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Google,
    Canvas,
    #[serde(other)]
    Other,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Google => "Google Calendar",
            Source::Canvas => "Canvas",
            Source::Other => "Calendar",
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct CalendarLink {
    pub source: Source,
    pub url: String,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Event {
    pub source: Source,
    pub title: String,
    /// Local time, in minutes since 1970-01-01 00:00.
    pub start: i64,
    pub all_day: bool,
    /// Where clicking it goes (always http/https).
    pub link: Option<String>,
    /// Which connected calendar (index into the config's list) it came from.
    pub feed: usize,
}

#[derive(Default)]
pub struct CalState {
    /// Sorted by start.
    pub events: Vec<Event>,
    /// Indexes (into the config's calendar list) of feeds that could not be read.
    pub failed: Vec<usize>,
    pub loaded: bool,
}

/// Biggest feed accepted. Google feeds hold every past event, so they get big.
const MAX_FEED: usize = 40_000_000;

// ---------- Links ----------

/// Cleans up a pasted link: trims it, turns webcal:// into https://.
/// None if it is not a web link.
pub fn clean_link(text: &str) -> Option<String> {
    let t = text.trim().trim_matches(|c| c == '"' || c == '\'' || c == '<' || c == '>');
    if t.len() > 2000 || t.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    let rest = ["https://", "http://", "webcal://", "webcals://"]
        .iter()
        .find(|p| lower.starts_with(*p))
        .map(|p| &t[p.len()..])?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() || !host.contains('.') {
        return None;
    }
    Some(format!("https://{rest}"))
}

/// Which service a feed link belongs to.
pub fn detect(url: &str) -> Source {
    let lower = url.to_ascii_lowercase();
    let host = lower.trim_start_matches("https://").split(['/', '?']).next().unwrap_or("");
    if host.ends_with("google.com") {
        Source::Google
    } else if host.ends_with("instructure.com") || lower.contains("/feeds/calendars/") {
        Source::Canvas
    } else {
        Source::Other
    }
}

/// Only web links are ever opened: feed text is written by others.
pub fn safe_link(s: &str) -> Option<String> {
    let s = s.trim();
    let lower = s.to_ascii_lowercase();
    if (lower.starts_with("https://") || lower.starts_with("http://")) && !s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        Some(s.to_string())
    } else {
        None
    }
}

/// Text on the clipboard, if any.
pub fn clipboard_text() -> Option<String> {
    use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        OpenClipboard(HWND::default()).ok()?;
        let text = (|| {
            let h: HANDLE = GetClipboardData(CF_UNICODETEXT).ok()?;
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if p.is_null() {
                return None;
            }
            let max = GlobalSize(g) / 2;
            let mut len = 0;
            while len < max && *p.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
            let _ = GlobalUnlock(g);
            Some(s)
        })();
        let _ = CloseClipboard();
        text
    }
}

/// Why a pasted link is not a calendar feed, if it clearly isn't one.
pub fn not_a_feed(url: &str) -> Option<&'static str> {
    let lower = url.to_ascii_lowercase();
    let path = lower.trim_start_matches("https://").split_once('/').map_or("", |p| p.1);
    if path.contains(".ics") || path.contains("ical") || path.contains("/feeds/calendars/") {
        return None;
    }
    Some(match detect(url) {
        Source::Google => "That's not the feed link. Copy the Secret address in iCal format.",
        Source::Canvas => "That's not the feed link. Use Calendar Feed in Canvas.",
        Source::Other => "That doesn't look like a calendar feed (.ics) link.",
    })
}

/// A hint for a feed that could not be read, when the reason is a common one.
pub fn failure_hint(url: &str) -> Option<&'static str> {
    (detect(url) == Source::Google && url.contains("/public/"))
        .then_some("Google: use the Secret address, not the public one.")
}

fn host_of(url: &str) -> &str {
    url.trim_start_matches("https://").split(['/', '?', '#']).next().unwrap_or("")
}

// ---------- Dates ----------

/// Days since 1970-01-01 for a calendar date.
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// (year, month, day) for a day number from days_from_civil.
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 0 = Sunday … 6 = Saturday.
pub fn weekday(day: i64) -> i64 {
    (day + 4).rem_euclid(7)
}

fn days_in_month(y: i64, m: i64) -> i64 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    days_from_civil(ny, nm, 1) - days_from_civil(y, m, 1)
}

/// Local minutes since 1970 for a SYSTEMTIME.
pub fn minutes_of(t: &SYSTEMTIME) -> i64 {
    days_from_civil(t.wYear as i64, t.wMonth as i64, t.wDay as i64) * 1440 + t.wHour as i64 * 60 + t.wMinute as i64
}

fn utc_to_local(y: i64, m: i64, d: i64, h: i64, mi: i64) -> Option<i64> {
    let utc = SYSTEMTIME {
        wYear: y as u16,
        wMonth: m as u16,
        wDay: d as u16,
        wHour: h as u16,
        wMinute: mi as u16,
        wDayOfWeek: weekday(days_from_civil(y, m, d)) as u16,
        ..Default::default()
    };
    let mut local = SYSTEMTIME::default();
    unsafe { SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()? };
    Some(minutes_of(&local))
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct When {
    min: i64,
    all_day: bool,
}

/// "20261208", "20261208T150000" or "20261208T150000Z". Times with a TZID are
/// taken as local time (feeds people use are almost always in their own zone).
fn parse_when(value: &str, params: &str) -> Option<When> {
    let v = value.trim();
    let num = |a: usize, b: usize| v.get(a..b).and_then(|s| s.parse::<i64>().ok());
    let (y, m, d) = (num(0, 4)?, num(4, 6)?, num(6, 8)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let date_only = v.len() == 8 || params.to_ascii_uppercase().contains("VALUE=DATE") && !v.contains('T');
    if date_only {
        return Some(When { min: days_from_civil(y, m, d) * 1440, all_day: true });
    }
    if v.as_bytes().get(8) != Some(&b'T') {
        return None;
    }
    let (h, mi) = (num(9, 11)?, num(11, 13)?);
    if v.ends_with('Z') || v.ends_with('z') {
        return Some(When { min: utc_to_local(y, m, d, h, mi)?, all_day: false });
    }
    Some(When { min: days_from_civil(y, m, d) * 1440 + h * 60 + mi, all_day: false })
}

// ---------- Parsing ----------

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') | Some('N') => out.push(' '),
                Some(x) => out.push(x),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Splits "NAME;PARAM=x:value" into (NAME, params, value), minding quoted params.
fn split_line(line: &str) -> Option<(String, &str, &str)> {
    let mut quoted = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => {
                let head = &line[..i];
                let (name, params) = head.split_once(';').unwrap_or((head, ""));
                return Some((name.trim().to_ascii_uppercase(), params, &line[i + 1..]));
            }
            _ => {}
        }
    }
    None
}

#[derive(Default)]
struct RawEvent {
    uid: String,
    title: String,
    start: Option<When>,
    url: Option<String>,
    rrule: Option<String>,
    exdates: Vec<i64>,
    recurrence_id: Option<i64>,
    cancelled: bool,
}

fn raw_events(text: &str) -> Vec<RawEvent> {
    // Unfold: a line starting with a space or tab continues the one before.
    let mut lines: Vec<String> = Vec::new();
    for l in text.split('\n') {
        let l = l.strip_suffix('\r').unwrap_or(l);
        if (l.starts_with(' ') || l.starts_with('\t')) && !lines.is_empty() {
            lines.last_mut().unwrap().push_str(&l[1..]);
        } else {
            lines.push(l.to_string());
        }
    }
    let mut out = Vec::new();
    let mut cur: Option<RawEvent> = None;
    let mut depth = 0; // nested blocks inside an event (alarms)
    for line in &lines {
        let Some((name, params, value)) = split_line(line) else { continue };
        match (name.as_str(), value.trim().to_ascii_uppercase().as_str()) {
            ("BEGIN", "VEVENT") => {
                cur = Some(RawEvent::default());
                depth = 0;
                continue;
            }
            ("END", "VEVENT") => {
                if let Some(e) = cur.take() {
                    out.push(e);
                }
                continue;
            }
            ("BEGIN", _) if cur.is_some() => depth += 1,
            ("END", _) if cur.is_some() => depth -= 1,
            _ => {}
        }
        let Some(e) = cur.as_mut() else { continue };
        if depth > 0 {
            continue;
        }
        match name.as_str() {
            "UID" => e.uid = value.trim().to_string(),
            "SUMMARY" => e.title = unescape(value).trim().to_string(),
            "DTSTART" => e.start = parse_when(value, params),
            "URL" => e.url = safe_link(&unescape(value)),
            "RRULE" => e.rrule = Some(value.trim().to_string()),
            "EXDATE" => e.exdates.extend(value.split(',').filter_map(|v| parse_when(v, params)).map(|w| w.min)),
            "RECURRENCE-ID" => e.recurrence_id = parse_when(value, params).map(|w| w.min),
            "STATUS" => e.cancelled = value.trim().eq_ignore_ascii_case("CANCELLED"),
            _ => {}
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

struct Rule {
    freq: Freq,
    interval: i64,
    count: Option<i64>,
    until: Option<i64>,
    /// (which one in the month, 0 = every; weekday 0 = Sunday)
    byday: Vec<(i64, i64)>,
    bymonthday: Vec<i64>,
}

fn parse_rule(s: &str) -> Option<Rule> {
    let mut r = Rule { freq: Freq::Daily, interval: 1, count: None, until: None, byday: Vec::new(), bymonthday: Vec::new() };
    let mut freq = None;
    for part in s.split(';') {
        let (k, v) = part.split_once('=')?;
        match k.trim().to_ascii_uppercase().as_str() {
            "FREQ" => {
                freq = Some(match v.trim().to_ascii_uppercase().as_str() {
                    "DAILY" => Freq::Daily,
                    "WEEKLY" => Freq::Weekly,
                    "MONTHLY" => Freq::Monthly,
                    "YEARLY" => Freq::Yearly,
                    _ => return None, // hourly and finer: not shown
                })
            }
            "INTERVAL" => r.interval = v.trim().parse().ok().filter(|n: &i64| *n > 0)?,
            "COUNT" => r.count = v.trim().parse().ok(),
            "UNTIL" => {
                let w = parse_when(v, "")?;
                r.until = Some(if w.all_day { w.min + 1439 } else { w.min });
            }
            "BYDAY" => {
                for d in v.split(',') {
                    let d = d.trim().to_ascii_uppercase();
                    if d.len() < 2 {
                        return None;
                    }
                    let (n, wd) = d.split_at(d.len() - 2);
                    let wd = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"].iter().position(|x| *x == wd)? as i64;
                    let n = if n.is_empty() { 0 } else { n.trim_start_matches('+').parse().ok()? };
                    r.byday.push((n, wd));
                }
            }
            "BYMONTHDAY" => {
                for d in v.split(',') {
                    r.bymonthday.push(d.trim().parse().ok()?);
                }
            }
            "BYSETPOS" | "BYHOUR" | "BYMINUTE" | "BYSECOND" | "BYYEARDAY" | "BYWEEKNO" => return None,
            _ => {}
        }
    }
    r.freq = freq?;
    Some(r)
}

/// Days of one month a monthly rule lands on, in order.
fn month_days(r: &Rule, y: i64, m: i64, start_day_of_month: i64) -> Vec<i64> {
    let first = days_from_civil(y, m, 1);
    let len = days_in_month(y, m);
    let mut days = Vec::new();
    if !r.byday.is_empty() {
        for &(n, wd) in &r.byday {
            let matching: Vec<i64> = (0..len).map(|i| first + i).filter(|d| weekday(*d) == wd).collect();
            match n {
                0 => days.extend(matching),
                n if n > 0 => days.extend(matching.get(n as usize - 1)),
                n => days.extend(matching.len().checked_sub((-n) as usize).and_then(|i| matching.get(i))),
            }
        }
    } else if !r.bymonthday.is_empty() {
        for &md in &r.bymonthday {
            let d = if md > 0 { md } else { len + md + 1 };
            if (1..=len).contains(&d) {
                days.push(first + d - 1);
            }
        }
    } else if start_day_of_month <= len {
        days.push(first + start_day_of_month - 1);
    }
    days.sort();
    days.dedup();
    days
}

/// Every start of a repeating event, in order, up to `to` (local minutes).
fn occurrences(start: When, r: &Rule, to: i64) -> Vec<i64> {
    let start_day = start.min.div_euclid(1440);
    let tod = start.min.rem_euclid(1440);
    let end = r.until.map_or(to, |u| u.min(to));
    let mut out = Vec::new();
    let mut counted = 0i64;
    let mut emit = |m: i64, out: &mut Vec<i64>| -> bool {
        if m < start.min {
            return true;
        }
        if m > end || r.count.is_some_and(|c| counted >= c) {
            return false;
        }
        counted += 1;
        out.push(m);
        true
    };
    let (sy, sm, sd) = civil_from_days(start_day);
    for k in 0..200_000i64 {
        let step = k * r.interval;
        let days: Vec<i64> = match r.freq {
            Freq::Daily => vec![start_day + step],
            Freq::Weekly => {
                let monday = start_day - (weekday(start_day) + 6) % 7 + step * 7;
                let mut wds: Vec<i64> = if r.byday.is_empty() { vec![weekday(start_day)] } else { r.byday.iter().map(|b| b.1).collect() };
                wds.sort_by_key(|wd| (wd + 6) % 7);
                wds.into_iter().map(|wd| monday + (wd + 6) % 7).collect()
            }
            Freq::Monthly => {
                let mi = sm - 1 + step;
                month_days(r, sy + mi.div_euclid(12), mi.rem_euclid(12) + 1, sd)
            }
            Freq::Yearly => {
                let y = sy + step;
                if sd <= days_in_month(y, sm) { vec![days_from_civil(y, sm, sd)] } else { vec![] }
            }
        };
        // Stop once a whole period starts past the end.
        let period_start = match r.freq {
            Freq::Daily => start_day + step,
            Freq::Weekly => start_day - (weekday(start_day) + 6) % 7 + step * 7,
            Freq::Monthly => {
                let mi = sm - 1 + step;
                days_from_civil(sy + mi.div_euclid(12), mi.rem_euclid(12) + 1, 1)
            }
            Freq::Yearly => days_from_civil(sy + step, 1, 1),
        };
        if period_start * 1440 > end {
            break;
        }
        for d in days {
            if !emit(d * 1440 + tod, &mut out) {
                return out;
            }
        }
    }
    out
}

/// Turns a feed into events that start between `from` and `to` (local minutes).
pub fn parse(text: &str, source: Source, feed_url: &str, from: i64, to: i64) -> Vec<Event> {
    let raws = raw_events(text);
    // Single changed or cancelled meetings of a repeating event.
    let moved: HashSet<(String, i64)> =
        raws.iter().filter_map(|e| e.recurrence_id.map(|r| (e.uid.clone(), r))).collect();
    let mut out = Vec::new();
    for e in &raws {
        let Some(start) = e.start else { continue };
        if e.cancelled {
            continue;
        }
        let starts: Vec<i64> = match (&e.rrule, e.recurrence_id) {
            (Some(rule), None) => match parse_rule(rule) {
                Some(r) => occurrences(start, &r, to)
                    .into_iter()
                    .filter(|m| !e.exdates.contains(m) && !moved.contains(&(e.uid.clone(), *m)))
                    .collect(),
                None => vec![start.min],
            },
            _ => vec![start.min],
        };
        for m in starts.into_iter().filter(|m| (from..=to).contains(m)) {
            out.push(Event {
                source,
                title: if e.title.is_empty() { "(No title)".into() } else { e.title.clone() },
                start: m,
                all_day: start.all_day,
                link: e.url.clone().or_else(|| fallback_link(source, feed_url, m)),
                feed: 0,
            });
        }
    }
    out
}

/// Where an event without its own link opens.
fn fallback_link(source: Source, feed_url: &str, start: i64) -> Option<String> {
    match source {
        Source::Google => {
            let (y, m, d) = civil_from_days(start.div_euclid(1440));
            Some(format!("https://calendar.google.com/calendar/r/day/{y}/{m}/{d}"))
        }
        Source::Canvas => Some(format!("https://{}/calendar", host_of(feed_url))),
        Source::Other => None,
    }
}

/// Fetches every connected feed (slow: run it on a thread).
pub fn fetch_all(links: &[CalendarLink], now: &SYSTEMTIME) -> CalState {
    let today = days_from_civil(now.wYear as i64, now.wMonth as i64, now.wDay as i64);
    let month_start = days_from_civil(now.wYear as i64, now.wMonth as i64, 1);
    let from = month_start.min(today - 1) * 1440;
    let to = (today + 45) * 1440;
    let mut state = CalState { loaded: true, ..Default::default() };
    for (i, link) in links.iter().enumerate() {
        match http::get_url(&link.url, MAX_FEED).filter(|b| b.contains("BEGIN:VCALENDAR")) {
            Some(body) => state.events.extend(parse(&body, link.source, &link.url, from, to).into_iter().map(|e| Event { feed: i, ..e })),
            None => state.failed.push(i),
        }
    }
    state.events.sort_by(|a, b| (a.start, !a.all_day, &a.title).cmp(&(b.start, !b.all_day, &b.title)));
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(y: i64, m: i64, d: i64) -> i64 {
        days_from_civil(y, m, d)
    }

    #[test]
    fn dates_round_trip() {
        assert_eq!(day(1970, 1, 1), 0);
        assert_eq!(weekday(day(2026, 12, 8)), 2); // a Tuesday
        for z in [-1000, 0, 365, 20000, 20795] {
            let (y, m, d) = civil_from_days(z);
            assert_eq!(day(y, m, d), z);
        }
    }

    #[test]
    fn links() {
        assert_eq!(clean_link(" webcal://example.instructure.com/feeds/calendars/user_x.ics ").as_deref(),
            Some("https://example.instructure.com/feeds/calendars/user_x.ics"));
        assert_eq!(clean_link("not a link"), None);
        assert_eq!(clean_link("javascript:alert(1)"), None);
        assert_eq!(detect("https://calendar.google.com/calendar/ical/a/private-b/basic.ics"), Source::Google);
        assert_eq!(detect("https://school.example.edu/feeds/calendars/user_1.ics"), Source::Canvas);
        assert_eq!(safe_link("file:///C:/Windows/system32/calc.exe"), None);
        assert_eq!(safe_link("https://example.com/a").as_deref(), Some("https://example.com/a"));
        assert!(not_a_feed("https://calendar.google.com/calendar/r/settings").is_some());
        assert!(not_a_feed("https://calendar.google.com/calendar/ical/a%40gmail.com/private-x/basic.ics").is_none());
        assert!(not_a_feed("https://school.example.edu/feeds/calendars/user_abc.ics").is_none());
        assert!(not_a_feed("https://school.instructure.com/calendar").is_some());
    }

    const FEED: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\n\
BEGIN:VEVENT\r\nUID:a\r\nDTSTART;VALUE=DATE:20261210\r\nSUMMARY:Essay\\, part 2 [ENG\r\n 101]\r\n\
URL;VALUE=URI:https://example.instructure.com/courses/1/assignments/2\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:b\r\nDTSTART;TZID=\"America/New_York\":20261201T090000\r\n\
RRULE:FREQ=WEEKLY;BYDAY=TU,TH;UNTIL=20261231T235959Z\r\nEXDATE;TZID=America/New_York:20261210T090000\r\n\
SUMMARY:Lecture\r\nBEGIN:VALARM\r\nSUMMARY:not this\r\nEND:VALARM\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:b\r\nRECURRENCE-ID;TZID=America/New_York:20261215T090000\r\n\
DTSTART;TZID=America/New_York:20261215T130000\r\nSUMMARY:Lecture (moved)\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:c\r\nDTSTART:20261212T100000\r\nSTATUS:CANCELLED\r\nSUMMARY:Gone\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:d\r\nDTSTART:20260105T080000\r\nRRULE:FREQ=MONTHLY;BYDAY=2TU;COUNT=12\r\nSUMMARY:Club\r\nEND:VEVENT\r\n\
END:VCALENDAR\r\n";

    #[test]
    fn parses_a_feed() {
        let from = day(2026, 12, 1) * 1440;
        let to = day(2027, 1, 1) * 1440;
        let mut ev = parse(FEED, Source::Canvas, "https://example.instructure.com/feeds/calendars/u.ics", from, to);
        ev.sort_by_key(|e| e.start);
        let names: Vec<(String, i64)> = ev.iter().map(|e| (e.title.clone(), e.start / 1440 - day(2026, 12, 0))).collect();
        let essay = ev.iter().find(|e| e.title == "Essay, part 2 [ENG101]").expect("essay");
        assert!(essay.all_day);
        assert_eq!(essay.link.as_deref(), Some("https://example.instructure.com/courses/1/assignments/2"));
        let lectures: Vec<i64> = names.iter().filter(|n| n.0 == "Lecture").map(|n| n.1).collect();
        // Tue/Thu in December, minus the 10th (EXDATE) and the 15th (moved).
        assert_eq!(lectures, vec![1, 3, 8, 17, 22, 24, 29, 31]);
        assert!(names.contains(&("Lecture (moved)".into(), 15)));
        assert!(!names.iter().any(|n| n.0 == "Gone" || n.0 == "not this"));
        // Second Tuesday of December 2026 is the 8th.
        let club: Vec<i64> = names.iter().filter(|n| n.0 == "Club").map(|n| n.1).collect();
        assert_eq!(club, vec![8]);
        let lecture = ev.iter().find(|e| e.title == "Lecture").unwrap();
        assert_eq!(lecture.start % 1440, 9 * 60);
        assert_eq!(lecture.link.as_deref(), Some("https://example.instructure.com/calendar"));
    }

    #[test]
    fn google_fallback_opens_the_day() {
        let l = fallback_link(Source::Google, "https://calendar.google.com/x", day(2026, 12, 9) * 1440 + 600);
        assert_eq!(l.as_deref(), Some("https://calendar.google.com/calendar/r/day/2026/12/9"));
    }

    #[test]
    fn utc_times_convert() {
        assert!(parse_when("20261208T150000Z", "").is_some());
        assert_eq!(parse_when("20261208", "VALUE=DATE"), Some(When { min: day(2026, 12, 8) * 1440, all_day: true }));
    }
}

#[cfg(test)]
mod live {
    /// Fetches Google's public US holidays feed. Needs the internet:
    /// `cargo test live_feed -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_feed() {
        let url = super::clean_link("webcal://calendar.google.com/calendar/ical/en.usa%23holiday%40group.v.calendar.google.com/public/basic.ics").unwrap();
        let links = vec![super::CalendarLink { source: super::detect(&url), url }];
        let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let state = super::fetch_all(&links, &now);
        assert!(state.failed.is_empty(), "fetch failed");
        for e in state.events.iter().take(5) {
            println!("{} | {:?} | {}", e.title, e.link, e.all_day);
        }
        assert!(!state.events.is_empty());
    }
}
