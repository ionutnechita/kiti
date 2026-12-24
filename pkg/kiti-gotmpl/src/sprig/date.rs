// SPDX-License-Identifier: Apache-2.0
//! sprig date functions with Go reference-layout formatting
//! (`2006-01-02T15:04:05Z07:00`). All times are UTC: the engine reads no
//! process-local time zone.

use std::fmt::Write as _;

use time::{Duration, Month, OffsetDateTime, UtcOffset};

use super::{R, iarg, sarg, strval, to_int64};
use crate::error::FuncError;
use crate::value::{Object, Value};
use crate::{Ctx, Templates};

/// A Go `time.Time`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Time(pub OffsetDateTime);

impl Object for Time {
    fn type_name(&self) -> String {
        "time.Time".into()
    }

    fn has_method(&self, name: &str) -> bool {
        matches!(
            name,
            "Format"
                | "Unix"
                | "UnixNano"
                | "UnixMilli"
                | "UTC"
                | "Local"
                | "Year"
                | "YearDay"
                | "Month"
                | "Day"
                | "Hour"
                | "Minute"
                | "Second"
                | "Nanosecond"
                | "Weekday"
                | "String"
                | "IsZero"
        )
    }

    fn call_method(&self, name: &str, args: &[Value]) -> Result<Value, String> {
        let t = self.0;
        Ok(match name {
            "Format" => Value::from(format(t, &args.first().map(strval).unwrap_or_default())),
            "Unix" => Value::Int(t.unix_timestamp()),
            "UnixNano" => Value::Int(i64::try_from(t.unix_timestamp_nanos()).unwrap_or(i64::MAX)),
            "UnixMilli" => {
                Value::Int(i64::try_from(t.unix_timestamp_nanos() / 1_000_000).unwrap_or(i64::MAX))
            }
            "UTC" | "Local" => Value::object(*self),
            "Year" => Value::Int(i64::from(t.year())),
            "YearDay" => Value::Int(i64::from(t.ordinal())),
            "Month" => Value::Int(i64::from(u8::from(t.month()))),
            "Day" => Value::Int(i64::from(t.day())),
            "Hour" => Value::Int(i64::from(t.hour())),
            "Minute" => Value::Int(i64::from(t.minute())),
            "Second" => Value::Int(i64::from(t.second())),
            "Nanosecond" => Value::Int(i64::from(t.nanosecond())),
            "Weekday" => Value::Int(i64::from(t.weekday().number_days_from_sunday())),
            "String" => Value::from(self.format()),
            "IsZero" => Value::Bool(t.unix_timestamp() == -62_135_596_800),
            _ => return Err(format!("can't call method {name} on type time.Time")),
        })
    }

    fn format(&self) -> String {
        format(self.0, "2006-01-02 15:04:05.999999999 -0700 MST")
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}

fn as_time(v: &Value) -> Option<OffsetDateTime> {
    match v {
        Value::Object(o) => o
            .as_any()
            .and_then(|a| a.downcast_ref::<Time>())
            .map(|t| t.0),
        Value::Int(i) => OffsetDateTime::from_unix_timestamp(*i).ok(),
        _ => None,
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

enum Chunk {
    Lit(String),
    Std(&'static str),
    Frac(char, usize),
}

fn chunks(layout: &str) -> Vec<Chunk> {
    const STD: [&str; 37] = [
        "January",
        "Jan",
        "Monday",
        "Mon",
        "MST",
        "2006",
        "002",
        "01",
        "02",
        "03",
        "04",
        "05",
        "06",
        "__2",
        "_2",
        "15",
        "1",
        "2",
        "3",
        "4",
        "5",
        "PM",
        "pm",
        "-07:00:00",
        "-070000",
        "-07:00",
        "-0700",
        "-07",
        "Z07:00:00",
        "Z070000",
        "Z07:00",
        "Z0700",
        "Z07",
        "Z",
        "_",
        "0",
        "9",
    ];
    let mut out = Vec::new();
    let mut lit = String::new();
    let b = layout;
    let mut i = 0;
    'outer: while i < b.len() {
        let rest = &b[i..];
        let c = rest.chars().next().unwrap_or(' ');
        if (c == '.' || c == ',') && rest.len() > 1 {
            let d = rest.as_bytes()[1];
            if d == b'0' || d == b'9' {
                let n = rest[1..].bytes().take_while(|&x| x == d).count();
                let next = rest.as_bytes().get(1 + n);
                if !next.is_some_and(u8::is_ascii_digit) {
                    if !lit.is_empty() {
                        out.push(Chunk::Lit(std::mem::take(&mut lit)));
                    }
                    out.push(Chunk::Frac(c, if d == b'0' { n } else { n + 100 }));
                    i += 1 + n;
                    continue;
                }
            }
        }
        for s in STD.iter().take(33) {
            if let Some(after) = rest.strip_prefix(s) {
                // Go only takes "Jan"/"Mon" when not followed by a lowercase letter.
                if matches!(*s, "Mon" | "Jan") && after.starts_with(char::is_lowercase) {
                    continue;
                }
                if !lit.is_empty() {
                    out.push(Chunk::Lit(std::mem::take(&mut lit)));
                }
                out.push(Chunk::Std(s));
                i += s.len();
                continue 'outer;
            }
        }
        lit.push(c);
        i += c.len_utf8();
    }
    if !lit.is_empty() {
        out.push(Chunk::Lit(lit));
    }
    out
}

/// Go `Time.Format` (UTC only).
pub(crate) fn format(t: OffsetDateTime, layout: &str) -> String {
    let t = t.to_offset(UtcOffset::UTC);
    let mut out = String::new();
    let hour12 = |h: u8| if h.is_multiple_of(12) { 12 } else { h % 12 };
    for ch in chunks(layout) {
        match ch {
            Chunk::Lit(s) => out.push_str(&s),
            Chunk::Frac(sep, n) => {
                let ns = format!("{:09}", t.nanosecond());
                if n >= 100 {
                    let n = n - 100;
                    let digits = ns[..n.min(9)].trim_end_matches('0');
                    if !digits.is_empty() {
                        out.push(sep);
                        out.push_str(digits);
                    }
                } else {
                    out.push(sep);
                    out.push_str(&ns[..n.min(9)]);
                }
            }
            Chunk::Std(s) => {
                let _ = match s {
                    "January" => write!(out, "{}", MONTHS[usize::from(u8::from(t.month())) - 1]),
                    "Jan" => write!(
                        out,
                        "{}",
                        &MONTHS[usize::from(u8::from(t.month())) - 1][..3]
                    ),
                    "Monday" => write!(
                        out,
                        "{}",
                        DAYS[usize::from(t.weekday().number_days_from_sunday())]
                    ),
                    "Mon" => write!(
                        out,
                        "{}",
                        &DAYS[usize::from(t.weekday().number_days_from_sunday())][..3]
                    ),
                    "MST" => write!(out, "UTC"),
                    "2006" => write!(out, "{:04}", t.year()),
                    "06" => write!(out, "{:02}", t.year().rem_euclid(100)),
                    "002" => write!(out, "{:03}", t.ordinal()),
                    "01" => write!(out, "{:02}", u8::from(t.month())),
                    "1" => write!(out, "{}", u8::from(t.month())),
                    "02" => write!(out, "{:02}", t.day()),
                    "_2" => write!(out, "{:>2}", t.day()),
                    "__2" => write!(out, "{:>3}", t.ordinal()),
                    "2" => write!(out, "{}", t.day()),
                    "15" => write!(out, "{:02}", t.hour()),
                    "03" => write!(out, "{:02}", hour12(t.hour())),
                    "3" => write!(out, "{}", hour12(t.hour())),
                    "04" => write!(out, "{:02}", t.minute()),
                    "4" => write!(out, "{}", t.minute()),
                    "05" => write!(out, "{:02}", t.second()),
                    "5" => write!(out, "{}", t.second()),
                    "PM" => write!(out, "{}", if t.hour() >= 12 { "PM" } else { "AM" }),
                    "pm" => write!(out, "{}", if t.hour() >= 12 { "pm" } else { "am" }),
                    "-07:00:00" => write!(out, "+00:00:00"),
                    "-070000" => write!(out, "+000000"),
                    "-07:00" => write!(out, "+00:00"),
                    "-0700" => write!(out, "+0000"),
                    "-07" => write!(out, "+00"),
                    "Z07:00:00" | "Z070000" | "Z07:00" | "Z0700" | "Z07" => write!(out, "Z"),
                    other => write!(out, "{other}"),
                };
            }
        }
    }
    out
}

fn take_num(s: &str, max: usize) -> Option<(i64, &str)> {
    let n = s.bytes().take(max).take_while(u8::is_ascii_digit).count();
    if n == 0 {
        return None;
    }
    Some((s[..n].parse().ok()?, &s[n..]))
}

/// Go `time.Parse` for numeric layouts (UTC).
pub(crate) fn parse(layout: &str, value: &str) -> Result<OffsetDateTime, String> {
    let bad = || format!("parsing time {value:?} as {layout:?}: cannot parse");
    let (mut year, mut month, mut day, mut hour, mut min, mut sec, mut nanos) =
        (1i64, 1i64, 1i64, 0i64, 0i64, 0i64, 0i64);
    let mut offset = 0i64;
    let mut pm: Option<bool> = None;
    let mut s = value;
    for ch in chunks(layout) {
        match ch {
            Chunk::Lit(l) => s = s.strip_prefix(l.as_str()).ok_or_else(bad)?,
            Chunk::Frac(sep, _) => {
                if let Some(r) = s.strip_prefix(sep) {
                    let n = r.bytes().take_while(u8::is_ascii_digit).count();
                    let digits = format!("{:0<9}", &r[..n.min(9)]);
                    nanos = digits.parse().map_err(|_| bad())?;
                    s = &r[n..];
                }
            }
            Chunk::Std(st) => {
                let (v, r) = match st {
                    "2006" => take_num(s, 4).ok_or_else(bad)?,
                    "01" | "02" | "15" | "03" | "04" | "05" | "06" | "1" | "2" | "3" | "4"
                    | "5" => take_num(s, 2).ok_or_else(bad)?,
                    "_2" => take_num(s.trim_start(), 2).ok_or_else(bad)?,
                    "Jan" | "January" => {
                        let idx = MONTHS
                            .iter()
                            .position(|m| {
                                let name = if st == "Jan" { &m[..3] } else { m };
                                s.starts_with(name)
                            })
                            .ok_or_else(bad)?;
                        let len = if st == "Jan" { 3 } else { MONTHS[idx].len() };
                        (i64::try_from(idx).unwrap_or(0) + 1, &s[len..])
                    }
                    "Mon" | "Monday" => {
                        let idx = DAYS
                            .iter()
                            .position(|d| s.starts_with(if st == "Mon" { &d[..3] } else { d }))
                            .ok_or_else(bad)?;
                        let len = if st == "Mon" { 3 } else { DAYS[idx].len() };
                        (0, &s[len..])
                    }
                    "PM" | "pm" => {
                        let up = s.get(..2).map(str::to_ascii_uppercase).ok_or_else(bad)?;
                        pm = Some(up == "PM");
                        (0, &s[2..])
                    }
                    "MST" => {
                        let n = s.bytes().take_while(u8::is_ascii_uppercase).count();
                        (0, &s[n..])
                    }
                    z => {
                        if let Some(r) = s.strip_prefix('Z').filter(|_| z.starts_with('Z')) {
                            (0, r)
                        } else {
                            let sign = match s.as_bytes().first() {
                                Some(b'+') => 1,
                                Some(b'-') => -1,
                                _ => return Err(bad()),
                            };
                            let (h, r) = take_num(&s[1..], 2).ok_or_else(bad)?;
                            let r = r.strip_prefix(':').unwrap_or(r);
                            let (m, r) = take_num(r, 2).unwrap_or((0, r));
                            offset = sign * (h * 3600 + m * 60);
                            (0, r)
                        }
                    }
                };
                match st {
                    "2006" => year = v,
                    "06" => year = 1900 + v + if v < 69 { 100 } else { 0 },
                    "01" | "1" | "Jan" | "January" => month = v,
                    "02" | "2" | "_2" => day = v,
                    "15" | "03" | "3" => hour = v,
                    "04" | "4" => min = v,
                    "05" | "5" => sec = v,
                    _ => {}
                }
                s = r;
            }
        }
    }
    if !s.is_empty() {
        return Err(format!("parsing time {value:?}: extra text: {s:?}"));
    }
    if let Some(p) = pm {
        if p && hour < 12 {
            hour += 12;
        } else if !p && hour == 12 {
            hour = 0;
        }
    }
    let month = Month::try_from(u8::try_from(month).map_err(|_| bad())?).map_err(|_| bad())?;
    let date = time::Date::from_calendar_date(
        i32::try_from(year).map_err(|_| bad())?,
        month,
        u8::try_from(day).map_err(|_| bad())?,
    )
    .map_err(|_| bad())?;
    let tm = time::Time::from_hms_nano(
        u8::try_from(hour).map_err(|_| bad())?,
        u8::try_from(min).map_err(|_| bad())?,
        u8::try_from(sec).map_err(|_| bad())?,
        u32::try_from(nanos).map_err(|_| bad())?,
    )
    .map_err(|_| bad())?;
    Ok(date.with_time(tm).assume_utc() - Duration::seconds(offset))
}

/// Go `time.Duration.String`.
pub(crate) fn duration_string(d: i128) -> String {
    if d == 0 {
        return "0s".into();
    }
    let neg = d < 0;
    let u = d.unsigned_abs();
    let mut out = String::new();
    if u < 1_000_000_000 {
        let (unit, div) = if u < 1_000 {
            ("ns", 1)
        } else if u < 1_000_000 {
            ("µs", 1_000)
        } else {
            ("ms", 1_000_000)
        };
        out.push_str(&frac(u, div));
        out.push_str(unit);
    } else {
        let secs = u / 1_000_000_000;
        let ns = u % 1_000_000_000;
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        let s = secs % 60;
        if h > 0 {
            let _ = write!(out, "{h}h");
        }
        if h > 0 || m > 0 {
            let _ = write!(out, "{m}m");
        }
        out.push_str(&frac(s * 1_000_000_000 + ns, 1_000_000_000));
        out.push('s');
    }
    if neg {
        out.insert(0, '-');
    }
    out
}

fn frac(v: u128, div: u128) -> String {
    let int = v / div;
    let rem = v % div;
    if rem == 0 {
        return int.to_string();
    }
    let width = div.to_string().len() - 1;
    let f = format!("{rem:0width$}");
    format!("{int}.{}", f.trim_end_matches('0'))
}

/// Go `time.ParseDuration`, in nanoseconds.
pub(crate) fn parse_duration(s: &str) -> Result<i128, String> {
    let orig = s;
    let (neg, mut s) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    if s == "0" {
        return Ok(0);
    }
    if s.is_empty() {
        return Err(format!("time: invalid duration {orig:?}"));
    }
    let mut total: f64 = 0.0;
    while !s.is_empty() {
        let n = s
            .bytes()
            .take_while(|b| b.is_ascii_digit() || *b == b'.')
            .count();
        if n == 0 {
            return Err(format!("time: invalid duration {orig:?}"));
        }
        let num: f64 = s[..n]
            .parse()
            .map_err(|_| format!("time: invalid duration {orig:?}"))?;
        s = &s[n..];
        let u = s
            .bytes()
            .take_while(|b| !(b.is_ascii_digit() || *b == b'.'))
            .count();
        let unit = &s[..u];
        s = &s[u..];
        let mult: f64 = match unit {
            "ns" => 1.0,
            "us" | "µs" | "μs" => 1e3,
            "ms" => 1e6,
            "s" => 1e9,
            "m" => 60e9,
            "h" => 3600e9,
            "" => return Err(format!("time: missing unit in duration {orig:?}")),
            _ => return Err(format!("time: unknown unit {unit:?} in duration {orig:?}")),
        };
        total += num * mult;
    }
    #[allow(clippy::cast_possible_truncation)]
    let v = total.round() as i128;
    Ok(if neg { -v } else { v })
}

fn now() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

fn date_arg(v: &Value) -> OffsetDateTime {
    as_time(v).unwrap_or_else(now)
}

fn round_duration(d: i128) -> String {
    let u = d.unsigned_abs() / 1_000_000_000;
    let (year, month, day, hour, minute) =
        (31_536_000u128, 2_592_000u128, 86_400u128, 3_600u128, 60u128);
    if u > year {
        format!("{}y", u / year)
    } else if u > month {
        format!("{}mo", u / month)
    } else if u > day {
        format!("{}d", u / day)
    } else if u > hour {
        format!("{}h", u / hour)
    } else if u > minute {
        format!("{}m", u / minute)
    } else {
        format!("{u}s")
    }
}

pub(super) fn register(t: &mut Templates) {
    let reg =
        |t: &mut Templates, name: &str, f: fn(&mut Ctx<'_>, &[Value]) -> R| t.add_func(name, f);
    reg(t, "now", |_, _| Ok(Value::object(Time(now()))));
    reg(t, "date", |_, a| {
        Ok(Value::from(format(
            date_arg(a.get(1).unwrap_or(&Value::Nil)),
            &sarg(a, 0),
        )))
    });
    let in_zone: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        Ok(Value::from(format(
            date_arg(a.get(1).unwrap_or(&Value::Nil)),
            &sarg(a, 0),
        )))
    };
    reg(t, "dateInZone", in_zone);
    reg(t, "date_in_zone", in_zone);
    reg(t, "htmlDate", |_, a| {
        Ok(Value::from(format(
            date_arg(a.first().unwrap_or(&Value::Nil)),
            "2006-01-02",
        )))
    });
    reg(t, "htmlDateInZone", |_, a| {
        Ok(Value::from(format(
            date_arg(a.first().unwrap_or(&Value::Nil)),
            "2006-01-02",
        )))
    });
    reg(t, "unixEpoch", |_, a| {
        Ok(Value::from(
            date_arg(a.first().unwrap_or(&Value::Nil))
                .unix_timestamp()
                .to_string(),
        ))
    });
    reg(t, "toDate", |_, a| {
        Ok(Value::object(Time(
            parse(&sarg(a, 0), &sarg(a, 1))
                .unwrap_or(OffsetDateTime::UNIX_EPOCH - Duration::seconds(62_135_596_800)),
        )))
    });
    reg(t, "mustToDate", |_, a| {
        parse(&sarg(a, 0), &sarg(a, 1))
            .map(|t| Value::object(Time(t)))
            .map_err(FuncError::msg)
    });
    reg(t, "ago", |_, a| {
        let t = date_arg(a.first().unwrap_or(&Value::Nil));
        let d = (now() - t).whole_seconds();
        Ok(Value::from(duration_string(i128::from(d) * 1_000_000_000)))
    });
    reg(t, "duration", |_, a| {
        let secs = to_int64(a.first().unwrap_or(&Value::Nil));
        Ok(Value::from(duration_string(
            i128::from(secs) * 1_000_000_000,
        )))
    });
    reg(t, "durationRound", |_, a| {
        let v = a.first().cloned().unwrap_or_default();
        let d = match &v {
            Value::String(s) => parse_duration(s).unwrap_or(0),
            Value::Int(i) => i128::from(*i),
            Value::Object(_) => as_time(&v).map_or(0, |t| (now() - t).whole_nanoseconds()),
            _ => 0,
        };
        Ok(Value::from(round_duration(d)))
    });
    let modify: fn(&mut Ctx<'_>, &[Value]) -> R = |_, a| {
        let d = parse_duration(&sarg(a, 0)).map_err(FuncError::msg)?;
        let t = date_arg(a.get(1).unwrap_or(&Value::Nil));
        Ok(Value::object(Time(
            t + Duration::nanoseconds(i64::try_from(d).unwrap_or(i64::MAX)),
        )))
    };
    reg(t, "dateModify", modify);
    reg(t, "date_modify", modify);
    reg(t, "mustDateModify", modify);
    reg(t, "must_date_modify", modify);
    let _ = iarg;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_layouts() {
        let t = parse("2006-01-02T15:04:05Z07:00", "2024-03-05T07:08:09Z").unwrap();
        assert_eq!(
            format(t, "Mon Jan _2 15:04:05 2006"),
            "Tue Mar  5 07:08:09 2024"
        );
        assert_eq!(
            format(t, "2006-01-02 03:04PM .000"),
            "2024-03-05 07:08AM .000"
        );
        assert_eq!(duration_string(3_723_500_000_000), "1h2m3.5s");
        assert_eq!(parse_duration("1h30m").unwrap(), 5_400_000_000_000);
    }
}
