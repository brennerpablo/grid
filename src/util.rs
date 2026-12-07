//! Helpers: column names, "go to" parsing, number parsing and pt-BR formatting.

use std::borrow::Cow;

use crate::data::Kind;

/// 0 → "A", 25 → "Z", 26 → "AA", 16383 → "XFD".
pub fn col_name(mut c: usize) -> String {
    let mut s = Vec::with_capacity(3);
    loop {
        s.push(b'A' + (c % 26) as u8);
        if c < 26 {
            break;
        }
        c = c / 26 - 1;
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

/// "A" → 0, "AA" → 26. Case-insensitive; at most 3 letters.
pub fn parse_col_name(s: &str) -> Option<usize> {
    if s.is_empty() || s.len() > 3 {
        return None;
    }
    let mut n = 0usize;
    for b in s.bytes() {
        if !b.is_ascii_alphabetic() {
            return None;
        }
        n = n * 26 + (b.to_ascii_uppercase() - b'A') as usize + 1;
    }
    Some(n - 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goto {
    Row(usize),
    Col(usize),
    Cell(usize, usize),
}

/// Parses what the user typed in "go to": `120` (row), `C` (column), `C120` (cell).
/// Rows are 1-based in the input and 0-based in the result.
pub fn parse_goto(input: &str) -> Option<Goto> {
    let s: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '.' | '_' | ':' | ','))
        .collect();
    if s.is_empty() {
        return None;
    }
    let split = s.find(|c: char| c.is_ascii_digit()).unwrap_or(s.len());
    let (letters, digits) = s.split_at(split);
    let row = if digits.is_empty() {
        None
    } else {
        Some(digits.parse::<usize>().ok()?.checked_sub(1)?)
    };
    let col = if letters.is_empty() {
        None
    } else {
        Some(parse_col_name(letters)?)
    };
    match (col, row) {
        (Some(c), Some(r)) => Some(Goto::Cell(r, c)),
        (Some(c), None) => Some(Goto::Col(c)),
        (None, Some(r)) => Some(Goto::Row(r)),
        (None, None) => None,
    }
}

fn group_thousands(int: &str) -> String {
    let n = int.len();
    let mut out = String::with_capacity(n + n / 3);
    for (i, ch) in int.chars().enumerate() {
        if i > 0 && (n - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(ch);
    }
    out
}

/// 1234567 → "1.234.567"
pub fn fmt_int(n: usize) -> String {
    group_thousands(&n.to_string())
}

/// Number for the status bar, pt-BR style: 1234.5 → "1.234,50".
pub fn fmt_num(x: f64) -> String {
    if !x.is_finite() {
        return x.to_string();
    }
    let a = x.abs();
    let decimals = if a.fract() == 0.0 && a < 1e15 {
        0
    } else if a >= 1.0 {
        2
    } else {
        4
    };
    let s = format!("{a:.decimals$}");
    let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
    let mut out = String::new();
    if x < 0.0 && s.bytes().any(|b| b.is_ascii_digit() && b != b'0') {
        out.push('-');
    }
    out.push_str(&group_thousands(int));
    let frac = if decimals > 2 { frac.trim_end_matches('0') } else { frac };
    if !frac.is_empty() {
        out.push(',');
        out.push_str(frac);
    }
    out
}

/// 1_288_490_189 → "1,2 GB"
pub fn fmt_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", UNITS[u])
    } else {
        format!("{} {}", format!("{v:.1}").replace('.', ","), UNITS[u])
    }
}

/// Spreadsheet-style display of a float: no `.0` on integers, no float noise
/// (0.1 + 0.2 shows as 0.3).
pub fn format_float(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "∞" } else { "-∞" }.into();
    }
    if f.fract() == 0.0 && f.abs() < 1e15 {
        return format!("{f:.0}");
    }
    let mag = if f == 0.0 { 0 } else { f.abs().log10().floor() as i32 };
    if !(-6..15).contains(&mag) {
        return format!("{f:e}");
    }
    let decimals = (14 - mag).clamp(0, 15) as usize;
    let s = format!("{f:.decimals$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

const CURRENCIES: [&str; 5] = ["R$", "US$", "$", "€", "£"];

fn strip_currency(t: &str) -> &str {
    for p in CURRENCIES {
        if let Some(rest) = t.strip_prefix(p) {
            return rest.trim_start();
        }
    }
    t
}

/// Parses numbers as people write them in CSVs: `1234.5`, `1,234.5`, `1.234,5`,
/// `R$ 10,00`, `-3%`, `1e-5`. `decimal_comma` says how to read a lone comma
/// (true for `;`-separated files, the Brazilian Excel export).
pub fn parse_number(s: &str, decimal_comma: bool) -> Option<f64> {
    let mut t = s.trim();
    if t.is_empty() || t.len() > 48 {
        return None;
    }
    let mut neg = false;
    if let Some(rest) = t.strip_prefix('-') {
        neg = true;
        t = rest.trim_start();
    }
    t = strip_currency(t);
    if !neg
        && let Some(rest) = t.strip_prefix('-') {
            neg = true;
            t = rest.trim_start();
        }
    if let Some(rest) = t.strip_suffix('%') {
        t = rest.trim_end();
    }
    if t.is_empty() {
        return None;
    }
    let b = t.as_bytes();
    let (mut digits, mut dots, mut commas) = (0usize, 0usize, 0usize);
    let (mut last_dot, mut last_comma) = (None, None);
    for (i, &ch) in b.iter().enumerate() {
        match ch {
            b'0'..=b'9' => digits += 1,
            b'.' => {
                dots += 1;
                last_dot = Some(i);
            }
            b',' => {
                commas += 1;
                last_comma = Some(i);
            }
            b'+' if i == 0 => {}
            b'e' | b'E' | b'+' | b'-' if i > 0 => {}
            _ => return None,
        }
    }
    if digits == 0 {
        return None;
    }
    // Plain numbers (the vast majority) parse in place, without a copy.
    let cleaned: Cow<str> = match (last_dot, last_comma) {
        (Some(d), Some(c)) => {
            if c > d {
                if commas > 1 {
                    return None;
                }
                t.replace('.', "").replace(',', ".").into()
            } else {
                if dots > 1 {
                    return None;
                }
                t.replace(',', "").into()
            }
        }
        (None, Some(c)) => {
            let after = b.len() - c - 1;
            if commas == 1 && (decimal_comma || after != 3) {
                t.replace(',', ".").into()
            } else if !decimal_comma {
                t.replace(',', "").into()
            } else {
                return None;
            }
        }
        (Some(d), None) => {
            let after = b.len() - d - 1;
            if dots > 1 || (decimal_comma && after == 3) {
                t.replace('.', "").into()
            } else {
                t.into()
            }
        }
        (None, None) => t.into(),
    };
    let v: f64 = cleaned.parse().ok()?;
    if !v.is_finite() {
        return None;
    }
    Some(if neg { -v } else { v })
}

fn all_digits(s: &[u8]) -> bool {
    !s.is_empty() && s.iter().all(u8::is_ascii_digit)
}

/// `2024-01-31`, `2024-01-31T10:00`, `31/01/2024`, `1/2/24 10:00`, `10:30`, `10:30:15`.
pub fn looks_like_date(t: &str) -> bool {
    let b = t.as_bytes();
    if b.len() >= 10
        && all_digits(&b[0..4])
        && b[4] == b'-'
        && all_digits(&b[5..7])
        && b[7] == b'-'
        && all_digits(&b[8..10])
    {
        return b.len() == 10 || matches!(b[10], b'T' | b' ');
    }
    let date_part = t.split(' ').next().unwrap_or(t);
    if date_part.contains('/') {
        let mut parts = date_part.split('/');
        let (a, b, c) = (parts.next(), parts.next(), parts.next());
        if let (Some(a), Some(b), Some(c), None) = (a, b, c, parts.next())
            && [a, b, c].iter().all(|p| all_digits(p.as_bytes()))
            && a.len() <= 2
            && b.len() <= 2
            && matches!(c.len(), 2 | 4)
        {
            return true;
        }
    }
    if !t.contains(':') {
        return false;
    }
    let n = t.split(':').count();
    let mut tp = t.split(':');
    let first = tp.next().unwrap_or("");
    matches!(n, 2 | 3)
        && (1..=2).contains(&first.len())
        && all_digits(first.as_bytes())
        && tp.all(|p| p.len() == 2 && all_digits(p.as_bytes()))
}

/// What a text cell looks like, for coloring and alignment.
pub fn classify(s: &str, decimal_comma: bool) -> Kind {
    let t = s.trim();
    if t.is_empty() {
        return Kind::Empty;
    }
    let first = t.as_bytes()[0];
    if first.is_ascii_digit() || matches!(first, b'-' | b'+' | b'.' | b'R' | b'$' | b'U') {
        if first.is_ascii_digit() && looks_like_date(t) {
            return Kind::Date;
        }
        if parse_number(t, decimal_comma).is_some() {
            return Kind::Number;
        }
    }
    if t.eq_ignore_ascii_case("true")
        || t.eq_ignore_ascii_case("false")
        || t.eq_ignore_ascii_case("verdadeiro")
        || t.eq_ignore_ascii_case("falso")
    {
        return Kind::Bool;
    }
    if first == b'#'
        && matches!(
            t,
            "#N/A" | "#DIV/0!" | "#VALUE!" | "#REF!" | "#NAME?" | "#NUM!" | "#NULL!"
        )
    {
        return Kind::Error;
    }
    Kind::Text
}

pub fn unaccent(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ç' => 'c',
        'ñ' => 'n',
        c => c,
    }
}

/// Lowercases and drops Portuguese accents, for fuzzy matching.
pub fn fold(s: &str) -> String {
    let mut out = String::new();
    fold_into(s, &mut out);
    out
}

/// [`fold`] into a buffer that is reused, so scanning millions of cells
/// does not allocate for each one.
pub fn fold_into(s: &str, out: &mut String) {
    out.clear();
    if s.is_ascii() {
        out.push_str(s);
        out.make_ascii_lowercase();
    } else {
        out.extend(s.chars().flat_map(char::to_lowercase).map(unaccent));
    }
}

/// Compares text the way people read it: runs of digits by their value, so
/// "item 2" comes before "item 10". Meant for [`fold`]ed text.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering::Equal;
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    // "7" and "007" are the same number; fewer zeros first, if nothing else differs.
    let mut zeros = Equal;
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let (si, sj) = (i, j);
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let x = trim_zeros(&a[si..i]);
            let y = trim_zeros(&b[sj..j]);
            let o = x.len().cmp(&y.len()).then_with(|| x.cmp(y));
            if o != Equal {
                return o;
            }
            if zeros == Equal {
                zeros = (i - si).cmp(&(j - sj));
            }
        } else {
            let o = a[i].cmp(&b[j]);
            if o != Equal {
                return o;
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i).cmp(&(b.len() - j)).then(zeros)
}

fn trim_zeros(d: &[u8]) -> &[u8] {
    let n = d.iter().take_while(|&&c| c == b'0').count();
    &d[n.min(d.len().saturating_sub(1))..]
}

/// Days since 0000-03-01, so every real date is well above 1 and a bare
/// time of day (a fraction) is below it.
pub fn civil_days(y: i64, m: u32, d: u32) -> Option<i64> {
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let month_days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1..=12).contains(&m) || d == 0 || d > month_days[m as usize - 1] {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    Some(era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy)
}

/// The (year, month, day) of a day counted as [`civil_days`] counts them.
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn days_in_month(y: i64, m: u32) -> u32 {
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    match m {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// `10:30`, `10:30:15`, `10:30:15.250`, ignoring a trailing time zone. A
/// fraction of a day.
pub fn parse_time(s: &str) -> Option<f64> {
    let s = s.trim();
    let s = &s[..s.find(['Z', 'z', '+', '-']).unwrap_or(s.len())];
    let mut it = s.split(':');
    let h: u32 = it.next()?.parse().ok()?;
    let m: u32 = it.next()?.parse().ok()?;
    let sec: f64 = match it.next() {
        Some(x) => x.parse().ok()?,
        None => 0.0,
    };
    if it.next().is_some() || m > 59 || !(0.0..61.0).contains(&sec) {
        return None;
    }
    Some((h as f64 * 3600.0 + m as f64 * 60.0 + sec) / 86_400.0)
}

/// A date, date and time, or time of day as one number that orders them:
/// whole days since year 0 plus the fraction of the day. Reads the formats
/// [`looks_like_date`] accepts; `d/m/y` unless that cannot be (Brazil first).
pub fn date_serial(s: &str) -> Option<f64> {
    let t = s.trim();
    let b = t.as_bytes();
    if b.len() >= 10 && b[..10].is_ascii() && b[4] == b'-' && b[7] == b'-' {
        let day = civil_days(t[0..4].parse().ok()?, t[5..7].parse().ok()?, t[8..10].parse().ok()?)?;
        let rest = &t[10..];
        let frac = if rest.is_empty() { 0.0 } else { parse_time(rest.strip_prefix(['T', ' '])?)? };
        return Some(day as f64 + frac);
    }
    let (date, time) = match t.split_once(' ') {
        Some((d, tm)) => (d, Some(tm)),
        None => (t, None),
    };
    if date.contains('/') {
        let mut p = date.split('/');
        let (a, m, y) = (p.next()?, p.next()?, p.next()?);
        if p.next().is_some() {
            return None;
        }
        let (a, m): (u32, u32) = (a.parse().ok()?, m.parse().ok()?);
        let mut year: i64 = y.parse().ok()?;
        if y.len() == 2 {
            year += if year < 70 { 2000 } else { 1900 };
        }
        // Month first only when the second part cannot be a month.
        let (d, m) = if m > 12 && a <= 12 { (m, a) } else { (a, m) };
        let frac = match time {
            Some(tm) => parse_time(tm)?,
            None => 0.0,
        };
        return Some(civil_days(year, m, d)? as f64 + frac);
    }
    if time.is_none() && t.contains(':') {
        return parse_time(t);
    }
    None
}

/// Sublime-style subsequence match. Lower score is better; None means no match.
pub fn fuzzy_score(query: &str, target: &str) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    let t: Vec<char> = target.chars().collect();
    let mut ti = 0;
    let mut score: i64 = 0;
    let mut last: Option<usize> = None;
    for qc in query.chars() {
        if qc == ' ' {
            continue;
        }
        let mut found = None;
        while ti < t.len() {
            if t[ti] == qc {
                found = Some(ti);
                ti += 1;
                break;
            }
            ti += 1;
        }
        let pos = found?;
        score += match last {
            None => pos as i64 * 2,
            Some(l) if pos == l + 1 => 0,
            Some(l) => (pos - l) as i64 + 3,
        };
        last = Some(pos);
    }
    Some(score * 1000 + t.len() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_names() {
        assert_eq!(col_name(0), "A");
        assert_eq!(col_name(25), "Z");
        assert_eq!(col_name(26), "AA");
        assert_eq!(col_name(701), "ZZ");
        assert_eq!(col_name(702), "AAA");
        assert_eq!(col_name(16383), "XFD");
        for c in [0, 1, 25, 26, 27, 700, 701, 702, 16383] {
            assert_eq!(parse_col_name(&col_name(c)), Some(c));
        }
        assert_eq!(parse_col_name("xfd"), Some(16383));
        assert_eq!(parse_col_name("A1"), None);
    }

    #[test]
    fn goto() {
        assert_eq!(parse_goto("120"), Some(Goto::Row(119)));
        assert_eq!(parse_goto("1.234"), Some(Goto::Row(1233)));
        assert_eq!(parse_goto("c"), Some(Goto::Col(2)));
        assert_eq!(parse_goto("C12"), Some(Goto::Cell(11, 2)));
        assert_eq!(parse_goto(" c 12 "), Some(Goto::Cell(11, 2)));
        assert_eq!(parse_goto("0"), None);
        assert_eq!(parse_goto("12C"), None);
        assert_eq!(parse_goto(""), None);
    }

    #[test]
    fn numbers() {
        assert_eq!(parse_number("1234.5", false), Some(1234.5));
        assert_eq!(parse_number("1,234.5", false), Some(1234.5));
        assert_eq!(parse_number("1.234,5", false), Some(1234.5));
        assert_eq!(parse_number("1.234,5", true), Some(1234.5));
        assert_eq!(parse_number("3,5", true), Some(3.5));
        assert_eq!(parse_number("3,5", false), Some(3.5));
        assert_eq!(parse_number("1,234", false), Some(1234.0));
        assert_eq!(parse_number("1,234", true), Some(1.234));
        assert_eq!(parse_number("1.234", true), Some(1234.0));
        assert_eq!(parse_number("1.234.567", false), Some(1234567.0));
        assert_eq!(parse_number("R$ 1.234,56", true), Some(1234.56));
        assert_eq!(parse_number("-R$ 10,00", true), Some(-10.0));
        assert_eq!(parse_number("R$ -10,00", true), Some(-10.0));
        assert_eq!(parse_number("-3%", false), Some(-3.0));
        assert_eq!(parse_number("1e-5", false), Some(1e-5));
        assert_eq!(parse_number("+7", false), Some(7.0));
        assert_eq!(parse_number("2024-01-31", false), None);
        assert_eq!(parse_number("01310-100", false), None);
        assert_eq!(parse_number("abc", false), None);
        assert_eq!(parse_number("inf", false), None);
        assert_eq!(parse_number("NaN", false), None);
        assert_eq!(parse_number("-", false), None);
        assert_eq!(parse_number("", false), None);
    }

    #[test]
    fn kinds() {
        assert_eq!(classify("  ", false), Kind::Empty);
        assert_eq!(classify("42", false), Kind::Number);
        assert_eq!(classify("R$ 10,00", true), Kind::Number);
        assert_eq!(classify("2024-01-31", false), Kind::Date);
        assert_eq!(classify("31/01/2024", false), Kind::Date);
        assert_eq!(classify("10:30", false), Kind::Date);
        assert_eq!(classify("TRUE", false), Kind::Bool);
        assert_eq!(classify("#N/A", false), Kind::Error);
        assert_eq!(classify("São Paulo", false), Kind::Text);
        assert_eq!(classify("Rua 1", false), Kind::Text);
    }

    #[test]
    fn formatting() {
        assert_eq!(fmt_int(0), "0");
        assert_eq!(fmt_int(999), "999");
        assert_eq!(fmt_int(1000), "1.000");
        assert_eq!(fmt_int(1234567), "1.234.567");
        assert_eq!(fmt_num(1234.5), "1.234,50");
        assert_eq!(fmt_num(-1234.0), "-1.234");
        assert_eq!(fmt_num(0.125), "0,125");
        assert_eq!(fmt_bytes(512), "512 B");
        assert_eq!(fmt_bytes(1536), "1,5 KB");
        assert_eq!(format_float(0.1 + 0.2), "0.3");
        assert_eq!(format_float(42.0), "42");
        assert_eq!(format_float(1234.5678), "1234.5678");
        assert_eq!(format_float(-0.5), "-0.5");
    }

    #[test]
    fn natural_order() {
        use std::cmp::Ordering::*;
        assert_eq!(natural_cmp("item 2", "item 10"), Less);
        assert_eq!(natural_cmp("a10", "a9"), Greater);
        assert_eq!(natural_cmp("007", "7"), Greater);
        assert_eq!(natural_cmp("7", "7"), Equal);
        assert_eq!(natural_cmp("0", "00"), Less);
        assert_eq!(natural_cmp("abc", "abd"), Less);
        assert_eq!(natural_cmp("ab", "abc"), Less);
        assert_eq!(natural_cmp("", "a"), Less);
        assert_eq!(natural_cmp("sao paulo", "rio"), Greater);
        let mut buf = String::new();
        fold_into("ÁRVORE Ção", &mut buf);
        assert_eq!(buf, "arvore cao");
        fold_into("ABC", &mut buf);
        assert_eq!(buf, "abc");
    }

    #[test]
    fn dates() {
        let d = |s| date_serial(s).unwrap();
        assert!(d("2024-01-31") < d("2024-02-01"));
        assert_eq!(d("2024-02-01"), d("01/02/2024"));
        assert_eq!(d("2024-02-01"), d("1/2/24"));
        // Only month/day can be read when the second part is above 12.
        assert_eq!(d("2024-01-31"), d("01/31/2024"));
        assert_eq!(d("2024-01-31 12:00"), d("2024-01-31") + 0.5);
        assert_eq!(d("2024-01-31T12:00:00Z"), d("2024-01-31") + 0.5);
        assert_eq!(d("31/01/2024 18:00:00"), d("2024-01-31") + 0.75);
        assert_eq!(d("06:00"), 0.25);
        assert!(d("1999-12-31") < d("2000-01-01"));
        assert!(d("0001-01-01") > 1.0);
        assert_eq!(date_serial("2024-02-30"), None);
        assert_eq!(date_serial("2023-02-29"), None);
        assert!(date_serial("2024-02-29").is_some());
        assert_eq!(date_serial("31/31/2024"), None);
        assert_eq!(date_serial("abc"), None);
        assert_eq!(date_serial("ação-01-01"), None);
        for s in ["2024-02-29", "1999-12-31", "2000-03-01", "0001-01-01", "2026-12-05"] {
            let (y, m, day) = civil_from_days(d(s) as i64);
            assert_eq!(format!("{y:04}-{m:02}-{day:02}"), s);
        }
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(1900, 2), 28);
        assert_eq!(days_in_month(2026, 4), 30);
    }

    #[test]
    fn fuzzy() {
        assert!(fuzzy_score("cli", "cliente").is_some());
        assert!(fuzzy_score("xyz", "cliente").is_none());
        let a = fuzzy_score("val", "valor").unwrap();
        let b = fuzzy_score("val", "data de vencimento original").unwrap_or(i64::MAX);
        assert!(a < b);
        assert_eq!(fold("Ação São"), "acao sao");
    }
}
