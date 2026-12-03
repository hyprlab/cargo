//! Parsing FTP directory listings.
//!
//! MLSD (RFC 3659) is machine-readable and preferred. LIST has no defined
//! format: most servers print `ls -l` lines, IIS and some Windows servers
//! print DOS `dir` lines, and the details vary (missing groups, owners with
//! spaces, ACL markers, localized month names). The parsers here try to
//! recover the name, type and size from anything reasonable, and give up
//! on a line (returning None) rather than guess a wrong name.

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};

use super::Entry;

/// Every entry in an MLSD reply, without the `.` and `..` entries.
pub fn parse_mlsd(text: &str) -> Vec<Entry> {
    text.lines().filter_map(parse_mlsd_line).collect()
}

/// One MLSD line, or None for the current and parent folder entries and
/// for lines that are not facts.
pub fn parse_mlsd_line(line: &str) -> Option<Entry> {
    let line = line.trim_end_matches(['\r', '\n']);
    // Facts never contain a space; the name follows the first one, and may
    // itself start with spaces that belong to it.
    let (facts, name) = line.split_once(' ')?;
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    let mut entry = Entry {
        name: name.to_string(),
        ..Entry::default()
    };
    let mut typed = false;
    for fact in facts.split(';').filter(|f| !f.is_empty()) {
        let (key, value) = fact.split_once('=')?;
        match key.to_ascii_lowercase().as_str() {
            "type" => {
                typed = true;
                let lower = value.to_ascii_lowercase();
                match lower.as_str() {
                    "cdir" | "pdir" => return None,
                    "dir" => entry.is_dir = true,
                    "file" => {}
                    _ if lower.starts_with("os.unix=slink")
                        || lower.starts_with("os.unix=symlink") =>
                    {
                        entry.is_link = true;
                        // "OS.unix=slink:/target" carries the target.
                        if let Some((_, target)) = value.split_once(':') {
                            if !target.is_empty() {
                                entry.link_target = Some(target.to_string());
                            }
                        }
                    }
                    // Other OS-specific types (devices, sockets) show as files.
                    _ => {}
                }
            }
            "size" | "sizd" => entry.size = value.parse().ok(),
            "modify" => entry.modified = parse_mlsd_time(value),
            "unix.mode" => {
                // pyftpdlib writes Python's "0o644".
                let digits = value.strip_prefix("0o").unwrap_or(value);
                entry.permissions = u32::from_str_radix(digits, 8).ok().map(|m| m & 0o7777);
            }
            "unix.owner" | "unix.ownername" => entry.owner = Some(value.to_string()),
            "unix.group" | "unix.groupname" => entry.group = Some(value.to_string()),
            // Numeric ids only when no name is given (in either order).
            "unix.uid" if entry.owner.is_none() => entry.owner = Some(value.to_string()),
            "unix.gid" if entry.group.is_none() => entry.group = Some(value.to_string()),
            _ => {}
        }
    }
    if !typed && facts.is_empty() {
        return None;
    }
    if entry.is_dir {
        entry.size = None;
    }
    Some(entry)
}

/// An MLSD timestamp, `YYYYMMDDHHMMSS[.sss]`, always UTC.
pub fn parse_mlsd_time(value: &str) -> Option<i64> {
    let whole = value.split('.').next()?;
    if whole.len() != 14 || !whole.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let t = NaiveDateTime::parse_from_str(whole, "%Y%m%d%H%M%S").ok()?;
    Some(t.and_utc().timestamp())
}

/// The entry an MLST reply describes. The facts line is the one that
/// starts with a space between the `250-` and `250 ` lines.
pub fn parse_mlst_reply(lines: &[String]) -> Option<Entry> {
    lines
        .iter()
        .filter(|l| l.starts_with(' '))
        .find_map(|l| parse_mlsd_line(&l[1..]))
}

/// Every entry in a LIST reply. `now` (seconds since the epoch) settles the
/// year of dates that come without one.
pub fn parse_list(text: &str, now: i64) -> Vec<Entry> {
    text.lines()
        .filter_map(|l| parse_list_line(l, now))
        .filter(|e| e.name != "." && e.name != "..")
        .collect()
}

/// One LIST line, Unix or DOS, or None for the `total` line and anything
/// unrecognised.
pub fn parse_list_line(line: &str, now: i64) -> Option<Entry> {
    let line = line.trim_end_matches(['\r', '\n']);
    if line.trim().is_empty() || line.starts_with("total ") {
        return None;
    }
    parse_unix(line, now).or_else(|| parse_dos(line))
}

/// A token of the line and where it starts and ends.
struct Token<'a> {
    text: &'a str,
    end: usize,
}

fn tokens(line: &str) -> Vec<Token<'_>> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in line.char_indices() {
        if c == ' ' || c == '\t' {
            if let Some(s) = start.take() {
                out.push(Token {
                    text: &line[s..i],
                    end: i,
                });
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        out.push(Token {
            text: &line[s..],
            end: line.len(),
        });
    }
    out
}

fn parse_unix(line: &str, now: i64) -> Option<Entry> {
    let toks = tokens(line);
    let perms = toks.first()?.text;
    let (kind, mode) = parse_perm_string(perms)?;

    // The date (month, day, time or year) is the anchor: the size comes
    // just before it and the name just after, so whatever sits between the
    // permissions and the size (link count, owner, group, possibly with
    // spaces) cannot shift the columns that matter.
    let mut found = None;
    for i in 2..toks.len().saturating_sub(2) {
        // A device's size is "major, minor"; the minor number sits before the date.
        if !is_number(toks[i - 1].text) {
            continue;
        }
        if let Some(date) = parse_date_tokens(toks[i].text, toks[i + 1].text, toks[i + 2].text, now)
        {
            found = Some((i, date));
            break;
        }
    }
    // (where the size is, where the date's last token is, the date)
    let (size_at, date_end, modified) = match found {
        Some((i, date)) => (i - 1, i + 2, date),
        None => {
            // `ls --time-style=long-iso`: "2023-12-31 21:15".
            let i = (2..toks.len().saturating_sub(1)).find(|&i| {
                is_number(toks[i - 1].text) && parse_iso(toks[i].text, toks[i + 1].text).is_some()
            })?;
            (i - 1, i + 1, parse_iso(toks[i].text, toks[i + 1].text))
        }
    };
    // ls separates the date from the name with exactly one space; anything
    // after it, including leading spaces, is the name.
    let rest = line.get(toks[date_end].end + 1..)?;
    if rest.is_empty() {
        return None;
    }

    let size: Option<u64> = toks[size_at].text.parse().ok();
    // Between the permissions and the size: link count, owner, group.
    let mut middle: Vec<&str> = toks[1..size_at].iter().map(|t| t.text).collect();
    // A device's "major," token.
    if middle.last().is_some_and(|t| t.ends_with(',')) {
        middle.pop();
    }
    if middle.len() >= 2 && is_number(middle[0]) {
        middle.remove(0);
    }
    let (owner, group) = match middle.len() {
        0 => (None, None),
        1 => (Some(middle[0].to_string()), None),
        2 => (Some(middle[0].to_string()), Some(middle[1].to_string())),
        // Spaces in a name: no way to tell where the owner ends, so the
        // first word is the owner and the group gets the rest.
        _ => (Some(middle[0].to_string()), Some(middle[1..].join(" "))),
    };

    let mut entry = Entry {
        name: rest.to_string(),
        is_dir: kind == 'd',
        is_link: kind == 'l',
        size: if kind == 'd' { None } else { size },
        modified,
        permissions: Some(mode),
        owner,
        group,
        link_target: None,
    };
    if entry.is_link {
        if let Some((name, target)) = rest.split_once(" -> ") {
            entry.name = name.to_string();
            entry.link_target = Some(target.to_string());
        }
    }
    if entry.name.is_empty() {
        return None;
    }
    Some(entry)
}

fn is_number(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// The type letter and the permission bits of `drwxr-sr-t` and the like.
/// A trailing ACL or attribute marker (`+`, `.`, `@`) is ignored.
pub fn parse_perm_string(s: &str) -> Option<(char, u32)> {
    let s = s.trim_end_matches(['+', '.', '@']);
    let b = s.as_bytes();
    if b.len() != 10 {
        return None;
    }
    let kind = b[0] as char;
    if !"-dlbcpsDn".contains(kind) {
        return None;
    }
    let mut mode = 0u32;
    // Three triplets, each with its special bit (setuid, setgid, sticky)
    // shown in place of the x: lowercase when x is also set.
    let specials = [0o4000, 0o2000, 0o1000];
    for (t, special) in specials.iter().enumerate() {
        let shift = 6 - 3 * t as u32;
        let r = b[1 + 3 * t];
        let w = b[2 + 3 * t];
        let x = b[3 + 3 * t];
        match r {
            b'r' => mode |= 4 << shift,
            b'-' => {}
            _ => return None,
        }
        match w {
            b'w' => mode |= 2 << shift,
            b'-' => {}
            _ => return None,
        }
        match x {
            b'x' => mode |= 1 << shift,
            b'-' => {}
            b's' | b't' => mode |= (1 << shift) | special,
            b'S' | b'T' => mode |= special,
            _ => return None,
        }
    }
    Some((if kind == 'D' { 'd' } else { kind }, mode))
}

/// A month abbreviation in English or German (the two most common server
/// locales), 1-based.
fn month(s: &str) -> Option<u32> {
    let lower = s.to_lowercase();
    let m = match lower.trim_end_matches('.') {
        "jan" | "jän" => 1,
        "feb" => 2,
        "mar" | "mär" | "mrz" => 3,
        "apr" => 4,
        "may" | "mai" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" | "okt" => 10,
        "nov" => 11,
        "dec" | "dez" => 12,
        _ => return None,
    };
    Some(m)
}

/// "Jan 31 12:00" or "Jan 31 2020", as seconds since the epoch. Times are
/// the server's local time, which is unknown, so they are taken as UTC.
fn parse_date_tokens(mon: &str, day: &str, third: &str, now: i64) -> Option<Option<i64>> {
    let m = month(mon)?;
    let d: u32 = day.parse().ok().filter(|d| (1..=31).contains(d))?;
    if let Some((h, min)) = third.split_once(':') {
        let h: u32 = h.parse().ok()?;
        let min: u32 = min.parse().ok()?;
        let time = NaiveTime::from_hms_opt(h, min, 0)?;
        return Some(Some(infer_year(m, d, time, now)?));
    }
    if third.len() == 4 && is_number(third) {
        let y: i32 = third.parse().ok()?;
        let date = NaiveDate::from_ymd_opt(y, m, d)?;
        return Some(Some(date.and_time(NaiveTime::MIN).and_utc().timestamp()));
    }
    None
}

/// `ls` drops the year for dates in the last six months, so the year is
/// the one that makes the date most recent without being more than a day
/// ahead of now (a day of slack for time zones and clock skew).
fn infer_year(m: u32, d: u32, time: NaiveTime, now: i64) -> Option<i64> {
    let now_dt = Utc.timestamp_opt(now, 0).single()?;
    let limit = now + 86_400;
    // Feb 29 can be up to eight years back.
    (0..=8).find_map(|back| {
        let date = NaiveDate::from_ymd_opt(now_dt.year() + 1 - back, m, d)?;
        let t = date.and_time(time).and_utc().timestamp();
        (t <= limit).then_some(t)
    })
}

/// "2023-12-31" "21:15[:00]".
fn parse_iso(date: &str, time: &str) -> Option<i64> {
    let date = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    let time = NaiveTime::parse_from_str(time, "%H:%M")
        .or_else(|_| NaiveTime::parse_from_str(time, "%H:%M:%S"))
        .ok()?;
    Some(date.and_time(time).and_utc().timestamp())
}

/// `12-31-23  09:15PM       <DIR>          name` and
/// `12-31-2023  21:15            1,234 name`.
fn parse_dos(line: &str) -> Option<Entry> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r"^(\d{1,2})-(\d{1,2})-(\d{2}|\d{4})\s+(\d{1,2}):(\d{2})\s*([AaPp][Mm])?\s+(<DIR>|<dir>|[\d,.]+)\s+(.+)$",
        )
        .expect("the DOS listing pattern compiles")
    });
    let c = re.captures(line)?;
    let num = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<u32>().ok());
    let (mon, day) = (num(1)?, num(2)?);
    let mut year = num(3)? as i32;
    if c[3].len() == 2 {
        year += if year < 70 { 2000 } else { 1900 };
    }
    let mut hour = num(4)?;
    let minute = num(5)?;
    if let Some(ampm) = c.get(6) {
        let pm = ampm.as_str().eq_ignore_ascii_case("pm");
        if hour == 12 {
            hour = 0;
        }
        if pm {
            hour += 12;
        }
    }
    let modified = NaiveDate::from_ymd_opt(year, mon, day)
        .and_then(|d| d.and_hms_opt(hour, minute, 0))
        .map(|t| t.and_utc().timestamp());
    let is_dir = c[7].eq_ignore_ascii_case("<dir>");
    let size = if is_dir {
        None
    } else {
        c[7].replace([',', '.'], "").parse().ok()
    };
    Some(Entry {
        name: c[8].to_string(),
        is_dir,
        size,
        modified,
        ..Entry::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> i64 {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, s)
            .unwrap()
            .timestamp()
    }

    /// 2024-06-15 12:00 UTC.
    fn now() -> i64 {
        ts(2024, 6, 15, 12, 0, 0)
    }

    #[test]
    fn mlsd_files_dirs_and_facts() {
        let text = "type=cdir;modify=20240101000000;perm=flcdmpe; .\r\n\
                    type=pdir;modify=20240101000000;perm=flcdmpe; ..\r\n\
                    type=dir;size=4096;modify=20231231211500;UNIX.mode=0755;UNIX.owner=jason;UNIX.group=staff;perm=flcdmpe; src\r\n\
                    type=file;size=1234;modify=20240102030405.123;unix.mode=4755;unix.uid=1000;unix.gid=100;perm=adfrw; my file.txt\r\n";
        let list = parse_mlsd(text);
        assert_eq!(list.len(), 2);
        let d = &list[0];
        assert_eq!(d.name, "src");
        assert!(d.is_dir);
        assert_eq!(d.size, None);
        assert_eq!(d.modified, Some(ts(2023, 12, 31, 21, 15, 0)));
        assert_eq!(d.permissions, Some(0o755));
        assert_eq!(d.owner.as_deref(), Some("jason"));
        assert_eq!(d.group.as_deref(), Some("staff"));
        let f = &list[1];
        assert_eq!(f.name, "my file.txt");
        assert!(!f.is_dir);
        assert_eq!(f.size, Some(1234));
        assert_eq!(f.modified, Some(ts(2024, 1, 2, 3, 4, 5)));
        assert_eq!(f.permissions, Some(0o4755));
        assert_eq!(f.owner.as_deref(), Some("1000"));
        assert_eq!(f.group.as_deref(), Some("100"));
    }

    #[test]
    fn mlsd_symlinks_and_odd_names() {
        let e =
            parse_mlsd_line("type=OS.unix=slink:/etc/hosts;size=10;modify=20240101000000; hosts")
                .unwrap();
        assert!(e.is_link);
        assert!(!e.is_dir);
        assert_eq!(e.link_target.as_deref(), Some("/etc/hosts"));
        let e = parse_mlsd_line("type=OS.unix=symlink;size=10; link").unwrap();
        assert!(e.is_link);
        assert_eq!(e.link_target, None);
        // A name that starts with a space keeps it; one with a semicolon too.
        let e = parse_mlsd_line("type=file;size=1;  lead;semi=x").unwrap();
        assert_eq!(e.name, " lead;semi=x");
        assert!(parse_mlsd_line("type=dir; .").is_none());
        assert!(parse_mlsd_line("garbage").is_none());
        // Uppercase type values and unknown facts.
        let e = parse_mlsd_line("Type=DIR;X.foo=bar; Docs").unwrap();
        assert!(e.is_dir);
        let e = parse_mlsd_line("type=file;unix.mode=0o644; py").unwrap();
        assert_eq!(e.permissions, Some(0o644));
    }

    #[test]
    fn mlsd_time_formats() {
        assert_eq!(parse_mlsd_time("19700101000000"), Some(0));
        assert_eq!(
            parse_mlsd_time("20240229235959.999"),
            Some(ts(2024, 2, 29, 23, 59, 59))
        );
        assert_eq!(parse_mlsd_time("2024"), None);
        assert_eq!(parse_mlsd_time("20241332000000"), None);
    }

    #[test]
    fn mlst_reply() {
        let lines = vec![
            "250-Listing /pub/a.txt".to_string(),
            " type=file;size=42;modify=20240101120000; /pub/a.txt".to_string(),
            "250 End".to_string(),
        ];
        let e = parse_mlst_reply(&lines).unwrap();
        assert_eq!(e.size, Some(42));
        assert_eq!(e.name, "/pub/a.txt");
    }

    #[test]
    fn unix_basic_lines() {
        let e = parse_list_line(
            "drwxr-xr-x    2 jason    staff        4096 Jan 31 12:00 src",
            now(),
        )
        .unwrap();
        assert!(e.is_dir);
        assert_eq!(e.name, "src");
        assert_eq!(e.size, None);
        assert_eq!(e.permissions, Some(0o755));
        assert_eq!(e.owner.as_deref(), Some("jason"));
        assert_eq!(e.group.as_deref(), Some("staff"));
        assert_eq!(e.modified, Some(ts(2024, 1, 31, 12, 0, 0)));

        let e = parse_list_line(
            "-rw-r--r--    1 ftp      ftp      123456789012 Dec  3  2019 big.iso",
            now(),
        )
        .unwrap();
        assert!(!e.is_dir);
        assert_eq!(e.size, Some(123456789012));
        assert_eq!(e.modified, Some(ts(2019, 12, 3, 0, 0, 0)));
        assert_eq!(e.permissions, Some(0o644));
    }

    #[test]
    fn unix_year_inference() {
        // Within a day ahead of now: this year.
        let e = parse_list_line("-rw-r--r-- 1 a b 1 Jun 16 10:00 f", now()).unwrap();
        assert_eq!(e.modified, Some(ts(2024, 6, 16, 10, 0, 0)));
        // More than a day ahead: last year.
        let e = parse_list_line("-rw-r--r-- 1 a b 1 Jun 17 10:00 f", now()).unwrap();
        assert_eq!(e.modified, Some(ts(2023, 6, 17, 10, 0, 0)));
        let e = parse_list_line("-rw-r--r-- 1 a b 1 Dec 25 10:00 f", now()).unwrap();
        assert_eq!(e.modified, Some(ts(2023, 12, 25, 10, 0, 0)));
        // New Year's Eve seen from just after midnight UTC on Jan 1.
        let jan1 = ts(2025, 1, 1, 0, 30, 0);
        let e = parse_list_line("-rw-r--r-- 1 a b 1 Dec 31 23:50 f", jan1).unwrap();
        assert_eq!(e.modified, Some(ts(2024, 12, 31, 23, 50, 0)));
        // A server clock a little ahead, across the year boundary.
        let dec31 = ts(2024, 12, 31, 20, 0, 0);
        let e = parse_list_line("-rw-r--r-- 1 a b 1 Jan  1 02:00 f", dec31).unwrap();
        assert_eq!(e.modified, Some(ts(2025, 1, 1, 2, 0, 0)));
        // Feb 29 without a year, in a non-leap year: the last leap year.
        let e =
            parse_list_line("-rw-r--r-- 1 a b 1 Feb 29 10:00 f", ts(2025, 3, 1, 0, 0, 0)).unwrap();
        assert_eq!(e.modified, Some(ts(2024, 2, 29, 10, 0, 0)));
    }

    #[test]
    fn unix_special_bits() {
        assert_eq!(parse_perm_string("-rwsr-xr-x"), Some(('-', 0o4755)));
        assert_eq!(parse_perm_string("-rwSr--r--"), Some(('-', 0o4644)));
        assert_eq!(parse_perm_string("-rwxr-sr-x"), Some(('-', 0o2755)));
        assert_eq!(parse_perm_string("drwxrwxrwt"), Some(('d', 0o1777)));
        assert_eq!(parse_perm_string("drwxrwxrwT"), Some(('d', 0o1776)));
        assert_eq!(parse_perm_string("-rw-r--r--+"), Some(('-', 0o644)));
        assert_eq!(parse_perm_string("-rw-r--r--@"), Some(('-', 0o644)));
        assert_eq!(parse_perm_string("lrwxrwxrwx"), Some(('l', 0o777)));
        assert_eq!(parse_perm_string("total"), None);
        assert_eq!(parse_perm_string("-rw-r--r-"), None);
        assert_eq!(parse_perm_string("xrw-r--r--"), None);
    }

    #[test]
    fn unix_symlinks_and_spaces() {
        let e = parse_list_line(
            "lrwxrwxrwx   1 root root  7 Mar  1 09:00 my link -> ../some target",
            now(),
        )
        .unwrap();
        assert!(e.is_link);
        assert!(!e.is_dir);
        assert_eq!(e.name, "my link");
        assert_eq!(e.link_target.as_deref(), Some("../some target"));

        // Names with several spaces, a leading space, and a date-like part.
        let e = parse_list_line(
            "-rw-r--r--   1 a b   5 Mar  1 09:00 a  b   Jan 1 2020.txt",
            now(),
        )
        .unwrap();
        assert_eq!(e.name, "a  b   Jan 1 2020.txt");
        let e = parse_list_line("-rw-r--r--   1 a b   5 Mar  1  2020  leading", now()).unwrap();
        assert_eq!(e.name, " leading");
        // An arrow in a regular file's name stays in the name.
        let e = parse_list_line("-rw-r--r--   1 a b   5 Mar  1 09:00 x -> y", now()).unwrap();
        assert_eq!(e.name, "x -> y");
        assert_eq!(e.link_target, None);
    }

    #[test]
    fn unix_owner_group_variants() {
        // No group column.
        let e = parse_list_line("-rw-r--r--   1 owner     1234 Jan  1  2020 f", now()).unwrap();
        assert_eq!(e.owner.as_deref(), Some("owner"));
        assert_eq!(e.group, None);
        assert_eq!(e.size, Some(1234));
        // No link count.
        let e = parse_list_line("-rw-r--r-- owner group 1234 Jan  1  2020 f", now()).unwrap();
        assert_eq!(e.owner.as_deref(), Some("owner"));
        assert_eq!(e.group.as_deref(), Some("group"));
        // Spaces in the group (Windows domain groups).
        let e = parse_list_line(
            "-rw-r--r--   1 owner Domain Users   1234 Jan  1  2020 report final.pdf",
            now(),
        )
        .unwrap();
        assert_eq!(e.owner.as_deref(), Some("owner"));
        assert_eq!(e.group.as_deref(), Some("Domain Users"));
        assert_eq!(e.size, Some(1234));
        assert_eq!(e.name, "report final.pdf");
        // An owner named like a month does not confuse the date.
        let e = parse_list_line("-rw-r--r--   1 may jun   77 Jul  4  2021 f", now()).unwrap();
        assert_eq!(e.size, Some(77));
        assert_eq!(e.modified, Some(ts(2021, 7, 4, 0, 0, 0)));
    }

    #[test]
    fn unix_devices_iso_and_locales() {
        let e =
            parse_list_line("crw-rw-rw-   1 root root   1,   3 Jan  1  2020 null", now()).unwrap();
        assert_eq!(e.name, "null");
        assert_eq!(e.owner.as_deref(), Some("root"));
        assert_eq!(e.group.as_deref(), Some("root"));
        let e = parse_list_line("-rw-r--r-- 1 a b 10 2023-12-31 21:15 iso name", now()).unwrap();
        assert_eq!(e.name, "iso name");
        assert_eq!(e.size, Some(10));
        assert_eq!(e.modified, Some(ts(2023, 12, 31, 21, 15, 0)));
        let e = parse_list_line("-rw-r--r-- 1 a b 10 Okt  3  2022 datei", now()).unwrap();
        assert_eq!(e.modified, Some(ts(2022, 10, 3, 0, 0, 0)));
        let e = parse_list_line("-rw-r--r-- 1 a b 10 Mär  3  2022 datei", now()).unwrap();
        assert_eq!(e.modified, Some(ts(2022, 3, 3, 0, 0, 0)));
    }

    #[test]
    fn dos_lines() {
        let e = parse_list_line("12-31-23  09:15PM       <DIR>          My Folder", now()).unwrap();
        assert!(e.is_dir);
        assert_eq!(e.name, "My Folder");
        assert_eq!(e.size, None);
        assert_eq!(e.modified, Some(ts(2023, 12, 31, 21, 15, 0)));
        let e = parse_list_line("01-02-2024  12:05AM              1,234 file.txt", now()).unwrap();
        assert!(!e.is_dir);
        assert_eq!(e.size, Some(1234));
        assert_eq!(e.modified, Some(ts(2024, 1, 2, 0, 5, 0)));
        let e = parse_list_line("01-02-24  12:05PM                 99 noon.txt", now()).unwrap();
        assert_eq!(e.modified, Some(ts(2024, 1, 2, 12, 5, 0)));
        let e = parse_list_line("05-06-99  17:00                    5 old.txt", now()).unwrap();
        assert_eq!(e.modified, Some(ts(1999, 5, 6, 17, 0, 0)));
    }

    #[test]
    fn whole_listing_skips_noise() {
        let text = "total 12\r\n\
                    drwxr-xr-x   3 a b 4096 Jan  1  2020 .\r\n\
                    drwxr-xr-x   3 a b 4096 Jan  1  2020 ..\r\n\
                    -rw-r--r--   1 a b    1 Jan  1  2020 one\r\n\
                    this is not a listing line\r\n\
                    \r\n\
                    drwxr-xr-x   3 a b 4096 Jan  1  2020 two\r\n";
        let list = parse_list(text, now());
        let names: Vec<_> = list.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["one", "two"]);
    }
}
